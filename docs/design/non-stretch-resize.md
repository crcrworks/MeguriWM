# 拡縮しないリサイズの見せ方（方式 1）

リサイズを伴うアニメーションとドラッグで、ウィンドウを transform で**拡縮せず**に見せるための実装設計である。ウィンドウは先に AX で最終サイズへリサイズし、見せる範囲だけを WindowServer に 1:1 で切り取らせる（`SLSTransactionSetWindowGlobalClipShape`）。足りないところは背景板で、アプリが描き終えるまでは古い代役で埋め、描けたらクロスフェードで本物に替える。

- 前提の実機プローブ: [resize-clip-probe.md](../research/resize-clip-probe.md)（結果のまとめ）、[docs/research/probes/resize-clip/](../research/probes/resize-clip/README.md)（macOS 26.2 (25C56)、SIP 無効、仮想ディスプレイ、2026-11-22）。結果は `/tmp/mg-clip-results/` と `/tmp/mg-clip-results-4to7/`（リポジトリの外）。
- 今の仕組み: [animation.md](../development/animation.md)（`Motion`、`Held`、代役、描き終わりを待つ）、[dock-injection.md](../development/dock-injection.md)（`UPDATE`）、[border.md](../development/border.md)。
- この文書の M1〜M3 は、この設計の段階の番号である。プロジェクトのマイルストーン（animation.md の「M3」など）とは関係がない。

## 0. プローブで確かめたこと、まだのこと

| 事実 | 根拠 | 設計での扱い |
|---|---|---|
| GlobalClip は Dock の接続から他アプリのウィンドウに効く。座標はグローバル、左上原点、1:1 で、transform を適用した後の画面座標で切る | Test 1（`coordinate_system: global`、`pixels_one_to_one`） | クリップの矩形は、見せたい画面上の矩形 `r(t)` そのものを送る |
| 平行移動（`sx = sy = 1`）の transform と同じ transaction に入れると原子的に見える。切るのは transform を適用した後の画面座標 | Test 2（`atomic`、`mixed_frames: 0`、bbox が移動後のウィンドウとクリップの交差に一致） | 移動、transform、クリップを 1 つの `UPDATE` に入れる |
| AX でリサイズしてもクリップは保たれる。拡大・縮小・左辺・右辺・下辺・先行リサイズ + 144Hz でクリップを広げる、の 7 シナリオで崩れたフレームは 0 | Test 4（4a〜4f） | **先行リサイズ**: アプリへのリサイズを、本物を隠さずに送れる |
| `NULL` で外せる。Dock は 2 回の実行を通して落ちていない（PID 74921）（巨大な矩形、ディスプレイの矩形でも外れる。ウィンドウの矩形では外周の 1px の縁が切れたまま、空の region は全面を切る）。端数のある矩形は外側の画素の境へ丸められる | Test 3 | 解除は `NULL`。巨大な矩形を予備にする |
| Dock の接続で付けたクリップは `WSConnectionTrackOverrideImpl` に登録され、**Dock の SkyLight 接続**が切れると WindowServer が外す | 逆アセンブル | Dock が落ちたときは WindowServer に任せる。meguriwm のソケットが切れたときは payload が外す（§2.5） |
| `CGSNewRegionWithRectList` で角を段々に近似した region は角を丸める（半径 24pt で角の内側に 7pt ≒ 0.29r）。他アプリへの `SetWindowCornerRadius` / `SystemCornerRadius` は効かない | Test 5 | 角丸は region で作る（§3.7） |
| クリップ中は影が消え、解除で戻る | Test 5（`shadow_around_window` が 0） | 1 回のリサイズの間（エピソード）だけ影がない。既知の課題に書く |
| `SLSFindWindowAndOwner` の当たり判定は、クリップの外で後ろのウィンドウに抜ける | Test 5（`hits.clipped-outside`） | 見えている範囲と当たる範囲が一致する（今の拡縮での当たり方は未確認） |
| `SLSHWCaptureWindowList` はクリップの影響を受けず、ウィンドウ全体を撮る（`transparent_outside_clip` が、クリップの有無で同じ 0.0021） | Test 5 | **代役の絵も描き終わりの確認も、いつでも本物の自分の大きさで撮れる** |
| 1 フレームのコスト: region p95 0.002ms、build p95 0.013ms、commit p95 0.025ms | Test 6 | 144Hz（6.94ms）の予算に対して無視できる |
| `SLSTransactionSetWindowShape` は他アプリの bounds を壊す。`LockedBounds` は拡縮の変換になる | Test 7 | **使わない**（payload に関数ポインタも置かない） |

まだ確かめていないこと（M1 で確かめる。§4.1）:

1. **平行移動したウィンドウを撮ったときの絵。** Test 5 の撮影は transform が恒等のときだけである。拡縮は撮影に効く（animation.md「描き終わりを待つ」）。平行移動だけなら全体を撮れるかは試していない。
2. **Retina（2x）。** 仮想ディスプレイは scale 1 だった。角丸の段の見え方と、region の座標が 1/2pt の端数を保つかは試していない。
3. **実際のクリック。** プローブは `--no-click` で走らせた。当たり判定（hit test）だけで、クリックがクリップの外で後ろへ届くかは見ていない。

## 1. 全体アーキテクチャ

### 1.1 今の仕組みから何が変わるか

今は、サイズの変わるウィンドウを次のように見せている（animation.md「代役」「動きながらのリサイズ」「アニメーションを切ったとき」）。

1. 本物 W を transform で **拡縮** して、見せたい矩形 `r(t)` にはめる（`sx = bw / vw`）。
2. 拡縮率はリサイズ前か後の大きさの一方にしか合わず、アプリのリサイズと Dock の RESET は別プロセスなので同じ transaction にできない。そこで、スクリーンショットの代役 S を W の上に出し、`COVER_SETTLE`（50ms）待ってから **W を矩形の中央の 1pt に縮めて隠し**、その後で AX のリサイズを送る。
3. S は撮ったときの中身を**拡縮した止まった絵**である。frame が着いたら W を S の下で自分の frame に戻し、描き終わりを確かめて（`cover::Paint`）、S を片付ける。

方式 1 では W を拡縮しない。transform は平行移動だけで、はみ出すところはクリップが切る。

| 今 | 方式 1 | 理由 |
|---|---|---|
| 拡縮の transform（`shown_transform`） | 平行移動だけ（`sx = sy = 1`）。Dock がその場の bounds からアンカー辺に合わせて `tx/ty` を計算する | 1:1 で見せる |
| 1pt に縮めて隠す（`point_in`、`Stand::Hiding` / `Hidden`） | **なくなる** | W は常に `r(t)` の中に 1:1 で収まり、はみ出さない。隠す必要がない |
| 代役が出てから `COVER_SETTLE` 待ってリサイズ | 代役の**絵を撮り終えたら**リサイズ（`Reply::Pictured`）。`Motion` では代役が見えてから（2 フレーム）にする（§3.1） | アプリがいつリサイズしても、形は崩れない |
| 代役は拡縮した絵 | 代役 S_old は 1:1 の絵を、W と同じアンカーとクリップで見せる | 中身が伸び縮みしない |
| 代役の絵は自分の大きさとは限らない。`Motion` とアニメーションを切ったときのリサイズでは描き終わりを確かめない（`checks = false`） | 撮影はクリップにも平行移動にも影響されない（§0 の 1 を M1 で確認）。**どのシナリオでも描き終わりを確かめる** | animation.md の既知の課題「描き終わりも確かめない」がなくなる |
| ドラッグの出だしで撮影を待つ（`PICTURE_PATIENCE`、最大 100ms、留めたウィンドウがすべて止まる） | 待たない。W はその場で 1:1 に見せる | 絵は見た目に要らない。要るのはアプリにリサイズを送る直前だけ |
| `held_resized`（アプリがリサイズしたら、その場でフレームを送り直す） | 右辺・下辺をアンカーにしたウィンドウだけ残す | 左上のアンカーなら、リサイズで左上は動かない |
| 画面収録の許可がないと、アプリのリサイズの瞬間に古い拡縮率がかかる | 許可がなくても形は崩れない（代役と描き終わりの確認がないだけ） | 既知の課題「画面収録の許可がなければ…」がなくなる |

残るもの: `Motion`、`Held`、`Schedule`、ボーダーの扱い、代役のスレッド（撮影、自分のウィンドウ、`Paint` の比較）、代役を Dock の transaction で出し入れすること、`MAX_SHOWN` の数え方。

### 1.2 層

1 つのウィンドウのリサイズ（以下、**エピソード**。最初の resize を送ってから RESET まで）の間、下から次の 4 枚で `r(t)` を作る。どれも Dock が同じ transaction で動かす。

```
[4] ボーダー        自分の接続のウィンドウ。今と同じく around(r(t))。クリップしない
[3] 古い代役 S_old  自分の接続のウィンドウ。等倍 + アンカー + GlobalClip(r(t)) + alpha（クロスフェード）
[2] 本物 W          他アプリのウィンドウ。平行移動だけ + アンカー + GlobalClip(r(t))
[1] 背景板 P        自分の接続のウィンドウ。代表色の単色。拡縮して r(t) に合わせ、GlobalClip(r(t)) で角を丸める
```

