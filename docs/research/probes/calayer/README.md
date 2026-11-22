# CALayer オーバーレイのプローブ

オーバーレイ（ボーダー、代役、背景の板）を CPU 描画から CALayer に移せるかを確かめる。調べたことと判断の材料は [calayer-overlays.md](../../calayer-overlays.md) にまとめた。macOS 26.2 (25C56)、SIP 無効が前提。

## 安全のための作り

- **自分のプロセスの中だけで動く。** Dock には何も注入しない。作るウィンドウはすべてプローブ自身の SkyLight 接続のもの（オーバーレイと、模様を描いた「被写体」ウィンドウ）。stall の `--bridge-conn` で作る 3 つ目の接続も、プローブのプロセスの中のもの。
- **他のウィンドウには触らない。** 触る他プロセスのウィンドウは、プローブが自分で起動した fixture（`tools/fixture/`、`--scenario commands --paint stripes`）のウィンドウだけ。fixture の PID で探し、AX のサイズ変更・撮影・`SLSWindowQueryWindows` の前に、毎回 owner がその PID かを確かめる。`CGWindowListCopyWindowInfo` は fixture のウィンドウを PID で探すためだけに読む。
- **後片付け。** 終了時（正常終了、例外、SIGINT / SIGTERM、`--timeout`）に、作ったウィンドウを解放し、fixture に `quit` を送ってから SIGTERM / SIGKILL で終わらせる。プロセスが落ちても、WindowServer が接続ごとウィンドウを消す。
- **時間切れ。** 各モードに既定の上限がある（show 120 秒、capture 180 秒、stall は `rounds × 2 × (seconds + 3) + 60` 秒。`--seconds 60` の既定 2 往復なら 312 秒）。過ぎると `{"event":"timeout"}` を出して片付け、終了コード 3 で終わる。
- **使わない API。** `SLSTransactionSetWindowShape`、`SLSTransactionSetWindowLockedBounds`、`SLSTransactionResetWindow` は呼ばない。`SLSTransactionCommit` の戻り値は読まない（`void` として宣言）。
- **新しいシンボルは dlsym。** MeguriWM が既に使う呼び出し（`crates/meguri-sys/src/overlay.rs`）だけをリンクし、Surface・CAContext・撮影の新しい API は実行時に解決する。見つからないときは、その手順が `"symbol missing"` やエラー番号を返す。
- **仮想ディスプレイの上だけ。** `MEGURIWM_TEST_DISPLAY_ID`（または `--display`）がないと起動しない。オーバーレイはそのディスプレイの左上寄り（原点 +60, +120 pt 付近）に出る。

## ビルド

```sh
sh docs/research/probes/calayer/build.sh /tmp/mg-calayer   # -> /tmp/mg-calayer/calayer
tools/fixture/build.sh                                     # stall と capture --fixture 用
```

`xcrun clang -O2 -fobjc-arc -Wall -Wextra -Werror` で 1 ファイル（`calayer.m`）をビルドし、ad hoc 署名する。

## 実行

ランナーのプロセスに画面収録の許可が要る（`CGDisplayCreateImageForRect` で画面を読む）。stall にはアクセシビリティの許可も要る。fixture は `MEGURIWM_TEST_DISPLAY_ID` を引き継ぐ。下の順に、1 つずつ実行する。

```sh
B=/tmp/mg-calayer
FIX=target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture
O=/tmp/mg-calayer-out
mkdir -p $O

# 1. show（1〜2 分）。最初に CPU の窓が画面に出る条件を探し（cpu_fix）、次に各方式が何フレームで出るか
$B/calayer show --out $O/show > $O/show.jsonl 2> $O/show.err
#    比べるために、AppKit を先に起こした場合（meguriwm と同じ）
$B/calayer show --appkit --out $O/show-appkit > $O/show-appkit.jsonl 2> $O/show-appkit.err

# 2. capture（約 2 分）。被写体は CA の窓（既定）。撮る前に画面の模様を確かめる（subject_check）
$B/calayer capture --fixture $FIX --out $O/capture > $O/capture.jsonl 2> $O/capture.err

# 3. stall（約 45 秒）。2 スレッド（ボーダーと代役）で、リサイズ中にオーバーレイを更新する
$B/calayer stall --fixture $FIX > $O/stall.jsonl 2> $O/stall.err
#    変化を付けたもの（それぞれ約 45 秒）
$B/calayer stall --fixture $FIX --serialize > $O/stall-serialize.jsonl 2> $O/stall-serialize.err
$B/calayer stall --fixture $FIX --bridge-conn > $O/stall-bridge.jsonl 2> $O/stall-bridge.err

# 4. 長い stall（約 5 分）。ボーダー 8 個、作り直しを多め、代役は 33 ms ごと
$B/calayer stall --fixture $FIX --seconds 60 --borders 8 --recreate-every 3 --cover-ms 33 --bridge-conn \
  > $O/stall-long.jsonl 2> $O/stall-long.err
```

