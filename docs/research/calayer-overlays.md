# CALayer のオーバーレイ（調査）

オーバーレイ（ボーダー、代役、背景の板）を、CPU 描画（`SLWindowContextCreate` → 塗り → `SLSFlushWindowContentRegion`）から CALayer + IOSurface に移せるかを調べた。動機は 2 つ。

1. 約 500ms の WindowServer の停止（[border.md](../development/border.md) の「描画がコミットを待つこと」と「WindowServer が 500ms 止まった」）
2. `SLSHWCaptureWindowList` が transform の掛かった見た目で撮ること（[animation.md](../development/animation.md) の「撮影のオプションの bit 19」）

ここまでは静的な調査（macOS 26.2 25C56 の dyld 共有キャッシュの逆アセンブル、ObjC ランタイムの読み出し、参考実装）。実機で確かめるプローブは [probes/calayer/](probes/calayer/README.md) にある。2026-11-23 に仮想ディスプレイ（60 Hz、scale 1）で 2 度回した。1 度目（プローブは 7ca1a9c の版）を「実測」に、それを受けて直した版（6ac1623）の 2 度目を「2 度目の実測」に書いた。調査はここで止めている。再開するときの手順は「止めた時点で残っていること」にある。各項目に、どう知ったかを書く。

- **確認**: 逆アセンブルか、定数・メソッド表の読み出しで確かめた
- **参考**: 動いている参考実装がそうしている
- **実測**: 2026-11-23、仮想ディスプレイ（60 Hz、scale 1）でプローブを回して見た
- **推定**: 状況からの推測。プローブで確かめる

## 結論（静的な調査の段階。実測は次の節）

- **`kSLSCaptureIgnoreDeformingTransforms` は bit 19 そのものである（確認）。** 値は `uint32_t` の `0x80000`。しかも IOSurface 版の撮影は、今の `SLSHWCaptureWindowList` と同じメッセージ（id 0x1513）で同じサーバー関数に行く。API を変えても bit 19 の「拡大は外れるが平行移動が残る」は変わらないと見てよい。別の経路なのは `SLSCaptureWindowsContentsToRectWithOptions` だけで、そちらでの bit 19 の扱いはプローブで見る。
- **今の撮影も、もう IOSurface である（確認）。** `SLSHWCaptureWindowList` は内部で IOSurface 版を呼び、返った IOSurface を `CGDataProviderCreateDirect` で包んだ CGImage を返す。コピーが起きるのは、その CGImage を CPU でオーバーレイに描くとき（`CGContextDrawImage`）と、cover.rs の `Pixels::of`（`CGDataProviderCopyData`）のとき。CALayer の `contents` に IOSurface（または CGImage）を渡せば、描画のコピーはなくなる見込み（推定）。
- **CA の窓は作れる見込みが高い（参考）。** rift の作者の `cgs` crate（0.5.3）が、`SLSNewWindowWithOpaqueShapeAndContext` で作った窓に `SLSAddSurface` + `SLSBindSurface(cid, wid, sid, 4, 0, contextId)` で `CAContext` を結び付けて使っている（rift のミッションコントロールのプレビュー）。ただし、主接続・主スレッドでの話で、MeguriWM のような別接続・run loop のないスレッドで動くかは未確認。
- **500ms の停止の仕組みが具体的になった（確認 + 推定）。** 26.2 の `SLSTransactionCommit` は CA の commit で運ばれ（`sls_transaction_commit_ca`）、接続ごとに「最後の transaction」を覚える。その後で同じ接続から呼ぶ多くの読み出し（`SLSCopyWindowClipShape`、`SLSWindowQueryWindows`、窓の bounds・alpha・transform の取得、撮影など）は、`SLSConnectionSynchronizeSLSCATransaction` → `SLSTransactionWait` で、その transaction が WindowServer で適用されるまで待つ。CPU 描画の `CGContextClearRect` が待ったのはこの経路。CA の layer の更新は QuartzCore の commit で、この同期を呼ばない見込み（SkyLight の同期関数は export されておらず、QuartzCore からは呼べない）。ただ、WindowServer 自体が詰まっているなら、CA の commit も遅れて画面に出るだけかもしれない。止まるのが描き方のせいか WindowServer のせいかは、プローブの stall で分ける。

## 実測（2026-11-23、仮想ディスプレイ 60 Hz、scale 1）

7ca1a9c の版のプローブで、show、`show --ca-conn main`、`capture --fixture`、`stall --fixture` を回した。どれも終了コード 0 で、後片付けも済んだ。

### CA の窓（show）

- **別の接続で動く（実測）。** `allowsCGSConnections` は true。`SLSNewConnection` の接続に `contextWithCGSConnection:` で作った context を kind 2 の窓に結び付けられ、`surface_errors` はすべて 0。主接続（`--ca-conn main`）でも同じ。
- **重ねた次の読み取りで出ている（実測）。** `ca-color` と `ca-surface` の `visible_after_order_ms` の中央値は 0.07 ms と 0.05 ms（1 回目の `ca-color` だけ 10 ms）。画面の読み取り 1 回より短いので、「重ねる transaction のコミットの前に、もう CA の内容が届いていた」と読める。1 フレーム以内。
- **layout（実測）。** `contentsGravity = topLeft` は見た目の左上に効き、上下は逆にならない。`cornerRadius` + `masksToBounds` で角は切れ、絵の外は layer の背景色。
- **窓の操作が layer の内容に効く（実測）。** 自前の接続から掛けた transform（右半分が背後の色になる）、alpha 0.4、global clip（左半分だけ残る）。表示中の `backgroundColor` の変更は 0.54 ms で画面に出た。`borderWidth 6` / `cornerRadius 16` の輪は、縁が橙、内側と角の 1 pt が背後の色。
- **CPU の窓が出なかった（実測。原因は未確定）。** overlay.rs と同じつもりの CPU の窓は、5 回とも 2 秒以内に画面に出なかった。CPU で描いた被写体を撮っても真っ白で、描いた内容が WindowServer に届いていない。MeguriWM 本体では同じ作りのオーバーレイが出ているので、プロセスの違い（meguriwm と examples/border.rs は AppKit を起こしている。プローブは起こしていなかった）か、7ca1a9c の版の手順（gstate、`CGContextFlush`、`SLSWindowThaw` を省いていた）の違いと見ている（推定）。直した版は、overlay.rs と同じ手順にしたうえで、足りないものを順に足して出る条件を探す（`cpu_fix`）。
- そのため、この回の `ca-capture` / `ca-capture-cgimage` も -1（撮った被写体が白いので、中央の色が変わらなかった）。CA の窓に撮影の絵を入れる経路そのものは、まだ確かめていない。