- クリップの矩形と角丸は 4 枚とも同じ `r(t)` である（ボーダーは外側に出るので切らない）。どの層も `r(t)` の外には何も出さない。
- 重ね順: P は W のすぐ下（新しい `BELOW`、§2.4）、S_old は W のすぐ上（今の `ABOVE`）、ボーダーは今と同じく W の上。S_old とボーダーの順はどちらでもよい（ボーダーは `r(t)` の外にあり、重ならない）。
- S_old と P は自分のウィンドウで、イベントを通す（`overlay.rs` の bit 9）。クリップの外は後ろに抜ける。

各層が要るとき:

| 層 | 要るとき | 要らないとき |
|---|---|---|
| [1] P | どれかの軸で大きくなる（`to.w > from.w` か `to.h > from.h`）。spring の行き過ぎで `r(t)` が目標を超えるときも、ここで埋める | **縮小だけのとき**（両軸とも大きくならない）。S_old は元の大きさなので、`from ⊇ r(t)` の間、`r(t)` を全部覆う |
| [2] W | いつも | — |
| [3] S_old | アプリが新しい大きさで描き終えるまで。画面収録の許可があるときだけ | 描き終わった後（クロスフェードで消す）。許可がないとき |
| [4] ボーダー | 今と同じ | 今と同じ |

**W が `r(t)` に届かないとき（穴）を作らない規則（FILL）。** 大きくなる軸で、アプリがまだリサイズしていない W は `r(t)` より小さい。P はまだ画面に出ていないことがある（作って出すまで 30〜50ms、§3.1）。その間は W を、**大きくなる軸だけ**（目標が `from` より大きい軸。軸ごとに `MG_FILL_X` / `MG_FILL_Y` で指定する）、W が小さいところで `r(t)` まで引き伸ばす（`sx = min(1, bw / vw)`）。P が見えたら（`Over` + `SEEN_FRAMES`）引き伸ばしをやめ、1:1 にする。

- **引き伸ばしている間は AX のリサイズを送らない。** FILL の倍率は Dock がその場で読んだ bounds で決まるので、読んだ後にアプリがリサイズすると、新しい大きさの中身に古い倍率がかかり、次の `UPDATE` まで約 2 倍に拡大して見える（M2 の E2E、`a = 0.491`）。そのため、大きくなるエピソードのリサイズは、P が見えて、引き伸ばしをやめたフレームの応答が来るまで待つ（§3.1、§3.3）。待つのは依頼から `PLATE_PATIENCE`（100ms）までで、超えたら FILL のまま送る。
- 一度アプリにリサイズを送ったエピソードでは、P が来ると分かっている限り、新しく大きくなる軸ができても引き伸ばさない（P が見えるまで穴を許す）。
- **縮む軸はけっして引き伸ばさない。** ウィンドウ単位の FILL では、片方の軸で大きくなり、もう片方で縮むリサイズで、アプリのリサイズ後に縮む軸まで引き伸ばされた（M2 の E2E、`d = 0.980`）。
- 例外（FILL のままリサイズする。1 フレームの拡大の危険を受け入れる）: 代役のスレッドがない（画面収録の許可がない）、P を作れない・拒まれた、`PLATE_PATIENCE` を超えた。前の 2 つは、エピソードの間ずっと FILL にする。
- アニメーションを切ったときは、大きくするパスを P が見えるまで送らないので、FILL は上の例外のときだけになる（§3.3）。

### 1.3 アプリの速さで見え方がどう変わるか

| アプリ | 拡大 | 縮小 |
|---|---|---|
| 速い（リサイズと描画が 1〜2 フレーム。VS Code、fixture） | 最初の数フレームは FILL か P。リサイズ後は W の新しい中身が 1:1 で `r(t)` を満たす。S_old は最初の確認で「描けている」になり、すぐ消える | W は最初からクリップで切られた 1:1。S_old が覆い、すぐ消える |
| Chromium（大きさと自分の部品はすぐ、ページは遅れて描く） | S_old が古い中身を 1:1 で見せ、外側は W のツールバーと Chromium 自身の空き。`Paint::Old` の間 S_old を残す | 同じ。左上アンカーなら、W の「古い絵を左上に寄せた」状態と S_old がほぼ同じ絵になり、差が出ない |
| kitty（`resize_debounce_time` の間、背景だけ） | S_old が覆う。`Paint::Blank` → `Old` で描き終わりとみなし、消す | 同じ |
| リサイズを拒む・最小サイズで止まる | W は届かないまま。P（出ていなければ FILL）が埋める。`gave-up` で目標が変わるまで、または `HOLD` まで | W は大きいまま切られて見える。終わりの RESET でクリップが外れ、本当の大きさが見える（今の `gave-up` と同じ） |

## 2. Dock ブリッジの拡張（`crates/meguri-dock`）

### 2.1 方針

- 新しい opcode は作らない。**`UPDATE` の項目を広げる。** クリップは、W の平行移動、代役の `ABOVE`、P の `BELOW` と同じ transaction に入らなければ意味がない。
- `MG_PROTOCOL_VERSION` は 1 のままにする。meguriwm と payload は一緒にビルドされ、`bridge::check` が build ID の一致を要求するので、項目の大きさの変更は前と同じく build ID で守られる（SUBLEVEL のときも 68 バイトに変えて version は上げていない。dock-injection.md）。version を上げると、古いブリッジに対して HELLO の段階で落ち、build ID の違いという分かりやすいエラーが出なくなる。
- **新しい capability は bit 7 `MG_CAP_CLIP`（128）。** 立たないのは、同じ build の payload で `SLSTransactionSetWindowGlobalClipShape`、`CGSNewRegionWithRect`、`CGSNewRegionWithRectList` のどれかを解決できなかったとき（別の macOS）だけである。そのとき meguriwm は今の方式（拡縮 + 1pt + 代役）をそのまま使う（§3.9）。

### 2.2 `protocol.h`

```c
#define MG_CAP_CLIP 128u

// UPDATE の項目: 68 バイトの後ろに
//   clip rect x, y, w, h (f64 x 4) | radius (f32) | scale (f32) | anchor (u32)
#define MG_UPDATE_ENTRY 112u

// GlobalClip（グローバル、左上原点の画面座標）を clip rect と radius の region にする。
// radius は 0 から min(w, h) / 2 に収める。scale は角の段の細かさ（§3.7）。
// SHOW、MOVE、ALPHA、ABOVE、BELOW、SUBLEVEL と一緒に、または単独で。RESET、RAISE、
// GROUP、SHADOW とは一緒にしない。管理対象のプロセスと、接続してきたプロセスのウィンドウ。
// クリップしたウィンドウ（最大 MG_MAX_CLIPPED）は、クライアントが去るときに外す。
// Needs MG_CAP_CLIP.
#define MG_UPDATE_CLIP 1024u
// GlobalClip を NULL に。CLIP とは一緒にしない。このクライアントがクリップしたウィンドウなら、
// 管理範囲から外れた後でも受け付ける。RESET（と RESET | OUT）は、このクライアントが
// クリップしたウィンドウのクリップも外す（終わりのフレームを 1 項目で済ませる）。
#define MG_UPDATE_UNCLIP 2048u
// SHOW の変形を平行移動だけにする（sx = sy = 1）。読んだ bounds b と visual rect v から:
//   x0 = (anchor & RIGHT)  ? v.x + v.w - b.w : v.x
//   y0 = (anchor & BOTTOM) ? v.y + v.h - b.h : v.y
// SHOW と一緒のときだけ。
#define MG_UPDATE_TRANSLATE 4096u
// anchor の MG_FILL_X / MG_FILL_Y（1 つ以上）で指定した軸のうち、b が v より小さい軸だけ、
// v に合うまで引き伸ばす（sx = b.w / v.w、その軸はアンカーを使わない）。縮めることはない。
// TRANSLATE と一緒のときだけ。軸ごとなのは、縮む軸を引き伸ばさないため（§1.2）。
#define MG_UPDATE_FILL 8192u
// `above` の直下に（SLSTransactionOrderWindow(tx, wid, -1, above)）。ABOVE とは一緒に
// しない。接続してきたプロセスのウィンドウだけ（背景板）。
#define MG_UPDATE_BELOW 16384u
#define MG_ANCHOR_RIGHT 1u
#define MG_ANCHOR_BOTTOM 2u
// anchor の中の、FILL で引き伸ばす軸。FILL のときだけ立て、FILL なら 1 つ以上。
#define MG_FILL_X 4u
#define MG_FILL_Y 8u
#define MG_MAX_CLIPPED 256u
// 角 1 つあたりの段の上限。region は最大 2 * 64 + 1 個の矩形。
#define MG_CLIP_MAX_ROWS 64u
```