show の cpu_fix が `none_works` なら、`--appkit` の行（`show-appkit`）の cpu_fix と比べる。CPU の窓が出る fix が決まったら、stall と `capture --subject cpu` にもその `--cpu-fix` を付けて回すと、探す時間（最大 7 秒ほど）を省ける。

| オプション | 意味 |
|---|---|
| `--display ID` | テスト用ディスプレイ（既定は `$MEGURIWM_TEST_DISPLAY_ID`） |
| `--timeout S` | 上限の秒数 |
| `--out DIR` | 撮影と画面の PNG を書く |
| `--ca-conn own\|main` | CA の窓と CAContext を、新しい接続（既定。MeguriWM のオーバーレイと同じ）に作るか、`SLSMainConnectionID()` に作るか |
| `--cpu-fix F` | CPU の窓が overlay.rs の手順に足すこと。`auto`（既定。下の順に試し、出たものを使う）、`none`（overlay.rs と同じ）、`region`（flush の領域を NULL でなく窓全体に）、`caflush`（flush のあと `[CATransaction flush]`）、`runloop`（flush のあと run loop を 1 回回す）、`all`（この 3 つ全部）、`appkit`（NSApplication を起こしてから `none`）、`appkit-all` |
| `--appkit` | 最初に `NSApplication`（activation policy は prohibited）と `NSScreen.mainScreen` を起こす。meguriwm と examples/border.rs と同じ |
| `--reps N` | show の繰り返し（既定 5）、capture の 1 条件あたりの撮影回数（既定 15） |
| `--subject ca\|cpu` | capture の被写体の作り方（既定 `ca`: 模様の IOSurface を layer の contents に）。`cpu` は cpu_fix を探してから CPU で描く |
| `--fixture PATH` | fixture の実行ファイル。stall では必須、capture では fixture 自身のウィンドウも撮る |
| `--seconds S` / `--rounds R` | stall の 1 フェーズの長さ（既定 8）と往復の数（既定 2。cpu→ca、ca→cpu の順） |
| `--borders N` | ボーダーのスレッドのオーバーレイの数（既定 4、最大 16。`--overlays` も同じ） |
| `--painter-ms MS` / `--cover-ms MS` | ボーダーの 1 周期（既定 16）と、代役を作る間隔（既定 50） |
| `--recreate-every N` | ボーダーを N 周期ごとに 1 つ解放して作り直す（既定 5。0 で作り直さない） |
| `--resize-ms MS` / `--query-ms MS` | AX のリサイズと `SLSWindowQueryWindows` の間隔（既定 16 / 4） |
| `--serialize` | ボーダーと代役のスレッドが 1 つの mutex を取ってからオーバーレイを触る（`lock_overlays` と同じ。撮影は mutex の外） |
| `--bridge-conn` | 代役と板の transform を、3 つ目の接続から掛ける（Dock ブリッジの真似。下の「stall」を参照） |
| `--no-picture` | 代役に fixture の絵を入れず、紺で塗るだけにする |

## 返してほしいもの

- 各モードの `*.jsonl`（stdout。1 行 1 つの JSON）と `*.err`（stderr。fixture の行もここ）と終了コード
- `--out` の PNG。capture は `capture-<条件>-<方式>.png` と `capture-<条件>-screen.png`、show は `show-subject.png`、`show-ca-surface-*.png`、`show-ca-capture-*.png`、`show-ca-ring.png`。capture は `capture-subject.png` も。全部が重ければ、`identity` と `stretch_x1_5_y1_25_translate_40_30` の各方式と show の 3 種だけでよい