### 撮影（capture）

被写体が白かったので、自前の窓の幾何（`first_yellow_x` など）はすべて -1 で、読めたのは大きさと時間だけ。

| 条件 | hw / seed / ios / ctrframe | hw19 / ios19 | ctrframe19 |
|---|---|---|---|
| `stretch_x1_5` | 960×420 | 640×420 | 960×420 |
| `stretch_x1_5_y1_25_translate_40_30` | 960×525 | 640×420 | 960×525 |
| `shrink_x0_6` | 384×420 | hw19 は空の配列、ios19 はエラー 1000（0.01 ms） | 384×420 |

- **bit 19 は拡大を外す（実測）。** hw19 / ios19 は伸ばしても元の 640×420。平行移動が残るかは、幾何が -1 なので今回は分からない。
- **bit 19 は縮小では撮れなくなる（実測。理由は推定）。** `shrink_x0_6` で hw19 は空、ios19 は 1000（`kCGErrorFailure`）。サーバーは bit 19 のとき transform の変形を外した枠で撮るが、その枠と「窓が画面で占める範囲」の扱いが縮小で合わなくなり、撮る対象がなくなると見ている（推定。サーバーのその先は追っていない）。MeguriWM の使い方では、縮小中に bit 19 で撮ることに頼れない。撮る前に transform を外す今の作り（animation.md）は残す。
- **`ctr` / `ctr19` は自前の窓でいつもエラー 1000（実測）。** プローブが矩形に `CGRectNull` を渡していたため。この関数（`_XWindowListCreateImageFromArray` → `captureWindowList` の経路）は、画面上の矩形を合成して撮るもので、空の矩形を「窓の枠」と読み替えない（推定。`ctrframe` は同じ窓で撮れた）。`ctr` は「矩形なし」の使い方ができない、とだけ読む。
- **`ctrframe19` は伸びたまま（実測）。** 960×420 で、bit 19 は効かない。静的に見たとおり、bit 19 を扱うのは IOSurface の経路（`create_iosurface_for_window_list`）で、`ctr` は別の経路なので、bit 19 が見られていないと読める（確認した経路の違い + 実測）。平行移動の問題の逃げ道にはならない。
- **fixture の窓の `ctr` は 708×488、`first_yellow_x` 34、`first_yellow_y` 26（実測）。** `ctr` は窓の影まで含めて撮る。fixture はシステムの影を持つ普通のアプリの窓（オーバーレイと被写体は影なし）。幅は左右 34 pt ずつ、高さは上 26 pt と下 42 pt（影が下にずれる）で、640×420 の外に影の余白が付いた大きさと合う（推定。fixture の撮影の PNG は書いていないので、絵では確かめていない）。同じ窓を hw と seed は 640×420 で撮った（実測）ので、hw のオプション（bit 11 と bit 8）のどちらかが影を外していると見ている（推定）。
- **時間（実測）。** 自前の窓の hw は 0.2〜0.5 ms。fixture の窓の hw は 8.18 ms、seed は 7.08 ms、`ctr` は 6.86 ms。
- **fixture の窓の `ios` はエラー 1002 で 0.01 ms（実測）。** `SLSHWCaptureWindowList` は、既定で撮れない窓（他のアプリの窓）を ScreenCaptureKit の代理（`SLSHWCaptureWindowListToIOSurfaceProxying`）に回し、自前の窓だけを直接の経路（`…ToIOSurfaceProxied` に全部 0xff の token）で撮る（確認: `hw_capture_window_list_common` の逆アセンブル）。プローブの `ios` は直接の経路を他のアプリの窓に使ったので、サーバーがすぐ断った（1002 は `kCGErrorInvalidConnection`。「この接続にはその窓を撮る権利がない」の意味で返していると見る）と読める（推定）。fixture の 8 ms は代理の往復の分。直した版は、代理の経路（`iossck`）と、本物の audit token を渡す直接の経路（`iostoken`）を試す。今のところ「`…Proxied` を直に呼べるのは自前の窓だけ」として扱う。
- **IOSurface は BGRA、`bytes_per_row` は幅 × 4（実測）。** 行の詰め物も圧縮もない。

### 停止（stall）

- **500ms の停止は出なかった（実測）。** cpu も ca も、すべての呼び出しで `over400` は 0、`over100` も 0。
- **約 50 ms の待ちは cpu と ca の両方にある（実測）。** 並行する `SLSWindowQueryWindows` の p99 は cpu で 49.1 / 49.3 ms、ca で 49.7 / 49.0 ms、最大 51〜54 ms。ca のフェーズでも、オーバーレイの transaction の最大が 52〜53 ms、AX のリサイズの最大が 52 ms。描き方によらず、リサイズ中に約 3 フレームの待ちが起きる。WindowServer がアプリのリサイズを適用するのを待っていると見ている（推定）。
- cpu の撮影は p50 8.4 ms、ca は 0.09 ms。ca が速すぎるので、ca のフェーズの撮影はほとんど何も撮っていなかったと見る（推定）。
- ただし、この回の cpu のフェーズは、上のとおり CPU の描画が WindowServer に届いていなかったので、今の MeguriWM と同じ仕事をしていない。停止の有無の結論には使えない。直した版は、停止が出たときの条件に合わせた（非同期のコミット直後の最初の描画、リサイズ中に新しい `SLSNewWindow` を作って描くこと、ボーダーと代役の 2 スレッド、`lock_overlays` 相当の `--serialize`、別の接続から掛ける transform の `--bridge-conn`、長く回す `--seconds 60`）。`--bridge-conn` は同じプロセスの別の接続で、Dock（別のプロセス）からの commit とは同じではない（README の stall を参照）。