- `MG_MAX_UPDATE_BODY` は `8 + 256 × 112 = 28 680` バイトになる（今は 17 416）。`Client.in` は 8 クライアント分の静的な配列なので、Dock の常駐メモリは約 90KB 増える。
- FILL を TRANSLATE の修飾にしたのは、Dock がその場の bounds を読んでから決める必要があるためである（meguriwm が読んだ bounds は、アプリのリサイズの分だけ古い）。

### 2.3 `payload.m`

**解決するシンボル**（`resolve_skylight`）:

```c
.global_clip = dlsym(RTLD_DEFAULT, "SLSTransactionSetWindowGlobalClipShape"), // (tx, wid, region)
.region_rect = dlsym(RTLD_DEFAULT, "CGSNewRegionWithRect"),                   // (const CGRect *, CFTypeRef *)
.region_rects = dlsym(RTLD_DEFAULT, "CGSNewRegionWithRectList"),              // (const CGRect *, uint32_t, CFTypeRef *)
can_clip = can_update && sky.global_clip && sky.region_rect && sky.region_rects;
```

シグネチャはプローブの `abi.h` と同じ（26.2 の先頭命令から読んだ推定で、プローブがその形で動いた）。

**Client の追加:**

```c
Tracked clipped;              // capacity MG_MAX_CLIPPED
// reset_client: c->clipped.capacity = MG_MAX_CLIPPED;
// close_client: restore_shown の transaction の中で、clipped の全ウィンドウに NULL を設定
```

`restore_shown` の 1 つの transaction に、alpha を 1 に戻すのと並べて `global_clip(tx, wid, NULL)` を入れる。読み取りは要らない（ウィンドウが消えていれば何も起きない）。alpha と同じく、読み取りで見落としたウィンドウでも外せる。クリップは transform を戻すより先に外す必要はない（どちらも同じ commit で見える）。

**項目の処理（`handle_update` の流れに足す）:**

| 段階 | 追加 |
|---|---|
| `update_ops_supported` | `can_clip` のとき `CLIP \| UNCLIP \| TRANSLATE \| FILL \| BELOW` |
| `update_ops_valid` | CLIP と UNCLIP は同時に立てない。TRANSLATE は SHOW と一緒のときだけ、FILL は TRANSLATE と一緒のときだけ。BELOW は ABOVE と同時に立てず、`above` が 0 でない。CLIP / UNCLIP は RESET、RAISE、GROUP、SHADOW と一緒にしない |
| `update_values_valid` | CLIP: clip rect がすべて有限で `w > 0 && h > 0`、radius が有限で 0 以上、scale が有限で 1〜4。anchor は 4 bit（RIGHT、BOTTOM、FILL_X、FILL_Y）以外が 0。FILL のときは FILL_X か FILL_Y が立ち、FILL でないときはどちらも立たない |
| `update_allowed` | CLIP: `may_move(c, wid) \|\| owned_by_peer(c, wid)`。UNCLIP: `tracks(&c->clipped, wid) \|\| may_move(c, wid)`。BELOW: ABOVE と同じく `owned_by_peer` |
| `admit_update` | CLIP は `track(&c->clipped, wid, &u->pruned_clipped)`。入らなければ `MG_MOVE_REFUSED`（記録してから付ける。今の shown と同じ順） |
| `stage_looks` | SHOW: TRANSLATE なら `translated_transform(bounds, visual, anchor, fill)`、そうでなければ今の `shown_transform`。RESET: `untrack(&c->clipped, wid)` なら `global_clip(tx, wid, NULL)` も |
| 新 `stage_clips`（`stage_looks` の後、`stage_sublevels` の前） | CLIP: region を作って `global_clip`。region は commit の後に `CFRelease`（配列に持つ）。UNCLIP: `global_clip(tx, wid, NULL)` と `untrack` |
| `stage_orders` | BELOW: `transaction_order(tx, wid, -1, above)` |
| 新 `redo_shifted`（`redo_moved_resets` の後） | RIGHT か BOTTOM のアンカーで TRANSLATE した項目だけ、もう 1 回読み、大きさが読んだときから変わっていたら transform を作り直して別の transaction で commit する（§2.6） |

`translated_transform`:

```c
// clip.h の mg_translated_transform（test host からも呼ぶ）
static CGAffineTransform translated_transform(CGRect b, const uint8_t *v, uint32_t anchor, bool fill) {
    double vx = mg_f64(v), vy = mg_f64(v + 8), vw = mg_f64(v + 16), vh = mg_f64(v + 24);
    double sx = 1, sy = 1, x0, y0;
    if (fill && (anchor & MG_FILL_X) && b.size.width < vw) { sx = b.size.width / vw; x0 = vx; }
    else x0 = (anchor & MG_ANCHOR_RIGHT) ? vx + vw - b.size.width : vx;
    if (fill && (anchor & MG_FILL_Y) && b.size.height < vh) { sy = b.size.height / vh; y0 = vy; }
    else y0 = (anchor & MG_ANCHOR_BOTTOM) ? vy + vh - b.size.height : vy;
    return (CGAffineTransform){sx, 0, 0, sy, -x0 * sx, -y0 * sy};
}
```

**region の作り方**（`clip_region`）: radius が 0 なら `CGSNewRegionWithRect`。そうでなければ、角 1 つを `n = min(ceil(r × scale), MG_CLIP_MAX_ROWS)` 段に分け、上の n 段、中央の 1 枚、下の n 段の矩形を `CGSNewRegionWithRectList` に渡す。

```
段 i（0..n-1、上から）の高さ h = r / n、中心の y = (i + 0.5) h
inset(i) = r - sqrt(r² - (r - (i + 0.5) h)²)           // その段で左右から削る幅
矩形 = { x + inset, y + i h, w - 2 inset, h }            // 下の段は上下を反転
inset と段の境は 1/scale pt に丸める。WindowServer は端数のある矩形を外側の画素の境へ広げるので、payload で先に丸めておかないと段が 1px 太る
```

一番上の段の inset が `0.29 r` 前後になる（Test 5 の 24pt で 7pt と合う）。矩形は最大 129 枚で、スタックの配列に置く。

**記録と上限:** `_Static_assert(MG_MAX_CLIPPED <= MG_TRACKED)`。クリップするのは W、S_old、P の 3 枚なので、256 枚で 85 ウィンドウが同時にリサイズできる（Placer は 1 エピソード 3 枚で数える）。

### 2.4 `protocol.rs` / `client.rs`

```rust
pub const CAPABILITY_CLIP: u32 = 128;
pub(crate) const UPDATE_ENTRY: usize = 112;
pub(crate) const UPDATE_CLIP: u32 = 1024;
pub(crate) const UPDATE_UNCLIP: u32 = 2048;
pub(crate) const UPDATE_TRANSLATE: u32 = 4096;
pub(crate) const UPDATE_FILL: u32 = 8192;
pub(crate) const UPDATE_BELOW: u32 = 16384;
pub const MAX_CLIPPED: usize = 256;

impl DockInfo {
    pub fn can_clip(&self) -> bool { self.can_update() && self.capabilities & protocol::CAPABILITY_CLIP != 0 }
}

/// SHOW の矩形への合わせ方。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Fit {
    #[default]
    Scale,
    /// 平行移動だけ。`fill` の軸で、矩形より小さければ引き伸ばす。
    Shift { anchor: Anchor, fill: Axes },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Axes { pub x: bool, pub y: bool }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Anchor { pub right: bool, pub bottom: bool }

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Clip {
    #[default]
    Keep,
    /// グローバル、左上原点の点。`scale` は角の段の細かさ（そのディスプレイの backing scale）。
    To { x: f64, y: f64, width: f64, height: f64, radius: f64, scale: f64 },
    /// `Show::Reset` と `Show::Away` は、この接続がクリップしたウィンドウのクリップも外す。
    Release,
}

pub struct WindowUpdate {
    pub window: u32,
    pub move_to: Option<(f64, f64)>,
    pub show: Show,
    pub fit: Fit,      // 新
    pub clip: Clip,    // 新
    pub sublevel: Option<i32>,
}

pub enum Show {
    // 今のもの、それに:
    /// [`Show::At`] を `window` のすぐ下に。ほかのプロセスのウィンドウには拒まれる（背景板）。
    Below { x: f64, y: f64, width: f64, height: f64, window: u32 },
}
```

- Show に組み合わせの variant を増やさず、`fit` と `clip` を `WindowUpdate` の欄にした。`Show` は `frame.rs` の `framed` などで広く match されており、`Faded` や `Above` に「平行移動版」を作ると組み合わせが倍になる。
- `update()` の検査に足すもの: `can_clip` がないのに `Fit::Shift` / `Clip::To` / `Clip::Release` / `Show::Below` がある、`Fit::Shift` が `At` / `Faded` / `Above` / `Below` 以外と一緒、`Clip` が `Reset` / `Away` / `Raise` / `Group` / `Shadow` / `Opacity` と一緒、`Below { window: 0 }`。
- `WindowUpdate` を作っている所（`place/` の本体で 8 箇所、ほかにテスト）には、`fit: Fit::Scale, clip: Clip::Keep` を足す。`WindowUpdate::shown(window, show)` のような作り方を足して、足し忘れを減らす。
- `lib.rs` から `Anchor`、`Clip`、`Fit`、`CAPABILITY_CLIP`、`MAX_CLIPPED` を出す。