## 出力の読み方

### show

- `cpu_fix_try`: cpu_fix の 1 回の試し。`pictured_before_order` は重ねる前に `SLSHWCaptureWindowList` で撮った中央の画素（橙なら内容は WindowServer に届いている。黒や -1 なら届いていない）、`visible_after_order_ms` は重ねてから画面に出るまで（-1 は 600 ms 以内に出なかった）
- `cpu_fix`: 選ばれた fix。`none_works` なら、どれでも出なかった（このときの `cpu` の行はすべて -1 になる）
- `subject_check`: 被写体（`ca-capture` の撮影対象）の模様が画面に左上から等倍で出ているか（`ok`）。false なら `ca-capture` の結果は使えない
- `{"event":"start", "allows_cgs_connections": …}`: `+[CAContext allowsCGSConnections]` の値
- 1 回ごとの行: `variant` は `cpu`（今の作り方: overlay.rs と同じく `SLSNewWindow` + `SLWindowContextCreate`、gstate の save / clear / 塗り / restore、`CGContextFlush`、`SLSFlushWindowContentRegion(NULL)`、`SLSWindowThaw`。これに cpu_fix を足す）、`ca-color`（root layer の `backgroundColor`）、`ca-surface`（プローブが作った 200×120 pt の IOSurface を 300×200 pt の layer に `contentsGravity = topLeft`、`cornerRadius 24`、`masksToBounds`）、`ca-capture`（被写体を `SLSHWCaptureWindowListToIOSurfaceProxied` で撮った IOSurface を contents に）、`ca-capture-cgimage`（`SLSHWCaptureWindowList` の CGImage を contents に）
  - `visible_after_order_ms`: 重ねる transaction をコミットしてから、中央の画素が変わったのを読めるまで。`previous_read_ms` はその直前の読み取りで、変わったのはこの 2 つの間。読み取り 1 回に数 ms かかるので、フレーム単位の目安は `visible_frames`（`frame_ms` で割って切り上げ）。-1 は 2 秒以内に出なかった、-2 は画面を読めなかった
  - `timing`: 各呼び出しの ms（`new_window_ms`、`context_ms`、`surface_ms`、`first_flush_ms`、`draw_ms`、`order_ms`）と `surface_errors`（`SLSAddSurface`、`SLSBindSurface`、`SetSurfaceBounds`、`SetSurfaceResolution`、`SetSurfaceOpacity`、`OrderSurface` の戻り値。すべて 0 が期待値）
  - `layout`（`ca-surface`）: `top_left_mark` がマゼンタなら topLeft が見た目の左上に効いた。`bottom_left_mark` がマゼンタなら上下が逆。`corner_1pt` が背景（マゼンタでも黄でもない）なら角丸で切れた。`outside_picture` が紺なら絵の外は layer の背景色
- `summary`: 方式ごとの `visible_after_order_ms` の中央値
- `ca-window-ops`: CA の窓に、ウィンドウとしての操作が効くか。`transform_half`（右半分が背後の色になる）、`alpha_0_4`（色が薄くなる）、`global_clip_left_half`（右半分が消え、左は残る）、`recolour`（表示中に `backgroundColor` を変えて、何 ms で出るか）、`ring`（`borderWidth 6`、`cornerRadius 16`、塗りなし: `edge_mid_top` が橙、`inside` が背後の色、`corner_1pt` が背後の色）。各 `ms` が -1 なら効かなかった

### capture

被写体は 640×420 pt の自前のウィンドウで（既定は CA の窓。撮る前に `subject_check` で画面の模様を確かめる）、fixture と同じ模様（左上原点で x < 256 が赤、白の縦縞の周期 32 pt、黄色の 4 pt の縁）。条件は `identity`、`translate_120_60`（平行移動だけ）、`stretch_x1_5`、`stretch_x1_5_y1_25_translate_40_30`、`shrink_x0_6`、`shrink_x0_6_translate_40_30`。transform はプローブ自身の接続から掛ける（Dock ブリッジは使わない。ブリッジは別の接続から同じ `SLSTransactionSetWindowTransform` を掛けるので、撮影の結果は同じになるはず、というのが前提）。