## 2 度目の実測（2026-11-23、6ac1623 の版、仮想ディスプレイ 60 Hz、scale 1）

README の「実行」のコマンドをそのまま、show、`show --appkit`、`capture --fixture`、stall（既定、`--serialize`、`--bridge-conn`、長い stall）の順に回した。どれも終了コード 0 で、プローブと fixture のプロセスは残らなかった。

### CA の窓と CPU の窓（show）

- **CA の窓は 1 度目と同じく、重ねた次の読み取りで出た（実測）。** layout（topLeft、角丸、絵の外は背景色）と `ca-window-ops`（transform、alpha 0.4、global clip、色の変更、輪）も同じ結果。`ca-capture` / `ca-capture-cgimage`（撮影の絵を contents に入れたもの）も出た。
- **CPU の窓は、出る条件が 1 つだけ見つかったが、本番の行では出なかった（実測。原因は未確定）。** `cpu_fix_try` では `runloop`（flush のあとメインスレッドの run loop を 1 回回す）だけが、重ねる前の撮影で橙になり、重ねた直後に画面に出た。`none` / `region` / `caflush` は重ねる前の撮影が黒で、内容が WindowServer に届いていない。ところが、その fix を付けたはずの `variant: cpu` の行は 5 回とも -1 だった。試しの回は「描いてから 30 ms 待ち、撮ってから重ねる」、本番の行は「描いてすぐ重ねる」という違いがある。
- **`--appkit` では CA の窓も出なかった（実測）。** CA の variant もすべて -1、`subject_check` も false で、`ca-window-ops` の色の変更と輪だけが見えた。AppKit（`NSScreen.mainScreen`）に触ったあと、メインスレッドに暗黙の CATransaction が開いたままになり、run loop が回らないので、明示した transaction がその中に入れ子になってサーバーに届かない、と見ている（推定）。
- 読み方: meguriwm はメインスレッドで NSApplication の run loop を回し（`observe/workspace.rs`、`run.rs`）、ボーダーと代役は別スレッドが自分の `SLSNewConnection` の接続で描く（`border/painter.rs`、`cover.rs`）。プローブのメインスレッドは run loop を回していない。CPU の窓が WindowServer に届くには、メインスレッドの run loop が要るらしい（推定）。

### 撮影（capture）

被写体は CA の窓で、`subject_check` は ok（模様が左上から等倍で画面に出ていた）。今回は幾何まで読めた。

| 条件 | hw / seed / ios / iostoken / iossck / ctr / ctrframe | hw19 / ios19 / iossck19 | ctrframe19 |
|---|---|---|---|
| `identity`、`translate_120_60` | 640×420、ずれなし | 640×420、ずれなし | 640×420、ずれなし |
| `stretch_x1_5` | 960×420、縞の周期 48 | 640×420、周期 48、黄色の縁が x 334〜339 | 960×420、周期 48 |
| `stretch_x1_5_y1_25_translate_40_30` | 960×525、周期 48 / 40 | 640×420、周期 48 / 40、黄色が x 348〜353 | 960×525 |
| `shrink_x0_6`（と平行移動付き） | 384×420、周期 19.2 | 撮れない（none） | 384×420 |

- **平行移動だけなら、どの撮り方も影響を受けない（実測）。**
- **bit 19 は役に立たない（実測）。** 大きさは窓の本来の 640×420 になるが、中身は伸びたまま（周期 48）で、伸びた絵の一部を横にずらして切り出したものになる（赤から青への境目が入らず、黄色の縁が真ん中に出る）。「拡大は外れるが平行移動が残る」は、実際には「大きさだけ戻り、中身は伸びたまま、ずれて切り出される」だった。縮小では撮れない。撮る前に transform を外す今の作り（animation.md）は残す。
- **他のアプリの窓を IOSurface で撮れるのは `iossck`（`SLSHWCaptureWindowListToIOSurfaceProxying`、ScreenCaptureKit の代理）だけ（実測）。** fixture の窓を 640×420 で正しく撮れ、7.0 ms。`ios` / `iostoken`（`…ToIOSurfaceProxied`）は、本物の audit token を渡しても none。今の hw（7.5 ms）も中で同じ代理を通るので、撮る時間は変わらない。得になるのは、撮った絵を CPU でオーバーレイに描き写す手間（`CGContextDrawImage`）がなくなることだけ。
- **自前の窓なら速い（実測）。** `ios` 0.15〜0.4 ms、hw 0.2〜0.9 ms、`iossck` は自前の窓でも代理を通るので 6.6〜7.4 ms。
- fixture の窓: hw 7.5 ms、seed 6.6 ms、`ctrframe` 640×420 で 6.3 ms、`ctr` は影込みの 708×488（1 度目と同じ）。
- `method: screen` の行（画面に見えている絵の解析）は、今回はどの条件でも絵が取れなかった（原因は調べていない）。

### 停止（stall）

| 実行 | 種類 | `query_windows` の最大 | 代役の作成 p50 | 代役の解放 p50 | 代役の 1 周期 p50（over400） | ボーダーの作成 p50 | fixture の AX リサイズ p50 |
|---|---|---|---|---|---|---|---|
| 既定（8 秒 × 2 往復） | cpu | 51〜52 ms | 3.0〜7.6 ms | 0 ms | 16.6〜17.9 ms（0） | 1.4〜3.0 ms | 0.5〜0.6 ms |
| | ca | 53 ms | 31〜63 ms | 35〜94 ms | 93〜169 ms（0） | 11〜29 ms | 2.5〜3.9 ms |
| 長い stall（60 秒、ボーダー 8、作り直し 3 周期ごと、代役 33 ms ごと、`--bridge-conn`） | cpu | 54〜55 ms | 8.3 → 37.5 ms | 0.1 ms | 18.0 → 48.9 ms（0） | 3.3 → 16.5 ms | 0.5 → 9.5 ms |
| | ca | 54〜65 ms | 241〜280 ms | 337〜377 ms | 603〜678 ms（88〜100） | 101〜129 ms | 24〜29 ms |