### 2.5 片付け

| 起きたこと | 誰が外すか |
|---|---|
| meguriwm が RESET / AWAY を送る | payload が同じ transaction で `NULL`（§2.3） |
| meguriwm のソケットが閉じる（落ちた、`dock stop`、再接続） | payload の `close_client` → `restore_shown` の transaction で、`clipped` の全ウィンドウに `NULL` |
| Dock が落ちる | WindowServer が Dock の接続の override を外す（§0）。transform が戻らないのは今と同じ既知の課題 |
| ウィンドウが閉じる | 何もしない（`prune` が `clipped` から忘れる） |
| 管理範囲から外れる | Placer は今と同じく RESET を送る。payload は `clipped` にあれば受け付ける |

### 2.6 アプリのリサイズと Dock の読み取りの競争

Dock は SHOW の項目の bounds を transaction の前に読む（`read_update_windows`）。読んでから commit までにアプリがリサイズすると:

- 左・上のアンカー: 左上は動かないので、ずれない。
- 右・下のアンカー: W が `Δw` だけずれる。はみ出す側はクリップが切り、反対側は 1 フレーム、下の層（S_old か P、なければ FILL の結果）が見える。`redo_shifted` が commit の直後にもう 1 回読んで直すので、ずれは次の垂直同期まで残らないことが多い。
- `redo_shifted` が読むのは右・下のアンカーの項目だけで、それも大きさが変わったものだけ書き直す。今の `redo_moved_resets` と同じ作りである。

### 2.7 `MAX_SHOWN` とスロット

- 1 つのエピソードで Dock が「別の場所に見せる」のは W、S_old、P、ボーダーの 4 枚（今は 3 枚）。`Placer::room_for` で、リサイズする `Motion` と `Held` に P の 1 枚を足して数える。`MAX_SHOWN`（256）は変えない。
- `MAX_CLIPPED`（256）は別に数える。Placer は、クリップの余地がないウィンドウにはエピソードを始めず、今の方式で見せる（§3.9）。混ざっても、それぞれのウィンドウの中で完結する。

## 3. シナリオ別の流れ（`crates/meguriwm/src/place/` と `cover.rs`）

### 3.0 共通: エピソードと状態

`place/clip.rs` を新しく作る。

```rust
/// サイズの変わるウィンドウの、最初のリサイズの送信から RESET までの見せ方。
pub(super) struct Episode {
    anchor: Anchor,      // §3.5。エピソードの間は変えない
    radius: f64,         // §3.7
    scale: f64,          // border::scale_at
    from: Size,          // 始めたときの W の大きさ（S_old の大きさ）
    to: Size,            // 今の目標
    grows: Axes,         // from より大きくなる軸。引き伸ばすのも P の色を取るのもこの軸だけ
    fill: bool,          // grows の軸を引き伸ばす。P が見えるまで（§1.2）
    told: bool,          // アプリにリサイズを送った。P が来るなら、もう引き伸ばさない
    stretched: bool,     // 引き伸ばしたまま送った（PLATE_PATIENCE を超えた）。P が見えるまで引き伸ばす
}
```

- `Placer` に `clips: bool`（`hello.can_clip() && !no_clip`）と `episodes: HashMap<WindowId, Episode>` を持つ。
- `frame.rs` の `Cx::moving` と `Cx::held` で、`show(id, if hide { point_in(r) } else { r }, alpha)` の代わりに、エピソードがあれば `Look::of(&episode, r)` で W の項目（`Show::At(r)`、`Fit::Shift { anchor, fill }`、`Clip::To(r)`）を作る。エピソードがなければ今のまま（移動だけの `Motion`、スライド、運んでいるウィンドウは拡縮 1 なので変わらない）。
- 代役の状態（`stand_in.rs` の `Stand`）は、クリップのときは次のように進む。今の `Hiding` / `Hidden` は使わない。

```
Asked ──Pictured──▶ Pictured ──Made──▶ Made ──frame──▶ Coming ──answered──▶ Over(since)
                     (resize 可)                                               │ 描けた
                                                                               ▼
                                                    Away ◀──終わり── Fading { from, start }
```

- `Reply::Pictured { id, ask }` を新しく足す。代役のスレッドは、撮影が終わった時点（自分のウィンドウを作る前）でこれを返す。Placer はここで、待たせていた AX のリサイズを送れる（`StandIns::blocks` がクリップのときは `Asked` の間だけ true）。
- `Op::Make` に `plate: Option<Edges>`（大きくなる辺）を足す。スレッドは、P を S_old と同じ burst で作る。P は 1×1pt の単色の自分のウィンドウで、拡縮して `r(t)` に見せる。色は §3.6。
- P は `StandIns` の中に、S_old とは別のウィンドウごとの表（`plates`）として持ち、S_old と同じく `Asked → Made → Coming → Over` を進める。S_old は描けた時点で消えるが、P はエピソードの終わりまで要る（spring の行き過ぎ）ので、S_old の `StandIn` から切り離した。P が `Over` + `SEEN_FRAMES` になったら `Episode::fill` を false にする。P の AWAY は W の RESET と同じフレームに入る。
- `Op::Make { plate: Option<Edges> }` の P は、S_old の絵がなくても（撮影に失敗しても）作る。答えは `Reply::Plated { id, ask, plate: Option<u32> }`（作れなければ None）。P だけを頼む `Op::Plate` も同じ答え。
- 撮った絵は、いつも W の自分の大きさである（§0 の 1 を M1 で確かめる）。そのため `checks` はいつも true で、描き終わりの確認は、W の frame が目標の大きさになった最初のフレームから始められる（今は「着いて、自分の frame に見せた後」だけ）。

定数（今の値との関係）:

| 名前 | 値 | 意味 |
|---|---|---|
| `PICTURE_PATIENCE` | 100ms（今のまま） | `Pictured` が来なければ、絵なしで（S_old も確認もなしで）リサイズする |
| `PLATE_PATIENCE` | 100ms（新） | P を頼んでから、大きくなる W のリサイズが P を待つ上限。超えたら FILL のまま送る（§1.2） |
| `SEEN_FRAMES` | 2 フレーム（新） | `Motion` で S_old が見えたとみなすまで。一度も画面に出ていないウィンドウは、出してから約 14ms（144Hz の 2 フレーム）後に見えた（animation.md）。今の `COVER_SETTLE`（50ms）の代わり |
| `CROSSFADE` | 100ms（新） | S_old を alpha 1 → 0 にする長さ。`Motion` の残りがこれより短ければ、残りの長さ（ただし 2 フレーム以上） |
| `PAINT_PATIENCE`、`HOLD` | 今のまま | 描き終わりを待つ上限 |

### 3.1 シナリオ A: 離散リサイズとレイアウトの変化（`Motion`）

キーでのリサイズ、ウィンドウの追加・削除、スワップなど、`Motion` の始まる送信。時刻は 144Hz の例。

| 時刻 | meguriwm | Dock の transaction | 画面 |
|---|---|---|---|
| t0（`apply`） | エピソードを作る（アンカー、`grows`）。`Op::Make`（P は `grows` のとき）を頼む | W: MOVE(目標の原点) + SHOW(from) + Shift + Clip(from)。ボーダー: around(from) | 前と同じ。W は from に 1:1 |
| +0.3〜2ms | MOVE の応答。リサイズは `Pictured` を待つ | — | — |
| 各フレーム | `r(t)` を計算 | W: SHOW(r) + Shift + Clip(r)。ボーダー: around(r) | 縮小: W は 1:1 で切られる。拡大: W は FILL で `r(t)` を満たす |
| +8〜25ms | `Pictured` | — | — |
| どれかの軸で縮む | S_old が `Over` + `SEEN_FRAMES` になるまでリサイズを待つ（下の理由） | — | — |
| どれかの軸で大きくなる | P が `Over` + `SEEN_FRAMES` になるまでリサイズを待つ（§1.2）。両方なら両方（同じ burst で作るので、待ち時間はほぼ同じ） | — | — |
| `Made`（+13ms 前後）の次のフレーム | — | S_old: SHOW(r) + Shift + Clip(r) + ABOVE W。P: SHOW(r)（拡縮）+ Clip(r) + BELOW W | 約 2 フレーム後に S_old と P が見える。W を隠していないので、間に穴は空かない |
| P が見えたフレーム | `fill = false` | W: Shift（FILL なし） | 拡大で W がまだ小さい所は P の色 |
| リサイズの送信（そのフレームの応答の後） | AX（今と同じ: 原点、次に大きさ） | — | — |
| アプリのリサイズ（送ってから 10〜20ms） | — | 次のフレームから Dock が新しい bounds で Shift を計算 | 拡大: W が `r(t)` を超え、クリップで切られる。縮小: W は `r(t)` より小さいが、S_old が覆っている |
| frame の大きさ = 目標 | 描き終わりの確認を始める（`Op::Check`、W を撮る。クリップに影響されない） | — | — |
| 描けた（`Paint::New`、または `Blank` の後の `Old`） | `Fading { from: 1, start }` | S_old: SHOW(r) + Shift + Clip(r) + ALPHA(k) | 古い絵が新しい中身へクロスフェード |
| `Motion` が終わり、フェードも終わった | — | W: RESET（クリップも外れる）。S_old、P: AWAY。ボーダー: 今と同じ settle | W が自分の frame に 1:1、影が戻る |
| `Motion` が終わったが、まだ描けていない | 今と同じく目標に `Held` で留める | W、S_old、P とも目標に | 描けたらフェードして RESET。`PAINT_PATIENCE` / `HOLD` で打ち切る |