方式は `hw`（今の `SLSHWCaptureWindowList`、オプション `(1<<11)|(1<<8)`）、`hw19`（bit 19 を足す）、`seed`（`…InRectWithSeed`、第 5 引数 1）、`ios` / `ios19`（`SLSHWCaptureWindowListToIOSurfaceProxied`、token は `SLSHWCaptureWindowList` と同じ全部 0xff）、`iostoken`（同じ関数に、このプロセスの本物の audit token）、`iossck` / `iossck19`（ScreenCaptureKit の `SLSHWCaptureWindowListToIOSurfaceProxying`。`SLSHWCaptureWindowList` が他のアプリの窓で使う経路）、`ctr` / `ctr19`（`SLSCaptureWindowsContentsToRectWithOptions`、オプション 1|8、矩形 NULL）、`ctrframe` / `ctrframe19`（矩形は見えている枠）。`method: "screen"` の行は、画面に見えている絵の同じ解析。

- `picture.width` / `height`: 画素。`identity` で 1280×840（scale 2）なら等倍
- `picture.geometry`: 中央の行で、最初の黄色の列 `first_yellow_x`、赤から青に変わる列 `red_blue_x`、白の縦縞の周期 `white_period_x`。中央より左の列で、最初の黄色の行と黒の横縞の周期。`expected_unstretched` と比べる。伸びていれば周期が 48 pt × scale、ずれていれば `first_yellow_x` が 0 でない（または黄色が片側にしかない）
- `picture.kind`、`pixel_format`、`bytes_per_row`、`alloc_size`、`colorspace`: IOSurface の中身
- `picture.read_cost`: cover.rs の `Pixels` + `Blocks` と同じ読み方（8 画素おきの FNV）の費用。`open_ms` は CGImage なら `CGDataProviderCopyData`、IOSurface なら `IOSurfaceLock`
- `median_ms` / `max_ms`: 1 回の撮影の時間
- `case: "fixture_window"`: 本物のアプリのウィンドウ（transform なし）での時間と形式。`bounds` は `CGWindowListCopyWindowInfo` の枠で、`ctrframe` はこの枠で撮る

### stall

1 行が 1 フェーズ（`kind` が `cpu` か `ca`）。fixture のウィンドウを AX で 800×500 と 600×380 に交互に変え続け、別スレッドで `SLSWindowQueryWindows` を 4 ms ごとに呼ぶ（コアの真似）。その間、2 つのスレッドが、それぞれ自分の SkyLight 接続でオーバーレイを触る（MeguriWM の painter と代役のスレッドの真似）。

- **painter**: ボーダー N 個。`--painter-ms` ごとに、各ボーダーへ移動・transform（周期によって 1.02 倍の拡大）・重ね順の非同期 transaction をコミットし、**その直後に最初の描画**をする（cpu: overlay.rs と同じ手順で輪を描いて flush、ca: `borderColor` / `borderWidth` / `cornerRadius` を変えて `CATransaction commit + flush`）。`--recreate-every` 周期ごとに 1 つを解放し、新しい `SLSNewWindow` で作り直して描く。
- **cover**: `--cover-ms` ごとに、fixture の窓を `SLSHWCaptureWindowList` で撮り（mutex の外）、その絵の代役（400×250 pt。cpu: `CGContextDrawImage`、ca: CGImage を contents に）と、1×1 pt の板（cpu: 塗り、ca: `backgroundColor`）を新しく作って描く。重ね順と level を持ち主の接続でコミットし、transform（代役は 1.1 倍、板は 300×80 pt に拡大）を同じ接続か、`--bridge-conn` なら 3 つ目の接続からコミットする。直近 3 組を残し、古いものを解放する。

`--bridge-conn` は Dock ブリッジと同じではない。Dock ブリッジは別のプロセス（Dock、universal owner の権限）の接続から掛けるので、その commit はオーバーレイの接続の「最後の transaction」にならず、オーバーレイの接続からの読み出しはそれを待たない。プローブの 3 つ目の接続は同じプロセスの別の接続なので、「別の接続から掛ける」ところだけが同じ。始めに `bridge_check`（3 つ目の接続から 2 倍の transform を掛け、持ち主の接続から `SLSGetWindowTransform` で読み戻す）を出す。`effective` が false なら、別の接続からの transform はプロセス内では効いていない。