`--serialize` と `--bridge-conn`（8 秒）も同じ傾向で（ca は cpu より大幅に遅く、over400 はなし）、`--serialize` の ca は既定よりやや速かった（代役の作成 p50 12〜24 ms）。`--bridge-conn` の `bridge_check` は effective（3 つ目の接続から掛けた transform が効いた）。

- **500ms の停止は、どの実行でも出なかった（実測）。** 並行する `SLSWindowQueryWindows` の最大は 65 ms、p99 は約 49 ms で、cpu と ca で同じ。約 3 フレームの待ちは描き方によらずある（1 度目と同じ）。
- **CA の窓は、作るのと捨てるのが CPU の窓の 10〜100 倍遅い（実測）。** 窓を代役と板ごとに毎回作って捨てる今の meguriwm の使い方を CA にすると、代役 1 組に数百 ms かかる。
- **CA の段階のあと、WindowServer 全体が重くなっていく（実測。原因は未確定）。** どの実行でも 2 回目の ca は 1 回目より遅く、ca のあとの cpu も最初の cpu より遅い（長い stall の代役の作成 8.3 → 37.5 ms、fixture の AX リサイズ 0.5 → 9.5 ms）。ca の段階では fixture 自身のリサイズも 24〜29 ms に遅れた。CA の context や surface がサーバー側に残っている（後片付けの漏れ）のか、`-[CAContext invalidate]` そのものの費用なのかは、切り分けていない。プローブの終了後、WindowServer の CPU 使用率は 18% で、残ったプロセスはなかった。
- **ただし、cpu の数字はまだ当てにならない（推定）。** stall の描画はワーカースレッドで行い、メインスレッドは run loop を回さずスレッドを待つだけ。ワーカースレッドで `CFRunLoopRunInMode` を呼んでも回るのはそのスレッドの run loop なので、show で見つかった `runloop` の fix は効いておらず、CPU の描画は画面に届いていなかった見込みが高い。届いていなければ、cpu の段階は今の meguriwm より軽い仕事しかしていない。

### 2 度目の実測から言えること

- CA の窓に載せること自体（表示、layout、窓の操作、撮影の絵を contents に入れること）は使える。
- bit 19 は捨てる。撮る前に transform を外す今の作りを続ける。
- 撮影を IOSurface にしても、他のアプリの窓では撮る時間は変わらない（約 7 ms）。
- CA にするなら、窓を毎回作らず使い回すことが前提になる。毎回作る形では、今の CPU の窓より大幅に遅く、WindowServer も重くなる。
- CA にすれば 500ms の停止が消えるのかは、まだ分からない。どちらでも再現していない。

## 3 度目の実測（2026-11-23、本番同一構成と `--pool`）