- **縮小の `Motion` で S_old を待つ理由。** アプリが S_old より先にリサイズすると、W は目標の大きさになり、まだ大きい `r(t)` との間に穴が空く（FILL で引き伸ばせば穴は空かないが、拡縮しない、という目的に反する）。待つのは `Pictured` + 作成 + 2 フレームの 40〜55ms で、`Motion`（約 650ms）の中に隠れる。今の 70〜110ms より短い。
- **拡大は P を待つ。** 待たずに送ると、FILL で引き伸ばしている W がアプリのリサイズで古い倍率のまま大きくなる（§1.2）。待つのは P の作成 + 2 フレームで、`PLATE_PATIENCE`（100ms）が上限。
- 目標が途中で変わったら（`retarget`）、決めたアンカーは変えず（まだ決めていない軸は、この一歩で大きさが変われば決める。§3.5）、新しい目標の AX を待たずに送る（絵はもうある）。描き終わりの確認はやり直す（`Look::Unchecked`）。新しい目標で初めて大きくなる軸ができて P がなければ、P を頼む（`Op::Plate`）。まだアプリにリサイズを送っていなければ、その間は FILL にし、リサイズは P を待つ。送った後なら FILL にせず、待たない。
- 運んでいるウィンドウと、大きさの変わらない移動は、エピソードを作らない（今の拡縮 1 の SHOW のまま）。
- **スライド（ワークスペースの切り替え）。** 始めは「スライドでは大きさが変わらない」と仮定していたが、隅に置いていたウィンドウが別の大きさのタイルへ戻ってくることがある（全面のタイルを持つワークスペースへ、別のワークスペースからウィンドウを移して戻る、など）。そのため、スライドの矩形（始めから終わりまで目標の大きさ）とウィンドウ自身の大きさが違えば、エピソードを始め、W をスライドの `r(t)` に Shift + Clip で見せる。S_old、P、リサイズの待ちは上の `Motion` と同じ（縮むなら S_old が見えるまで待つ）。スライドの矩形は大きさが変わらないので、アンカーは左・上になる。出ていくスライドでは、大きさの変わる途中のエピソードを続け、終わったら（画面の外なので）すぐ RESET する。余地がないとき、クリップを使えないとき、大きさが同じときは、今の拡縮 1 の SHOW のまま。

### 3.2 シナリオ B: マウスでのリサイズ（`Held`）

| 時点 | 動作 |
|---|---|
| ドラッグが留める | エピソードを作る（`from` = 今の frame、アンカーはドラッグで動かない辺。大きさの変わらない軸は、変わる一歩まで決めない。§3.5）。`grows` なら P だけを頼む（`Op::Plate`。撮影しない）。**撮影を待たない**（`picturing` を通さない）。W はその場で `r` に Shift + Clip で見せる。大きさの変わらない留め方（移動だけ）には、代役もエピソードも作らず、後でドラッグが大きさを変えたときにエピソードを始める |
| ドラッグ中の各フレーム | W: SHOW(r) + Shift + Clip(r)、P: SHOW(r) + Clip(r)。縮める側は W の生きた中身が 1:1 で切られる。広げる側は、P が出るまで FILL、出た後は P の色 |
| 留めた矩形が `DRAG_IDLE`（150ms）変わらない | 留めたウィンドウのうち、大きさが `r` と違うものに「止まったときのリサイズ」を 1 回する: 撮る → 次のフレームの `UPDATE` で W を `r` の原点へ MOVE（W の項目に `move_to`。Shift と Clip はそのまま。どちらも画面の座標で決まり、W の原点に依らないので、画面は変わらない）→ そのフレームの応答と `Pictured`（大きくなるなら、P が見えて FILL を切ったフレームの応答も）の後に AX で原点と大きさ（`AppHandle::resize`。離したときと同じ）→ S_old を出す → 描けたら消す（アニメーションのある設定ではフェード、ないときは切り替え）。ドラッグが続けば、S_old は `r` に 1:1 で付いていく。もう一度動いて止まれば、そのとき 1 回 |
| 離す | 今と同じく、目標を `Schedule` で送る（MOVE は VERIFY 付き、AX は応答の後）。リサイズの前に撮り（S_old がまだなければ）、§3.1 の「リサイズの送信」以降と同じ。frame が着き、描けたら RESET |

- 止まったときのリサイズは、今の「ドラッグ中はアプリに送らない」（重さの回避）を崩さない。送るのは、止まったときに 1 回だけである。
- **止まりの見分け方。** ポインタそのものではなく、ドラッグのレイアウトが留めた矩形を最後に変えた時刻（`Held::moved_at`、そのパスの `now`）から数える。ポインタが動いても矩形が変わらなければ（最小サイズに当たった、など）、止まったのと同じに扱う。Placer の `next_wake` がその 150ms 後を返すので、ポインタの報告が来なくてもコアがパスを起こし、そのパスで AX を送る（フレームの経路は AX を呼ばない、を保つ）。時刻はどれもパスの `now` で、テストで固定できる。
- 止まったときのリサイズは、撮影（`Pictured`）を待つ。大きくなるウィンドウは、さらに P が見えて FILL を切ったフレームの応答を待つ。P を頼んでから 150ms たっているので、`PLATE_PATIENCE` は止まった時から数え直す（P がまだ見えていないのは WindowServer が遅いときで、そのまま送ると引き伸ばしたままリサイズすることになる）。
- S_old が見えるのは待たない（`Episode::animates` が偽）。留めた W は目標の大きさの `r` に見せているので、アプリが先にリサイズしても穴は空かない（§3.3 と同じ）。代役の消し方（フェードか切り替え）は `Episode::fades` で決める。
- **原点を先に動かす理由。** 始めは大きさだけを送っていた（Shift が原点に依らないため）。しかしアプリは大きさだけを受け取ると今の原点から右・下へ大きくし、画面の端で切る。実機の E2E で、右のタイルの左辺を左へ広げるドラッグが、幅 373 のはずが 364 に切られ、右アンカーの見え方が 9px ずれた。離したときと同じく、Dock で原点を先に動かしてから原点と大きさを送る。frame は、元のまま → `r` の原点で元の大きさ → `r` と変わる（コアの浮動のウィンドウの `Resized::follow` は、原点が先に合うのを「まだ目標」とみなす）。
- 止まりのリサイズが撮影や P を待っている間に、ドラッグがまた動けば捨て、同じ矩形に戻って止まれば送り直す。離したときやウィンドウが目標から消えたときも捨てる（離したときの送信がリサイズする）。
- 止まったときのリサイズの後にドラッグが離されたら、frame がもう目標なので、`Schedule` は何も送らない。S_old は、描けるまで残る（大きさの変わらない送信で代役を外すのは、エピソードのないウィンドウだけ）。
- `general.resize_corner` などで角をつかむと、両方の軸が動く。アンカーは、つかんだ角の向かいの角になる（§3.5。`anchor_for` が、ドラッグで動かない辺を返す）。
- **アウトラインの見せ方（開発用のフラグ `--drag-outline`、設定の `meguriwm.resize.drag_outline`）。** リサイズのドラッグ中、W は動かさず（transform もクリップもなし）、ボーダーだけを `r` に見せる。止まったときのリサイズもしない。離したら §3.3 と同じ（エピソード + クリップ + P + S_old）。リリースの UPDATE で W をクリップして目標に見せ、その応答の後、撮れたらリサイズする。アプリが重いときや、影を消したくないときのためで、既定では使わない。フラグが設定より優先する。どちらも次に始まるドラッグから効く: 始まっているドラッグはそのままの見せ方で終わる（アウトラインのドラッグは W を一度も見せないので、途中で切り替えるとそこに取り残される）。移動のドラッグの隣のウィンドウと、すでに別の場所に見せているウィンドウ（`Motion` の途中）は、アウトラインにしない。

### 3.3 シナリオ C: アニメーションを切ったときのリサイズ（`unmoving`）

`animations.enabled = false` か `windowsMove` が無効で、サイズの変わる送信。普段の設定はこれである。