- `painter` / `cover`: スレッドごとの `commit`（transaction のコミット）、`draw`（painter の、コミット直後の最初の描画）、`create`（窓を作って最初に描くまで）、`capture`（cover の撮影）、`release`（cover の解放）、`cycle`（1 周期）。それぞれ `p50`、`p99`、`max`、`over100`、`over400`（ms）と `worst_ms_at`（長かった上位 3 つの `[ms, 時刻]`）。`cycles` は周期の数、`error` は途中で止まった理由
- `query_windows`: 並行する `SLSWindowQueryWindows` の同じ統計。`over400` が「500ms 止まった」の回数
- `ax_resize`: fixture への AX のサイズ設定の同じ統計
- `begin_ms` と `worst_ms_at` の時刻は同じ時計なので、どのスレッドが同じ時刻に止まったかを並べられる

cpu で `over400` が出て、ca で出なければ、CA にすると止まらない。両方で出るなら、止まるのは描き方ではなく WindowServer 側（調査ドキュメントの「仮説」）。cpu の結果は、show の cpu_fix で CPU の窓が画面に出ていることが前提（`none_works` なら、cpu のフェーズは今の MeguriWM と同じ仕事をしていない）。

## 2026-11-23 の実測（7ca1a9c の版）

仮想ディスプレイ（60 Hz、scale 1）で、show、`show --ca-conn main`、`capture --fixture`、`stall --fixture` を回した。結果のまとめと解釈は [calayer-overlays.md](../../calayer-overlays.md) の「実測」にある。この版で直したこと:

- CPU の窓が一度も画面に出ず（`visible_after_order_ms -1`）、CPU で描いた被写体の撮影は真っ白（中身が WindowServer に届いていない）だったので、capture の幾何がすべて -1 だった。→ CPU の手順を overlay.rs と同じにし、cpu_fix で出る条件を探す。被写体は既定で CA の窓にし、撮る前に `subject_check` で確かめる
- fixture の窓で `ios` がエラー 1002 だった。→ 他のアプリの窓で `SLSHWCaptureWindowList` が実際に使う経路（`iossck`）と、本物の token（`iostoken`）を足した
- stall で停止が出なかった。ただし cpu のフェーズは、上のとおり CPU の描画が届いていなかった。→ 停止が出たときの条件（非同期のコミット直後の描画、リサイズ中の新しい窓の作成と flush、2 スレッド、`lock_overlays` 相当、別の接続からの transform）に合わせて作り直し、長く回すオプションを足した

## 2026-11-23 の 2 度目の実測（6ac1623 の版）

上の「実行」のコマンドをそのまま回した。どれも終了コード 0。結果は [calayer-overlays.md](../../calayer-overlays.md) の「2 度目の実測」にある。この版の弱いところ（まだ直していない）:

- **メインスレッドで run loop を回していない。** show の `cpu_fix_try` では `runloop` だけが CPU の窓を出したが、本番の `cpu` の行は出なかった。stall の描画はワーカースレッドなので、`runloop` の fix は効かず、cpu の段階の描画は画面に届いていなかった見込みが高い。`--appkit` では CA の窓まで出なくなった。
- **CA の窓を毎回作って捨てている。** 作るのと捨てるのが CPU の窓の 10〜100 倍遅く、CA の段階のあと WindowServer 全体が重くなっていった。使い回す方式との比較がない。
- **統計が段階ごとの 1 つだけ。** 重くなっていく推移が見えない。

直し方は calayer-overlays.md の「止めた時点で残っていること」に書いた。調査はそこで止めている。

## 復旧

1. プローブが固まったら Ctrl-C（SIGINT）。fixture も終わる。
2. それでも fixture が残ったら、その PID（stdout の `{"event":"fixture","pid":…}`）だけに `kill -TERM <pid>`。
3. オーバーレイはプローブのプロセスと一緒に消える。