[probes/calayer/calayer.m](probes/calayer/calayer.m) を「止めた時点で残っていること」および [gpu-decorations.md §5](../design/gpu-decorations.md#5-実装前の-gono-go-検証基準と実測結果2026-11-23) に沿って改修し、仮想ディスプレイ（60 Hz、scale 1、`with_virtual_display.py` 経由）で `show`、`teardown --reps 30`、`settle --reps 20`、`stall`、`stall --pool`（60 秒、reshape あり / なし）を回した。

### 本番同一構成での画面到達と `show` / `teardown` / `ordering-group`

- **メインスレッドで `NSApplication`（`Prohibited`）の run loop を回すだけで、CPU の窓は `cpu_fix: none` のまま初回 `0.019ms` で画面に出た（実測）。** 1〜2 度目で CPU 描画が届かなかった原因は、メインスレッドで AppKit の run loop が回っていなかったことだった。`show` の各方式の `visible_after_order_ms` 中央値は、`cpu` `0.015ms`、`ca-color` `0.014ms`、`ca-surface` `0.017ms`、`ca-capture` `0.017ms`、`ca-capture-cgimage` `0.017ms`。
- **プール済み背景板 `P`（`ca-plate-pooled` / `cpu-plate-pooled`）は、どちらも 5/5 回で `visible_frames = 1`（実測）。** `ca-plate-pooled` は `draw_ms` `0.035〜0.059ms`（CPU 版 `0.150〜0.187ms`）、`visible_after_order_ms` 中央値 `0.026ms`。
- **`teardown --reps 30` でリーク 0（実測）。** 30/30 回画面到達ののち `SLSRemoveSurface` → `layer=nil+commit+flush` → `invalidate` → `CATransaction flush` → `SLSReleaseWindow` で解放し、`leaked_wids: []`、`leaked_wids_cg: []`、`window_count_before/after: 0→0`、`query_control: {live: 1, after_release: 0}`、footprint `6.58→7.47 MB`、`destroy` p50 `0.26ms`。
- **`ordering-group` 6 ケースすべてで `group_effective: true`、`verdict: follows_b`（`dragged_by_a: false`）（実測）。** `SLSRemoveWindowFromWindowOrderingGroup` は macOS 26.2 に存在せず、実在するのは `SLSRemoveFromOrderingGroup` と `SLSTransactionRemoveWindowFromWindowOrderingGroup`。付け替え時に外さなくても前の親ウィンドウへ引きずられなかった。

### `stall` と `--pool`（60 秒連続負荷、ボーダー 8・代役 33ms 周期・`--bridge-conn`）

| 条件（60 秒 × 2 往復） | 種類 | 可視率（border / plate / stand-in） | `query_windows` p50 / p99（**>400ms**） | painter `draw` p50 / p99（**>400ms**） | cover `draw` p50 / p99（**>400ms**） | AX リサイズ p50 / p99 |
|---|---|---|---|---|---|---|
| `--pool --no-reshape` | **cpu** | 97〜98% / 96% / 96% | 2.48〜2.59 / 505〜509 ms（**115 / 115**） | 5.56〜5.88 / 510〜528 ms（**111 / 112**） | 498〜504 / 1004〜1007 ms（**79 / 78**） | 1.20〜1.29 / 27.3〜29.1 ms |
| `--pool --no-reshape` | **ca** | **100% / 100% / 100%** | **0.19〜0.22 / 9.2〜9.3 ms（0 / 1※）** | **0.06 / 0.53〜0.55 ms（0 / 0）** | **0.17 / 0.64〜0.66 ms（0 / 0）** | **0.48〜0.49 / 2.33〜2.67 ms** |
| `--pool --reshape`（毎 16ms で 8 枚 reshape） | **cpu** | 93〜96% / 97% / 97〜100% | 2.08〜2.24 / 502〜506 ms（**110 / 110**） | 5.66〜5.67 / 509〜510 ms（**107 / 107**） | 472〜481 / 556〜991 ms（**77 / 73**） | 1.19〜1.20 / 23.5〜26.9 ms |
| `--pool --reshape`（毎 16ms で 8 枚 reshape） | **ca** | **97〜98% / 99〜100% / 99〜100%** | 0.48〜0.49 / 11.8〜22.3 ms（**36 / 27※※**） | **0.06 / 0.41〜0.49 ms（0 / 0）** | **0.17 / 0.52〜0.54 ms（0 / 0）** | 0.51〜0.52 / 16.2〜19.1 ms |

※ Round 1 の 1 回はフェーズ開始直後の初回 `create` 時のみ。定常 60 秒間は 0 回。
※※ 10 秒区間統計では 0〜40 秒は p99 `9.7〜25.0 ms` で安定し、40〜60 秒（累積 15,000〜22,800 回の `SLSSetWindowShape` + `SLSSetSurfaceBounds` 後）から 500ms 待ちが出現。

- **500ms 停止は CPU 描画で再現し、プールした CA 窓（`--no-reshape`）で完全に消えた（実測）。** 10 秒区間統計でも 0〜60 秒のあいだ `ax_resize`、`query_windows`、`draw`、窓数（終了時 0）、`phys_footprint`（`11.72→11.75 MB`）に経時劣化は一切なかった。
- **`iossck` の `IOSurface` 差し替えも安定（実測）。** 60 秒で `surface_swaps` 1,519/1,519・1,619/1,619 すべてで `CATransaction` の completion block が呼ばれて解放され、cover `draw` は p50 `0.17ms`・>100ms 0 回。
- **毎秒 ~380 回規模の高頻度 `SLSSetWindowShape` + `SLSSetSurfaceBounds` は 40 秒以降で WindowServer 側の `query_windows` を詰まらせる（実測）。** ただし MeguriWM のボーダーはアニメーション中に `reshape` せず `settle` 時のみ行うため、高頻度 `reshape` を避ける設計であれば実用上問題ない。

### `settle --reps 20`（ボーダーの `settle` 同期）

| 方式 | `pre_bad_samples` | `reps_with_bad_frame` | `call_ms` p50 / p99 | `visible_ms` p50 / p99 | 結果 |
|---|---|---|---|---|---|
| `hold_updates` | **0** | **0 / 20** | 12.85 / 20.76 ms | 6.87 / 11.54 ms | **採用（現行と同じ）** |
| `none` | 1 | 0 / 20 | 0.30 / 10.26 ms | 5.75 / 10.38 ms | 参考 |
| `wait_commit` | 14 | 3 / 20（`missing_ring: 3`, `stretch: 3`） | 5.08 / 49.10 ms | 8.23 / 49.38 ms | 不採用 |
| `fence` | — | — | — | — | `SLSTransactionGetFencingContext` 後に `SLSTransactionCommit` が `Assertion failed: (txn->fencingRequested == 0)` で異常終了（使用不可） |

## 2 度目の調査時点の残課題（3 度目の実測で完了）

2026-11-23 の 2 度目の実測後に残していた以下の 4 点は、上の「3 度目の実測」ですべて実施・確認済み。

1. **meguriwm と同じ動かし方にする。** show と stall で、メインスレッドに NSApplication（activation policy は prohibited）の run loop を回させ、描画はワーカースレッドがそれぞれ自分の接続で行う。meguriwm のコード（`observe/workspace.rs`、`run.rs`、`border/painter.rs`、`cover.rs`）を読んで同じにする。各段階の途中で、ボーダーと代役が本当に画面に出ているかを時々画素で確かめ、見えた回数を出す。show の `cpu` の行と `--appkit` の結果の理由も、ここで確かめる。
2. **窓を使い回す方式（`--pool`）を足す。** ボーダー、代役、板を最初に 1 度だけ作り、あとは中身・色・大きさ・transform・重ね順・alpha だけを変える。`SLSTransactionSetWindowShape` は使えないので、大きさを変えるのに新しい窓が要るなら、そう書く。cpu と ca の両方に足し、毎回作る方式（今の既定。meguriwm の今の作り）とも比べる。
3. **重くなっていく様子を見えるようにする。** 統計を 10 秒ごとに区切って出す（作成、解放、描画、1 周期、AX リサイズ、`query_windows`）。各段階の始めと終わりに、プローブの窓の数とプロセスの RSS を記録する。CA の窓や context が漏れていれば、後片付けの順序（`SLSRemoveSurface`、`setLayer:nil`、`invalidate`、`SLSReleaseWindow`、context を作ったスレッドで解放するか）を直す。
4. **ca の代役に、`iossck` で撮った IOSurface をそのまま contents として入れる方式を足し、撮影と commit の費用を測る。**

これで「CA の窓を使い回せば、作成の費用と WindowServer の重さが消えるか」と「同じ条件で CPU の窓と比べて、停止や待ちが減るか」が分かる。CA が使い回しのときだけ使えるなら、その前提で meguriwm への移し方（下の案）を組み直す。

## 1. SkyLight の窓に layer tree を載せる

### CAContext（確認: ObjC ランタイムのメソッド表）

`CAContext`（QuartzCore、private）に次がある（型エンコードから）。

| メソッド | 型 |
|---|---|
| `+contextWithCGSConnection:options:` | `(uint32_t cid, NSDictionary *)` → `CAContext *` |
| `-initWithCGSConnection:options:` | 同上 |
| `+allowsCGSConnections` / `+setAllowsCGSConnections:` | `BOOL` |
| `-contextId` | `uint32_t` |
| `-layer` / `-setLayer:` | `CALayer *` |
| `-invalidate`、`-valid` | |
| `-setLevel:`、`-orderAbove:`、`-orderBelow:` | float / uint32 |
| `-commitId`、`-waitForCommitId:timeout:`、`-addFence:`、`-setFencePort:`、`-createFencePort` | commit の同期の道具 |
| `-setColorSpace:`、`-setContentsFormat:` | |

`CALayerHost`（`-setContextId:`）もあり、別の context を layer として取り込める。

### 窓への結び付け

| 方法 | 状態 |
|---|---|
| `SLSAddSurface(cid, wid, &sid)` → `SLSBindSurface(cid, wid, sid, 4, 0, contextId)` → `SLSSetSurfaceBounds(cid, wid, sid, CGRect)` → `SLSSetSurfaceResolution(cid, wid, sid, double)` → `SLSSetSurfaceOpacity(cid, wid, sid, bool)` → `SLSOrderSurface(cid, wid, sid, 1, 0)` | **参考**（cgs 0.5.3 `src/compositor/surface.rs`）。`SLSBindSurface` の逆アセンブルでは、第 4 引数が 1 のときは第 6 引数を別の窓の番号として扱う。4 は CA の context と読める（推定）。`SLSBindSurface` には `_os_feature_enabled_impl("WindowServer", "CAWindowContent")` で分かれる経路があり、26.2 では有効（確認: 同じ関数を呼んで 1）。その経路は中で `CATransaction begin` / `setDisableActions:` を呼ぶ |
| `SLSSetWindowLayerContext(cid, wid, CAContext *)` | シンボルはある。逆アセンブルでは、クライアント側の窓の記録のある欄が 5 のときだけメッセージ（id 0x7638）を送り、ほかは 1000 を返す（確認）。欄の意味は不明で、kind 2 の窓が通るかは不明 |
| `SLSTransactionSetWindowOverlayContext(tx, wid, contextId)` | 署名は resize-clip の abi.h（確認済み）。窓の上に別の context を重ねるもの。プローブでは使っていない |
| `SLSCreateLayerContext`、`SLSGetWindowLayerContext` | シンボルだけ確認 |

プローブは 1 つ目（cgs と同じ）を使う。窓は今のオーバーレイと同じ `SLSNewWindow(cid, 2, …)`（kind 2、tags bit 1 | bit 9、影なし）。cgs は `SLSNewWindowWithOpaqueShapeAndContext`（options `13 | 1<<18`、tags に bit 16 も）で作っているので、kind 2 の窓で surface が効かなければ、そちらを試す。

### commit とスレッド

- CA の変更は `[CATransaction begin]` … `[CATransaction commit]` のあと `[CATransaction flush]` で送る（cgs の `LayerTransaction` と同じ）。暗黙の transaction は run loop の終わりにしか commit されないので、run loop のない painter / 代役のスレッドでは、必ず明示する（推定。プローブはこの形で動かす）。
- CATransaction はスレッドごと。painter と代役のスレッドが別々に commit してよいはず（推定）。
- **SkyLight の transaction と CA の commit は別の流れ。** 26.2 の `SLSTransactionCommit` は `sls_transaction_commit_ca` で、transaction の中身を接続の「fencing context」（`SLSTransactionGetFencingContext`）に `setPayload:` して CA の commit で送り、`SLSConnectionSetLastSLSCATransaction` で接続に覚えさせる（確認）。自分の layer の commit とは別の context なので、「移動（SkyLight transaction）と色の変更（CA commit）が同じフレームに出る」保証はない（推定）。同じフレームに揃える必要があれば、`addFence:` / `setFencePort:` を調べる（未調査）。
- 窓の transform・alpha・global clip・重ね順・sublevel は窓に掛かり、surface は窓の内容なので、Dock ブリッジの操作はそのまま効くはず（推定）。プローブの show の `ca-window-ops` で、自前の接続から掛けて確かめる。

### 停止の経路（確認: 呼び出し元の走査）

`SLSConnectionSynchronizeSLSCATransaction` を呼ぶ関数（SkyLight の `__text` で `bl` の飛び先を走査した）: `hw_capture_window_list_common`（`SLSHWCaptureWindowList`）、`SLSCaptureWindowsContentsToRectWithOptions`、`SLWindowListCreateImage*`、`SLWindowListCopyWindowInfo`、`SLSCopyWindowsWithOptionsAndTags*`、`SLSGetOnScreenWindowList`、`SLSWindowIsOrderedIn`、`SLSWindowIsVisible`、`SLSGetScreenRectForWindow`、**`SLSCopyWindowClipShape`**、`SLSCopySpecifiedWindowShape`、`SLSGetWindowFrameBounds`、`SLSCopyWindowGroup`、**`run_query`（`SLSWindowQueryWindows`）**、`CGSWindowSynchronizeSLSCATransaction`（その呼び出し元は `SLSGetWindowSubLevel`、`SLSGetWindowAlpha`、`SLSCopyWindowProperty`、`GetWindowBounds`、`SLSSetWindowTransformAtPlacement` など）。

border.md で `sample` に出た `CGSWindowUpdateBackingStoreData → SLSCopyWindowClipShape → SLSConnectionSynchronizeSLSCATransaction → SLSTransactionWait` はこの一部である。CPU 描画をやめれば `SLSDeviceLock` と backing store の経路は通らなくなる。一方、コアの `SLSWindowQueryWindows` も同じ同期を通る（コアの接続の最後の transaction を待つ）ので、コアが止まったのは、WindowServer がアプリのリサイズで詰まって transaction の適用が遅れたためかもしれない（推定）。その場合、CA にしてもコアの停止は残る。

なお QuartzCore は CoreGraphics 経由で `CGSDeviceLock` / `CGSDeviceSynchronize` も import している（確認: `dyld_info -imports`）。CA の commit がどこかでこれを通る可能性は残る（推定。プローブの `draw` の統計で見る）。

## 2. 撮影

### シグネチャ（確認: 逆アセンブル）

```c
// 今の方式。内部は下の IOSurface 版 + IOSurfaceLookupFromMachPort + CGImage で包む
CFArrayRef SLSHWCaptureWindowList(CGSConnectionID cid, const uint32_t *wids, int count, uint32_t options);
// = …InRectWithSeed(cid, wids, count, options, 0, rect)
CFArrayRef SLSHWCaptureWindowListInRect(CGSConnectionID cid, const uint32_t *wids, int count, uint32_t options, CGRect rect);
// seed が 0 でないと、クライアント側の SLSConnectionSynchronizeSLSCATransaction を飛ばす
// （値はそのままサーバーに送られる。意味は不明）
CFArrayRef SLSHWCaptureWindowListInRectWithSeed(CGSConnectionID cid, const uint32_t *wids, int count,
                                                uint32_t options, uint32_t seed, CGRect rect);
// token: 誰の権限で撮るか。hw_capture_window_list_common は 32 バイトすべて 0xff を渡す。
// cid は使われない（主接続のポートで送る）。windows は生の窓番号の CFArray
// （CGSFillListFromCFArray が各値を 32 ビットに切り詰めて読む。CFNumber ではない）。
// 窓は 1024 個まで（超えると -307）。成功すると *surface_port に IOSurface の send right、
// *flag はクライアントがログに使うだけ。クライアント側の同期は呼ばない。
CGError SLSHWCaptureWindowListToIOSurfaceProxied(const audit_token_t *token, CGSConnectionID cid,
                                                 CFArrayRef windows, uint32_t options, uint32_t seed,
                                                 mach_port_t *surface_port, bool *flag, CGRect rect);
// 別の経路（_XWindowListCreateImageFromArray → captureWindowList、vm_allocate の共有メモリ）
CGError SLSCaptureWindowsContentsToRectWithOptions(CGSConnectionID cid, const uint32_t *wids, uint32_t count,
                                                   uint32_t options, CGImageRef *out, CGRect rect);
CGError SLSCaptureWindowsContentsToRect(cid, wids, count, out, rect); // options = 0
```

`CGS…` の名前は同じ関数の別名（`CGSCaptureWindowsContentsToRectWithOptions`、`CGSHWCaptureWindowList` は dlsym で見つかる。`CGSHWCaptureWindowListToIOSurfaceProxied` はない）。CGRect は d0–d3 で渡るので、C の引数のどこに書いても同じ。

IOSurface 版の受け取り方は、`hw_capture_window_list_common` と同じく `IOSurfaceLookupFromMachPort(port)` のあと `mach_port_deallocate`。

### オプション（確認: 定数の読み出し）

| 定数 | 値 |
|---|---|
| `kSLSCaptureDisablePrompting` | `1 << 16` |
| `kSLSCaptureIgnoreTCCPermissions` | `1 << 17` |
| `kSLSCaptureIgnoreDeformingTransforms` | **`1 << 19`** |
| `kSLSCaptureNoTCCs` | `1 << 20` |
| `kSLSCaptureExtendedRange` | `1 << 21` |
| `kSLSCapturePrioritizeCaptureRectCenter` | `1 << 22` |

`kSLContentStreamIgnoreDeformingTransformsKey` は CFString で、ストリーム（`SLSHWCaptureStreamCreate…`）の辞書のキー。

サーバー側（`WS::Capture::create_iosurface_for_window_list`）は、bit 19 が立っていても窓が 2 つ以上なら bit 19 を落とす（確認）。bit 19 が実際にどこで transform を外すかは、ディスプレイの CA manager の仮想呼び出しの先で、追っていない。

### 返る IOSurface

サーバーは `IOSurfaceCreateMachPort` で返し、色空間（`WSIOSurfaceSetColorSpace`）とタイムスタンプを付ける（確認）。形式・大きさ・stride・圧縮の有無は未確認で、プローブの capture が `pixel_format`、`bytes_per_row`、`alloc_size`、`colorspace` を出す。CPU で読む費用（`IOSurfaceLock` と 8 画素おきの読み）も `read_cost` で測る。GPU 向けに圧縮された形式なら、`IOSurfaceLock` が展開のコピーをするかもしれない（推定）。

### layer に入れる

`layer.contents = (__bridge id)surface` で、CA は IOSurface を直接使う（参考: cgs の `PreviewLayer::set_sample`。`contentsRect` で切り出し、前の surface は `CATransaction` の completion block まで保持する）。`contents` に CGImage を渡しても、IOSurface を包んだ CGImage を CA が直接使う経路があるらしい（QuartzCore の `create_image_from_iosurface` が CGImage の decode / mask / 色空間を調べてから IOSurface を取り出す。推定）。プローブは両方（`ca-capture` と `ca-capture-cgimage`）を試す。

## 3. 板とボーダーを layer にする

- 板: root layer の `backgroundColor`。1×1 pt の窓をブリッジで拡大する今の作りのままでも、layer の大きさを窓に合わせるだけでよい。
- ボーダー: `borderWidth` + `borderColor` + `cornerRadius`（塗りなし）。角の形が今の描き方（`stroke`）と違えば、`CAShapeLayer` の `path` / `lineWidth` / `strokeColor`。
- 色・半径の変更は layer の属性の変更だけで、backing store への描画はない（CA の render server が描く）。今の `Overlay::redraw` が避けている「塗り直しの途中が合成される」問題も、CA の commit は原子的なので起きない見込み（推定）。
- ぼかし: cgs は `CABackdropLayer` + `CAFilter`（`gaussianBlur`、`variableBlur`）を使う（参考）。窓の `SLSSetWindowBackgroundBlurRadius` もある。

## 未解決の問い

1. ~~`contextWithCGSConnection:` が `SLSNewConnection` の接続でも動くか~~ → 動く（実測）。
2. ~~kind 2 の窓に surface を結び付けて表示されるか~~ → 表示される（実測）。
3. ~~作った直後の CA の窓が画面に出るまでのフレーム数~~ → 1 フレーム以内（実測）。CPU の窓との比較は、CPU の窓が出る条件（cpu_fix）が分かってから。
4. ~~窓の transform / alpha / global clip が layer の内容に効くか~~ → 効く（実測）。
5. ~~bit 19 で平行移動が残るか~~ → 大きさだけ戻り、中身は伸びたまま、ずれて切り出される。縮小では撮れない（2 度目の実測）。撮る前に transform を外す今の作りを残す。
6. リサイズ中に CA の commit が止まらないか、コアの `SLSWindowQueryWindows` も止まらなくなるか。2 度とも 500ms の停止はどちらにもなく、約 50 ms の待ちは両方にあった（実測）。CPU の描画が届いていなかった見込みが高いので、meguriwm と同じ動かし方で取り直す（「止めた時点で残っていること」）。CA の窓は毎回作ると遅く、WindowServer も重くなる（2 度目の実測）。
7. SkyLight の transaction（移動）と CA の commit（色・絵）を同じフレームに出す方法。
8. ~~撮影の IOSurface の形式~~ → BGRA、詰め物なし（実測）。CPU で読む費用は、まだ見ていない。
9. このプロセスで CPU の窓が出なかった理由。メインスレッドの run loop が要るらしい（2 度目の実測と推定）。
10. ~~CA の窓の contents に撮影の絵（IOSurface / CGImage）を入れて出るか~~ → 出る（2 度目の実測）。
11. CA の窓を使い回せば、作成の費用と WindowServer の重さが消えるか。CA の段階のあとに重くなるのは、後片付けの漏れか、CA そのものの費用か。

## 危険

- **CA の commit も WindowServer に行く。** 描画のロックを通らなくても、WindowServer が詰まっていれば、出るのが遅れるだけかもしれない。stall の `draw` が短くても、`query_windows` の `over400` が変わらなければ、停止そのものは消えていない。
- **最初のフレーム。** 新しい CAContext と surface は、窓より遅れて内容が出るかもしれない（render server が context を初めて見るとき）。代役を「出してから元のウィンドウを隠す」順序を守るには、CA 側の commit の完了（`waitForCommitId:timeout:` か fence）を待つ必要が出るかもしれない。
- **メモリ。** 窓の backing store がなくなる代わりに、layer の contents（IOSurface）を表示中ずっと保持する。今は backing store と CGImage の 2 枚なので、CA にすると減る見込み。CAContext は 1 窓に 1 つで、render server 側にも context ができる。
- **後片付けの順序。** cgs は「CAContext を窓より先に外す」（`SLSRemoveSurface` → `setLayer:nil` → `invalidate` → `SLSReleaseWindow`）。逆にしたときの挙動は未確認。
- **private API の増加。** `CAContext`、`SLSAddSurface` / `SLSBindSurface` などは、OS の更新で変わりうる。今のオーバーレイと同じく dlsym で解決し、なければ CPU 描画に戻せる形にしておく。

## プローブが Go のときの移し方（案）

| ファイル | 変更 |
|---|---|
| `crates/meguri-sys/src/overlay.rs` | `Overlay` に CA の版を足す（窓 + surface + `CAContext` + root layer）。`fill` → `backgroundColor`、`draw(Ring)` / `redraw` → `borderWidth` / `borderColor` / `cornerRadius`（または shape layer）、`draw_image` → `contents`（IOSurface か CGImage）、`reshape` → layer の frame と `SLSSetSurfaceBounds`（`SLSTransactionSetSurfaceBounds` で窓の transaction に入れる）。`SLWindowContextCreate` / `SLSFlushWindowContentRegion` / freeze / thaw は使わなくなる。`capture` に IOSurface 版を足す |
| `crates/meguriwm/src/border/painter.rs` ほか `border/` | 輪の描画を layer の属性の変更に。帯ごとに `CGLayer` を描いてコピーする `redraw` は不要になる |
| `crates/meguriwm/src/cover.rs` | 代役の絵を `contents` に（`contentsGravity = topLeft`、`masksToBounds`）。`Pixels` / `Blocks` を IOSurface から読む版。板も layer の `backgroundColor` |
| `crates/meguri-sys/src/overlay.rs` の `lock_overlays` | stall の結果しだいで、描画の分だけ外せる |
| `docs/development/border.md`、`animation.md`、`platform-policy.md` | 作りの変更と、新しい private API |

スレッドごとに `CATransaction` を明示して commit + flush する小さなヘルパーを meguri-sys に置き、painter と代役のスレッドはそれだけを使う。

## 調べたもの

- macOS 26.2 (25C56) の SkyLight / QuartzCore。lldb の `disassemble`（`SLSHWCaptureWindowList*`、`hw_capture_window_list_common`、`hw_capture_window_list_to_iosurface_internal_direct` とその block、`SLSCaptureWindowsContentsToRectWithOptions`、`_XHWCaptureWindowListToIOSurface`、`WSCaptureCreateIOSurfaceMachPortForWindowList`、`WS::Capture::create_iosurface_for_window_list`、`_CGXWindowListCreateImageFromArray`、`SLSSetWindowLayerContext`、`SLSBindSurface`、`sls_transaction_commit_ca`、`SLSConnectionSynchronizeSLSCATransaction`）。呼び出し元は、プロセス内の SkyLight `__TEXT,__text` の `b` / `bl` の飛び先を走査して求めた。定数は dlsym した先を読み、CAContext のメソッドは ObjC ランタイムで列挙した。
- シンボルの有無: https://zosoz.org/apfelkern/privateframeworks/skylight/index.html と `dyld_info -exports`。
- `cgs` crate 0.5.3（crates.io、vcs `61f1eaa`）の `src/compositor/{surface,window,transaction,layer,backdrop,private}.rs`、`src/compositor/preview/layer.rs`。rift（`acsandmann/rift` `f13c251`、`eb14120` から fast-forward）がこれを使う。
- yabai（`0b4818b`、`b2dc8b4` から fast-forward）、glide（`c61f64f`、`ce1593d` から fast-forward）、JankyBorders（`a7297ca`、最新）には、CAContext や IOSurface の撮影を使う箇所はなかった（grep）。