| 時刻 | 動作 | 画面 |
|---|---|---|
縮むだけのパス:

| 時刻 | 動作 | 画面 |
|---|---|---|
| t0 | エピソード + `Op::Make`。W: MOVE(目標) + SHOW(目標) + Shift + Clip(目標) | **最初のフレームから、目標の形に 1:1 で切られた W** |
| +8〜25ms | `Pictured` → **すぐに AX**（S_old を待たない） | — |
| `Made` の次のフレーム | S_old を ABOVE | S_old が古い中身を 1:1 で見せる |
| AX の 10〜20ms 後 | アプリのリサイズ | 形は同じ（W の大きさ = 目標） |
| 描けた | S_old を外す（フェードしない、1 フレームで替える）。次のフレームで W を RESET、S_old を AWAY | 新しい中身 |

どれかのウィンドウを大きくするパス（`place/defer.rs`）:

| 時刻 | 動作 | 画面 |
|---|---|---|
| t0 | パスを送らずに取っておく。パスでサイズの変わるウィンドウ（縮む隣も）ごとに、エピソード + `Op::Make`（大きくなるものは P も）。W は Dock に見せさせない | **何も変わらない**（古いレイアウトのまま） |
| +8〜25ms | `Pictured`。W は動いていないので、自分の大きさで撮れる | — |
| `Plated` の次のフレーム | P を BELOW、W の今の frame に（W の後ろなので見えない） | 何も変わらない |
| P が見えた（`Over` + `SEEN_FRAMES`） | パスを送る。W: MOVE + SHOW(目標) + Shift（FILL なし）+ Clip、P を目標へ、隣も目標へ、すべて 1 つの `UPDATE` で。その応答の後に AX | W は 1:1、足りない所は P の色。隣も同時に目標の形 |
| 次のフレーム | S_old を ABOVE | S_old が古い中身を 1:1 で見せる |
| AX の 10〜20ms 後 | アプリのリサイズ | W が 1:1 で目標を満たす |
| 描けた | S_old を外す。次のフレームで W を RESET、S_old と P を AWAY | 新しい中身 |

- **80〜100ms の遅れがなくなる仕組み。** 今は、代役が画面に出るまで（撮影 + 作成 + `COVER_SETTLE` 50ms）本物を隠せず、隠すまでアプリにリサイズを送れなかった。そのため、新しい中身が出るのが 80〜100ms 遅れ、その間は古い中身を拡縮した絵が見えた。方式 1 では形をクリップと平行移動が守るので、隠す必要がなく、撮影（8〜25ms）の直後に送れる。形は最初のフレームから正しい。
- **拡大は P を待ってから形を変える**（§1.2）。以前は、最初のフレームで W を目標に見せ、P が見えるまで大きくなる軸を FILL で引き伸ばしていた。P は撮影（8〜25ms）の後に作るので、引き伸ばしは 30〜50ms 以上続き（120Hz 以上ではもっと多くのフレーム）、キーでのリサイズで中身が横に伸びて見えた。今は、パスを丸ごと（縮む隣も、動くだけのウィンドウも）取っておき、大きくなるウィンドウの P が見えたら、1 つの `UPDATE` で全部を目標にする。待つ間は何も変わらないので、大きくなるウィンドウと縮む隣の間にも穴は空かない。
  - 代償として、形が変わるのがキーを押してから遅れる（ユーザーが受け入れた）。60Hz の仮想ディスプレイで、形が出るまでの中央値が 26〜30ms から 93〜106ms になった。新しい中身が出るまでは、0〜28ms 遅れただけである（AX のリサイズは前も P が見えるまで待っていた）。数字は animation.md の「拡縮しないリサイズ（2026-11-22）」。
  - 待つのは P を頼んでから 100ms（`PLATE_PATIENCE`）まで。超えたら、P を作れなかったら、Dock が P を拒んだら、すぐに送り、前と同じく FILL で引き伸ばす。
  - 待つ間に新しい目標が来たら、取っておいた送信を置き換える（エピソードの `to` と P も合わせる）。目標でなくなったら、その送信を捨て、S_old と P を片付ける（W は見せていないので RESET は要らない）。ドラッグ、ボタンの押下、ワークスペースのスライドのパスは待たないので、取っておいた送信もそのパスで送る。
  - エピソードの途中のウィンドウ（キーを押し続けたときの 2 回目以降など）は待たない。P はもう見えているので FILL にならない。
  - ウィンドウを閉じて隣が大きくなるときも待つ。その間、閉じたウィンドウのあった所は空いたまま見える（隣を引き伸ばしてそこに見せる代わりに）。
  - 取っておいた送信の settle は、送り出した時から数える。待つ間にコアが WindowServer で止まっても、2 回目として送り直さない。
  - 取り込みでは、引き伸ばしのフレームが 70〜80 から 0 になり、穴は 0 のままだった。
- **S_old を待たないことの代償。** kitty のように、リサイズしてから描くまで空になるアプリでは、S_old が出る前（送ってから 15〜30ms）に、空のウィンドウが 1〜3 フレーム見えうる。その後 S_old が古い中身を見せ、描けたら新しい中身になる（古い → 空 → 古い → 新しい）。M2 の E2E でこの「空のフレーム」を数え、多ければ、C でも縮小の `Motion` と同じく S_old が見えるまで待つ（40〜55ms）に切り替える。判断の基準は §4.3。切り替えは `place/clip.rs` の `UNMOVING_SHRINK_WAITS_FOR_STAND_IN` の 1 か所。
- **アンカーは左・上（`Episode::still`）。** §3.5 の決め方によらず、両方の軸を左・上に決める。Dock は読んだ bounds の大きさで右・下の平行移動を決めるので、右・下に寄せると、アプリのリサイズから次の `UPDATE` まで W がずれて見える。アニメーションを切ったときは、留めたウィンドウにフレームを送らないうえ、コアがアプリのリサイズを知るのが遅れることがある（E2E で、開いたばかりのウィンドウで 110ms）。`7f5d85a` では、右・下に寄せたものは S_old が見えるまでリサイズを待たせて覆ったが、新しい中身が出るまでが stripes で 102 → 131ms、Chromium の真似で 183 → 235ms に延びた。それでも E2E で 3 回に 1 回ほど、覆いが外れる瞬間のずれが読まれた。左・上なら、アプリのリサイズで左上は動かないので、ずれず、待たない。アプリはふつう左上から中身を並べ直すので、古い中身は最初のフレームから、新しい中身の出る位置に見える。
- **フェードしない理由。** アニメーションを切った設定なので、見せ方の切り替えも 1 フレームにする。S_old と W は形も位置も同じなので、替わるのは中身だけである。
- アニメーションを切ったときの移動のドラッグで離したウィンドウ（大きさの変わらないもの）は、今と同じ（エピソードなし）。

### 3.4 描き終わり待ち（Chrome / Electron / kitty）

`cover::Paint` の比べ方は変えない。変わるのは、いつ、何を比べられるかである。

| | 今 | 方式 1 |
|---|---|---|
| 前の絵 | 留めた直後、拡縮する前に撮れたときだけ使える。`Motion` とアニメーションを切ったときは、拡縮した後に撮れてしまうので使わない | いつも W の自分の大きさの絵。エピソードを始めたときの W（= S_old の絵） |
| 今の絵 | W を代役の下で自分の frame に戻した後だけ撮れる | W の frame が目標の大きさになったら、どのフレームでも撮れる（クリップも平行移動も撮影に効かない） |
| 確かめ始める時 | 着いてから（離して 1〜4 フレーム後） | アプリがリサイズした直後。`Motion` の間に確かめ終わることが多く、終わりで待たない |
| 待つ間に見えるもの | 拡縮した止まった絵 | 1:1 の止まった絵（S_old）。拡大なら外側は W 自身か P |

- Chromium の `Paint::Old`（ページが古い絵を左上に寄せたまま）は、S_old を残す理由になる。左上アンカーのとき、W の見た目と S_old の差は小さいので、`PAINT_PATIENCE` で打ち切っても、古い絵が右下で切れて見えるだけで、伸び縮みは見えない。
- kitty の `Paint::Blank` → `Old` は今と同じく描き終わりとみなす。
- 撮影（1 回 8〜25ms）は代役のスレッドで直列に行い、ウィンドウごとに同時に 1 つだけ頼む（今と同じ）。

### 3.5 アンカー辺の決め方

軸ごとに、その軸で見せる矩形の大きさが初めて変わる一歩の、`from`（直前に見せていた矩形）と `to`（新しい矩形）から決める。エピソードを始める一歩で大きさの変わる軸は、始めるときの `from`（今見えている矩形）と目標で決まる。

```
左右: dl = |to.left - from.left|, dr = |to.right - from.right|
      幅が変わらない → 決めない（左として送る）。dr + ε < dl → 右（右辺が動かない）。それ以外 → 左
上下: 同じく、上か下。同じなら上
```

- `Episode::decided` が決めた軸を持つ。決めていない軸は、Dock に左・上として送る。その軸では矩形と W の長さが同じ（大きさがまだ変わっていない）なので、どちらのアンカーでも見え方は同じで、後で決めても跳ばない。
- ドラッグの最初の一歩で全部を決めると、向きを誤る。左上の角をつかみ、最初の一歩が横だけなら、縦は上になってしまう（正しくは下）。移動だけの一歩の後に大きさの変わる一歩が来るとき、ウィンドウの frame を `from` にすると、F=(0,0,400,300) → (100,0,400,300) → (70,0,430,300) で左になってしまう（正しくは右）。そのため、ドラッグは直前に留めた矩形を `from` にする。

| 例 | アンカー | 見え方 |
|---|---|---|
| 左右 2 枚の左を広げる（境界が右へ） | 左タイル: 左。右タイル: 右 | どちらも動かない画面の端に中身が留まり、境界の側が切れたり出てきたりする |
| 上下 2 枚の上を広げる | 上タイル: 上。下タイル: 下 | 同じ |
| 角をつかんだマウスのリサイズ | つかんだ角の向かいの角 | ポインタと反対の 2 辺が止まって見える |
| ウィンドウの追加で 3 分割になる | 動きの小さい辺 | — |
| 大きさの同じスワップ | （エピソードなし） | 今の SHOW（拡縮 1）のまま |
| 大きさの違うスワップ（両方の辺が動く） | 左・上 | 両端が同じくらい動くので、競争の起きない左上にする（§2.6） |
| spring で行き過ぎる | 変えない | 行き過ぎた分は P が埋める |

- 動かない辺に留めるのは、画面の上で動く画素を減らすためである。中身の動きは、境界が動くところで切れたり出たりするだけになる。
- 同じなら左・上にするのは、アプリのリサイズで左上が動かず、§2.6 の競争が起きないためである。
- 一度決めた軸は、エピソードの間変えない。変えると、同じウィンドウの中身が `bw - vw` だけ跳ぶ。
- アニメーションを切ったときのリサイズ（§3.3）は、この決め方を使わず、左・上にする。
- 右・下に寄せて留めたウィンドウ（ドラッグ）は、アプリにリサイズを送ってから、コアが W の frame を送った大きさで見るまで、表示フレームごとに W の項目を送り直す（`Episode::reshifts`、上限 `RESHIFT_PATIENCE` の 500ms）。Dock はそのたびに今の bounds で平行移動を決め直すので、アプリのリサイズの後のずれは最大で次のフレームまでになる。S_old が見えるまでリサイズを待たせることはしない。
- S_old と P も同じアンカーで見せる。S_old は `from` の大きさなので、動かない辺の側で W の古い中身と重なる。

### 3.6 背景板の色

- 代役のスレッドが、撮った絵（`Pixels`）から、大きくなる辺に沿った幅 4px の帯の画素の中央値を取る（角の丸みの分は除く）。アプリが広げた所に描くのは、たいていその辺の背景色である。
- 撮らないとき（ドラッグの出だし）と、撮れないとき（画面収録の許可がない）は、そのウィンドウの前のエピソードの色を使い、それもなければ `NSColor.windowBackgroundColor`（今の外観で解決したもの）にする。
- P は 1×1pt の単色なので、作るのは速い（自分のウィンドウを作って塗るだけ、約 13ms の大半はウィンドウを作る時間）。M3 で、画面に一度出した P を使い回す（ディスプレイごとに数枚）と見えるまでが縮むかを測る。

### 3.7 角丸、ボーダー、影

- **半径。** ボーダーの painter はすでに `skylight::corner_radius` を読んでいる（読むのに 7.5ms かかる。`border/painter.rs`）。`Companion` に `radius` を足して、Placer がそれを使う。ボーダーがないとき（無効、浮動でないなど）は、代役のスレッドが `Op::Make` のときに読んで `Reply::Pictured` で返す。それまでは `FALLBACK_RADIUS`（9）。フレームの経路では読まない。
- **段の数。** 角 1 つを `ceil(r × scale)` 段にする（§2.3）。半径 10pt、2x なら 20 段で、1 段が 1px になり、どの画素も region の中か外のどちらかに決まる。WindowServer 自身の角はアンチエイリアスされるが、region は 0/1 なので、角の縁が 1px の段になる。1x の仮想ディスプレイでは目で見て分からなかった（Test 5）。2x は M1 で撮る。
- **ボーダーとの重なり。** ボーダーはウィンドウの外側に `by` だけ出て、内側の縁はアンチエイリアスされた曲線である。region の段はその内側にあり、重ならない。半径はボーダーと同じ値を使うので、ボーダーの内側の曲線と region の角は同じ中心を持つ。今と同じく、ボーダーは `around(r(t))` に拡縮して見せる（角は描いた大きさの半径のまま）。
- **影。** クリップしている間、W の影はない（S_old と P も影がない。今の代役も影がない）。エピソードの終わりの RESET（とクリップの解除）で戻る。今の方式でも、`Motion` の間は W を点に縮めて隠しているので、影がないのは同じである。終わりに影が戻る瞬間が目立つかは M2 で見る。

### 3.8 フレームの組み立て（`frame.rs` の変更）

```rust
// Cx::moving / Cx::held の中、W を見せるところ
match episodes.get(&id) {
    Some(e) => {
        updates.push(e.window(id, r, alpha));        // At(r) + Shift{anchor, fill} + Clip::To(r, radius, scale)
        stand_ins.frame_clipped(id, r, e, updates);   // S_old: At/Above(r) + Shift + Clip + alpha、P: At/Below(r) + Clip
    }
    None => { /* 今のまま（point_in を含む） */ }
}
```

- 1 つのエピソードの 1 フレームは、W、S_old、P、ボーダーの最大 4 項目である。今は W、S_old、ボーダーの 3 項目。1 項目が 68 → 112 バイトになるので、10 枚のリサイズで 1 フレームの `UPDATE` は約 2KB 増える（ソケットの 1 回の書き込み）。
- `held()` の「見せ方が前と同じなら送らない」（`h.shown`）は、Shift の結果がアプリのリサイズで変わるので、右・下のアンカーのときだけ、W の大きさも比べる（今の `held_resized`）。左・上なら矩形だけ比べればよい。
- `framed()`: `Clip::To` が拒まれた・適用されなかった W は、今の SHOW と同じく RESET に回し、エピソードを捨てる。S_old と P が拒まれたら `refused`（代役なしで続ける）。

### 3.9 クリップを使えないとき

| 条件 | 動作 |
|---|---|
| ブリッジに bit 7 がない（シンボルがない） | 今の方式（拡縮 + 1pt + 代役）。起動時に stderr に 1 行 |
| `--no-clip`（新しい開発用のフラグ） | 同じ。比べるための E2E で使う |
| `meguriwm.resize.scale = true`（設定） | リサイズだけを今の方式（拡縮 + 代役）で見せる。代役のスレッドとビューポートのクリップはそのまま使う（`--no-clip` より狭い）。途中で切り替えると、クリップで見せているウィンドウはその場で RESET し、次のリサイズから今の方式になる |
| `meguriwm.resize.drag_outline = true`（設定）と `--drag-outline`（開発用のフラグ） | クリップするときに、リサイズのドラッグをボーダーだけで見せる（§3.2）。フラグが設定より優先する |
| `meguriwm.resize.live = true`（設定） | リサイズのドラッグの各ステップを、その場で AX のリサイズとして送る。`Held` に留めず、エピソードも S_old も P も作らず、止まったときの一時リサイズもしない。`scale` と `drag_outline` より優先する。途中で切り替えると、進行中のドラッグの代理表示を片付けて RESET し、次のパスから新しい見せ方になる（[animation.md](../development/animation.md#実ウィンドウのライブリサイズmeguriwmresizelive)） |
| `MAX_CLIPPED` / `MAX_SHOWN` の余地がない | そのウィンドウはエピソードを作らず、今の方式で見せる |
| 代役のスレッドがない（画面収録の許可がない） | エピソードは作る。S_old も P もなく、W は終わりまで FILL。描き終わりは確かめない |
| `--no-animations`（時計も transform もない） | 今と同じ（AX だけ）。Dock の UPDATE を使わない |

今の方式のコード（`point_in`、`Stand::Hiding` / `Hidden`、`COVER_SETTLE`）は、bit 7 がないときのために残す。M3 の後、しばらく使って問題がなければ、消すかを決める（§5）。

## 4. 段階と確かめ方

### 4.1 M1: Dock のプロトコルと payload（meguriwm の見え方は変わらない）

変更するファイル: `native/protocol.h`、`native/payload.m`、`src/protocol.rs`、`src/client.rs`、`src/lib.rs`、`src/native_tests.rs`、`docs/development/dock-injection.md`。`WindowUpdate` の欄が増えるので、`meguriwm/src/place/` は `fit: Fit::Scale, clip: Clip::Keep` を足すだけの機械的な変更が入る。

単体テスト（`cargo test -p meguri-dock`、`native_tests` の test host で payload を読み込む）:

- 項目の符号化: オフセット 68 / 100 / 104 / 108 に clip rect、radius、scale、anchor が入る。112 バイトになる
- `update()` の検査: bit 7 がないのに `Clip` / `Fit::Shift` / `Below` を使うとエラー。組み合わせの禁止（`Reset + Clip::To`、`Fit::Shift + Show::Raise`、`Below { window: 0 }`）
- payload の `update_ops_valid` が、禁止の組み合わせを `MG_BAD_REQUEST` にする
- `MG_MAX_CLIPPED` を超える CLIP は `Refused`
- region の段の計算（`inset` の値、段の数の上限、半径を `min(w, h) / 2` に収める）を、C の関数として test host から呼ぶ

実機の example（`crates/meguriwm/examples/clip.rs`、今の `transform.rs` と同じく fixture 1 枚に UPDATE を直接送る）:

1. Shift（左上、右下のアンカー）+ Clip で、Dock の transform が `[1 0 0 1 | -x0 -y0]` になる（`SLSGetWindowTransform` で読む）
2. FILL: 小さいウィンドウは引き伸ばし、大きいウィンドウは 1:1
3. Clip を付けたまま平行移動だけを変え、クリップが画面に留まる（画素）
4. 平行移動したウィンドウを `SLSHWCaptureWindowList` で撮り、自分の大きさの全体が写る（§0 の 1）
5. RESET でクリップも外れ、影が戻る（画素）
6. `NULL` での解除を 20 回繰り返し、Dock の PID が変わらない（プローブでは落ちていないが、本体の payload でも確かめる）
7. クリップしたまま 2 本目の接続を閉じ、payload が外す。Dock に SIGTERM を送り（仮想ディスプレイ、fixture だけ）、WindowServer が外す
8. BELOW: 自分のウィンドウが W のすぐ下に入る（`CGWindowListCopyWindowInfo` の前後の順で読む）
9. 角丸の region を 1x と 2x（内蔵ディスプレイか、2x の仮想ディスプレイ）で撮り、`corner_insets` が `0.29 r` ± 1px（§0 の 2）
10. クリップの外をクリックし、後ろの fixture のウィンドウがクリックを受ける（§0 の 3）

### 4.2 M2: シナリオ C と A

変更するファイル: `place/clip.rs`（新）、`place/mod.rs`、`place/motion.rs`、`place/frame.rs`、`place/stand_in.rs`、`cover.rs`、`border/painter.rs`（`Companion` の `radius`）、`cli.rs` / `run.rs`（`--no-clip`）、`docs/development/animation.md`。

- 背景板はまだ作らない。大きくなる軸は終わりまで FILL にする（P の代わり）。
- `Reply::Pictured`、クリップのときの代役の状態（`Pictured`、`Fading`）、`Motion` とアニメーションを切ったときにも描き終わりを確かめること、クロスフェード（A）と切り替え（C）。

単体テスト（`place/tests/clip.rs`、今の `tests/stand_ins.rs` と同じ作り）:

- C の縮小: 最初の `UPDATE` に W の MOVE + Shift + Clip(目標) がある。`Pictured` の直後に resize が出る（`Over` を待たない）
- A の縮小: resize は S_old が `Over` + 2 フレームになるまで出ない。A の拡大: `Pictured` の直後に出る
- アンカー: §3.5 の表の各行
- エピソードの間、W の項目に `point_in` の矩形が一度も出ない。`Fit::Scale` で大きさの変わる SHOW が一度も出ない
- 描き終わりの確認が、frame が目標の大きさになった最初のフレームから始まる。`Paint::New` で `Fading` に入り、alpha が単調に下がる
- 終わりの RESET と S_old の AWAY が同じ `UPDATE` に入る
- `can_clip = false` のとき、今のテスト（`tests/motion.rs`、`tests/stand_ins.rs`、`tests/drag.rs`）がそのまま通る（`Placer::linked` に `clips` を渡し、両方で走らせる）

### 4.3 M3: シナリオ B、背景板、仕上げ

- `Held` のエピソード、`DRAG_IDLE` の止まったときのリサイズ（Dock で原点を動かしてから、原点と大きさの AX。§3.2）、アウトラインの見せ方。
- 背景板: `Op::Make { plate }`、`Show::Below`、色（§3.6）、`fill` の切り替え、使い回しの計測。
- `docs/development/animation.md` の「代役」「動きながらのリサイズ」「アニメーションを切ったとき」「ドラッグ中」「既知の課題」を書き直す。

単体テスト: ドラッグの出だしで撮影を待たない（`picturing` が真にならない）、P が `Over` になった次のフレームで `fill` が false、止まったときのリサイズが 1 回だけ出る、ドラッグが続くと S_old が付いていく。

### 4.4 E2E と画面の取り込み

`tools/fixture/tile_e2e.py` に足すもの（transform と bounds を SkyLight から読むだけ。今の 10ms ごとの標本を使う）:

| 確認 | 合格の条件 |
|---|---|
| 拡縮しない | クリップのあるビルドで、サイズの変わる手順の間、どの fixture のウィンドウの transform も `a = d = 1`（FILL の軸は除く。FILL は大きくなる軸で、W が目標より小さい間だけ） |
| 隠さない | 1pt の矩形に見せたウィンドウが一度もない |
| 戻る | 各手順の後 1 秒以内に、どのウィンドウも自分の frame に見え、クリップが外れている（画素で影の帯が戻る。`SLSCopyWindowClipShape` は他の接続から読めなかったので使わない） |
| 比べる | `--no-clip` と既定で同じ手順を走らせ、`anim` の行の `took`、`unpainted`、`waited` を並べて出す |

画面の取り込み（`CGDisplayStream`、144Hz、仮想ディスプレイ。animation.md の取り込みのプローブを使う）で自動に数えるもの。fixture のウィンドウは、プローブと同じく左端から測った模様（32pt の縞と色の区画）を描く。

| 数えるもの | 方法 | 目標 |
|---|---|---|
| 伸び縮みしたフレーム | ウィンドウを横切る 1 行で縞の周期を測る。`32 × scale` から 1px 以上ずれたフレーム | 0（FILL の間を除く。M3 の後は P が出た後 0） |
| はみ出し・足りない | 各フレームのウィンドウの外接矩形を、その時刻の `r(t)`（meguriwm のログ）と比べる | ±1px |
| 穴 | タイルの間の、壁紙の色の列（ボーダーの幅を除く） | 0 |
| 空のフレーム（C） | kitty（既定の `resize_debounce_time`）で、ウィンドウの内側が背景だけのフレーム | 0。1 回のリサイズで 2 フレーム以上なら、C も S_old を待つ（§3.3） |
| 古い中身のフレーム | Chrome（リサイズで 100ms 待つページ）で、ページの絵が前の絵のまま S_old の外に見えたフレーム | 0 |
| 形が出るまで（C） | キーを押してから、ウィンドウが目標の形に見える最初のフレームまで | 縮小 1 フレーム、拡大 1 フレーム（FILL）。今の 80〜100ms の拡縮した絵との比較を記録 |
| 新しい中身が出るまで（C） | キーを押してから、`Paint::New` 相当の絵が見えるまで | 今（80〜100ms + 描画）より短い |
| フレームのコスト | `slow frame … dock=` の数と、`Animations::slowest` | 今と変わらない（`--no-clip` との比） |

手で確かめるもの（自動にしない）: 2x のディスプレイでの角の段、影が戻る瞬間、アウトラインの見え方、Chrome / T3 Code / kitty / VS Code の普段の操作。普段使いの meguriwm は止めてよい（終わったら app の中のバイナリで `service start` して戻す）。

## 5. 決めていないこと

1. ~~**アウトラインの見せ方の設定のキー。**~~ 決めた: `meguriwm.resize.drag_outline`（MeguriWM 独自の名前空間）を作り、`--drag-outline` は開発用に残す（フラグが設定より優先する）。Hyprland に相当するキーはないままなので、同じファイルを Hyprland で読むとこのキーだけがエラーになる（`meguriwm.super` と同じ扱い）。
2. ~~**C で S_old を待つか。**~~ 待たない（2026-11-22 に決めた）。kitty のリサイズ直後の短い空の期間は気にしない。`UNMOVING_SHRINK_WAITS_FOR_STAND_IN = false` のまま。
3. **クロスフェードの長さを設定にするか。** 今は定数（100ms）。Hyprland の `fadeSwitch` などの葉を流用するのは意味が違う。
4. **今の方式（拡縮 + 1pt）のコードを消すか。** bit 7 が立たないのは別の macOS のときだけである。プラットフォームの方針（[platform-policy.md](platform-policy.md)）で対象の OS を 1 つに絞るなら、消してよい。
5. **影。** クリップしている間に影をなくさない方法（例: 縮小で W が `r(t)` の内側に収まったら、その時点でクリップを外す）は、影がエピソードの途中で出入りするので試していない。
6. **背景板の使い回し。** 一度画面に出した自分のウィンドウが、2 回目から速く見えるかは測っていない（§3.6）。
