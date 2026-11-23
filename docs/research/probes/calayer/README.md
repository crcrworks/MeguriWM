# CALayer オーバーレイのプローブ

オーバーレイ（ボーダー、代役、背景の板）を CPU 描画から CALayer に移せるかを確かめる。調べたことと判断の材料は [calayer-overlays.md](../../calayer-overlays.md) にまとめた。macOS 26.2 (25C56)、SIP 無効が前提。

## 安全のための作り

- **自分のプロセスの中だけで動く。** Dock には何も注入しない。作るウィンドウはすべてプローブ自身の SkyLight 接続のもの（オーバーレイと、模様を描いた「被写体」ウィンドウ）。stall の `--bridge-conn` で作る 3 つ目の接続も、プローブのプロセスの中のもの。
- **他のウィンドウには触らない。** 触る他プロセスのウィンドウは、プローブが自分で起動した fixture（`tools/fixture/`、`--scenario commands --paint stripes`）のウィンドウだけ。fixture の PID で探し、AX のサイズ変更・撮影・`SLSWindowQueryWindows` の前に、毎回 owner がその PID かを確かめる。`CGWindowListCopyWindowInfo` は、fixture のウィンドウを PID で探すのと、プローブ自身の PID のウィンドウを数える・重ね順を読むのにだけ使う。teardown の `SLSWindowQueryWindows` は、プローブが作って捨てた窓の番号にだけ使う。ordering group の呼び出し（`SLSAddWindowToWindowOrderingGroup` など）も、プローブ自身の窓どうしにだけ使う。
- **後片付け。** 終了時（正常終了、例外、SIGINT / SIGTERM、`--timeout`）に、作ったウィンドウを解放し、fixture に `quit` を送ってから SIGTERM / SIGKILL で終わらせる。プロセスが落ちても、WindowServer が接続ごとウィンドウを消す。
- **時間切れ。** 各モードに既定の上限がある（show 240 秒、capture 180 秒、stall は `rounds × 2 × (seconds + 4) + 60` 秒。`--seconds 60` の既定 2 往復なら 316 秒。teardown は `reps × 3 + settle-ms / 1000 + 60` 秒、settle は `reps × 方式の数 × 1.5 + 60` 秒、ordering-group は 90 秒）。過ぎると `{"event":"timeout"}` を出して片付け、終了コード 3 で終わる。
- **使わない API。** `SLSTransactionSetWindowShape`、`SLSTransactionSetWindowLockedBounds`、`SLSTransactionResetWindow` は呼ばない。`SLSTransactionCommit` の戻り値は読まない（`void` として宣言）。
- **新しいシンボルは dlsym。** MeguriWM が既に使う呼び出し（`crates/meguri-sys/src/overlay.rs`。`SLSSetWindowShape`、`SLSWindowFreezeWithOptions`、`SLSDisableUpdate` / `SLSReenableUpdate` を含む）だけをリンクし、Surface・CAContext・撮影・ordering group・fencing context の API は、起動時に 1 度だけ実行時に解決する（スレッドを立てる前）。見つからないときは、その手順が `"symbol missing"` やエラー番号、`-20` を返す。CAContext の同期のメソッドは `respondsToSelector:` で確かめてから呼ぶ。
- **仮想ディスプレイの上だけ。** `MEGURIWM_TEST_DISPLAY_ID`（または `--display`）がないと起動しない。オーバーレイはそのディスプレイの中に出る。配置は 1920×1080 pt（`with_virtual_display.py` の既定）に合わせてある。stall のボーダーは x 100〜1200 pt、代役と板はその右（x 1240 pt から。ディスプレイが狭いときは右端から 460 pt）。

## 本番と同じ動かし方

meguriwm と同じく、メインスレッドは `NSApplication`（activation policy は prohibited）の run loop を回すだけで、オーバーレイには触らない（`observe/workspace.rs`）。各モードは「コーディネーター」のスレッドで動き、そのスレッドが自分の `SLSNewConnection` の接続で show・capture・teardown・settle・ordering-group の窓を作り、描き、捨てる。stall のボーダーと代役のスレッドは、それぞれのスレッドの中で自分の接続を作り（`Overlays::new` と同じ）、QoS を user-interactive にして、作った窓をそのスレッドで捨てる（終わりに接続も解放する）。CA の変更は、どのスレッドでも明示した `CATransaction` の begin / commit / flush で送り、メインスレッドの暗黙の transaction には入らない。コーディネーターが終わると、メインキューから `[NSApp stop:]` とダミーのイベントを送って run loop を止め、終了コードを返す。

比べるために `--main runloop`（`--no-appkit`。メインスレッドは NSApplication なしの CFRunLoop を回す）と `--main none`（メインスレッドはコーディネーターを待つだけ。6ac1623 の stall と同じく、どのスレッドも run loop を回さない）がある。どの行にも `main`（または `start` の行の `main`）と、`coordinator_is_main_thread`（常に false のはず）が出る。

## ビルド

```sh
sh docs/research/probes/calayer/build.sh /tmp/mg-calayer   # -> /tmp/mg-calayer/calayer
tools/fixture/build.sh                                     # stall と capture --fixture 用
```

`xcrun clang -O2 -fobjc-arc -Wall -Wextra -Werror` で 1 ファイル（`calayer.m`）をビルドし、ad hoc 署名する。

## 実行

ランナーのプロセスに画面収録の許可が要る（`CGDisplayCreateImageForRect` で画面を読む）。stall にはアクセシビリティの許可も要る。fixture は `MEGURIWM_TEST_DISPLAY_ID` を引き継ぐ。下の順に、1 つずつ実行する。

### Go/No-Go の検証（gpu-decorations.md の 5 節）

```sh
B=/tmp/mg-calayer
FIX=target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture
O=/tmp/mg-calayer-out
mkdir -p $O

# #1 #4 と 6 節 #3: show（2〜3 分）。本番と同じ動かし方（メインは NSApp run、描くのはコーディネーター）で、
#    cpu_fix、各方式が何フレームで出るか、プールした板（ca-plate-pooled / cpu-plate-pooled）、
#    最後に ordering group の付け替え
$B/calayer show --out $O/show > $O/show.jsonl 2> $O/show.err; echo "exit $?" >> $O/show.err
#    比べるために、AppKit なし（CFRunLoop だけ）と、run loop なし（6ac1623 と同じ）
$B/calayer show --main runloop --out $O/show-runloop > $O/show-runloop.jsonl 2> $O/show-runloop.err; echo "exit $?" >> $O/show-runloop.err
$B/calayer show --main none --out $O/show-none > $O/show-none.jsonl 2> $O/show-none.err; echo "exit $?" >> $O/show-none.err

# #1: stall（約 50 秒）。cpu と ca の両方が画面に出ているか（visible_ok / visible_checks）
$B/calayer stall --fixture $FIX > $O/stall.jsonl 2> $O/stall.err; echo "exit $?" >> $O/stall.err

# #2: --pool の 60 秒（それぞれ約 4.5 分）。reshape あり（既定）と、なし
$B/calayer stall --fixture $FIX --pool --seconds 60 --borders 8 --cover-ms 33 --bridge-conn \
  > $O/stall-pool.jsonl 2> $O/stall-pool.err; echo "exit $?" >> $O/stall-pool.err
$B/calayer stall --fixture $FIX --pool --no-reshape --seconds 60 --borders 8 --cover-ms 33 --bridge-conn \
  > $O/stall-pool-noreshape.jsonl 2> $O/stall-pool-noreshape.err; echo "exit $?" >> $O/stall-pool-noreshape.err
#    比べるために、毎回作る今の作り（2 度目の実測の「長い stall」と同じ条件。約 4.5 分）
$B/calayer stall --fixture $FIX --seconds 60 --borders 8 --recreate-every 3 --cover-ms 33 --bridge-conn \
  > $O/stall-long.jsonl 2> $O/stall-long.err; echo "exit $?" >> $O/stall-long.err

# #3: teardown（約 1 分）。作って見せて捨てるのを 30 回、そのあと窓が残っていないか
$B/calayer teardown --reps 30 > $O/teardown.jsonl 2> $O/teardown.err; echo "exit $?" >> $O/teardown.err

# #5: settle（約 1.5 分）。4 つの同期の方式を 20 回ずつ（伸ばす・縮めるを交互に）
$B/calayer settle --reps 20 > $O/settle.jsonl 2> $O/settle.err; echo "exit $?" >> $O/settle.err

# 6 節 #3 だけを回し直すとき（約 15 秒。show の最後と同じ）
$B/calayer ordering-group > $O/ordering-group.jsonl 2> $O/ordering-group.err; echo "exit $?" >> $O/ordering-group.err
```

合格の見方:

| # | 見るところ | Go |
|---|---|---|
| 1 | show の `variant: cpu` と `ca-*` の `visible_after_order_ms`、stall の各フェーズの `visible.border` / `visible.stand_in` / `visible.plate` | cpu と ca の両方で、`ok` が `checks` のほぼ全部（窓を作り直す瞬間の取りこぼしはありうる） |
| 2 | `stall-pool*.jsonl` の `intervals`（10 秒ごと）、`resources` | 6 区間で `ax_resize`・`query_windows`・painter の `draw` / `reshape`・cover の `draw` / `commit` の p50 と p99 が上がっていかない。`resources.end.windows` が `begin` と同じ（そのフェーズの窓がすべて消えた後で数える）、`rss_mb` / `footprint_mb` が増え続けない。`surface_swaps_completed` が `surface_swaps` に追いつく。reshape ありだけが悪くなるなら、5 節の「条件付き判断」の 1 つ目 |
| 3 | teardown の最後の行 | `leaked_wids` と `leaked_wids_cg` が空、`window_count_after` が `window_count_before` と同じ、`query_control.live` が 1 で `after_release` が 0（問い合わせ自体が効いている）、RSS がほぼ同じ |
| 4 | show の `ca-plate-pooled` の行 | `visible_frames` が毎回 1 以下 |
| 5 | settle の `summary` の行 | `pre_bad_samples` が 0（前の状態が正しく出ている）で、`reps_with_bad_frame` が 0 の方式がある |
| 6 節 #3 | `mode: ordering-group` の行 | `group_effective` が true の case で、`verdict` が `follows_b`（`stale_a` なら付け替えの前に外す必要がある） |

### そのほか（前の版と同じ）

```sh
# capture（約 2 分）。被写体は CA の窓（既定）。撮る前に画面の模様を確かめる（subject_check）
$B/calayer capture --fixture $FIX --out $O/capture > $O/capture.jsonl 2> $O/capture.err
# stall の変化を付けたもの（それぞれ約 50 秒）
$B/calayer stall --fixture $FIX --serialize > $O/stall-serialize.jsonl 2> $O/stall-serialize.err
$B/calayer stall --fixture $FIX --bridge-conn > $O/stall-bridge.jsonl 2> $O/stall-bridge.err
#    run loop なしのメインで、2 度目の実測と比べる
$B/calayer stall --fixture $FIX --main none > $O/stall-none.jsonl 2> $O/stall-none.err
```

show の cpu_fix が `none_works` なら、`--main runloop` と `--main none` の行の cpu_fix と比べる。CPU の窓が出る fix が決まったら、stall と `capture --subject cpu` にもその `--cpu-fix` を付けて回すと、探す時間（最大 5 秒ほど）を省ける。

| オプション | 意味 |
|---|---|
| `--display ID` | テスト用ディスプレイ（既定は `$MEGURIWM_TEST_DISPLAY_ID`） |
| `--timeout S` | 上限の秒数 |
| `--out DIR` | 撮影と画面の PNG を書く |
| `--main appkit\|runloop\|none` | メインスレッドがすること。`appkit`（既定。`NSApplication` を activation policy prohibited で `run`。meguriwm と同じ）、`runloop`（NSApplication なしで CFRunLoop を回す）、`none`（コーディネーターを待つだけ）。`--appkit` は `--main appkit`、`--no-appkit` は `--main runloop` |
| `--ca-conn own\|main` | CA の窓と CAContext を、新しい接続（既定。MeguriWM のオーバーレイと同じ）に作るか、`SLSMainConnectionID()` に作るか |
| `--cpu-fix F` | CPU の窓が overlay.rs の手順に足すこと。`auto`（既定。下の順に試し、出たものを使う）、`none`（overlay.rs と同じ）、`region`（flush の領域を NULL でなく窓全体に）、`caflush`（flush のあと `[CATransaction flush]`）、`runloop`（flush のあと、描いたスレッドの run loop を 1 回回す。メインの run loop ではない）、`all`（この 3 つ全部）。前の版の `appkit` / `appkit-all` は `--main` に置き換えた |
| `--reps N` | show の繰り返し（既定 5）、capture の 1 条件あたりの撮影回数（既定 15）、teardown の回数（既定 30）、settle の方式ごとの回数（既定 20） |
| `--subject ca\|cpu` | capture の被写体の作り方（既定 `ca`: 模様の IOSurface を layer の contents に）。`cpu` は cpu_fix を探してから CPU で描く |
| `--fixture PATH` | fixture の実行ファイル。stall では必須、capture では fixture 自身のウィンドウも撮る |
| `--seconds S` / `--rounds R` | stall の 1 フェーズの長さ（既定 8）と往復の数（既定 2。cpu→ca、ca→cpu の順） |
| `--borders N` | ボーダーのスレッドのオーバーレイの数（既定 4、最大 16。`--overlays` も同じ） |
| `--painter-ms MS` / `--cover-ms MS` | ボーダーの 1 周期（既定 16）と、代役を作る間隔（既定 50） |
| `--recreate-every N` | ボーダーを N 周期ごとに 1 つ解放して作り直す（既定 5。0 で作り直さない。`--pool` では使わない） |
| `--resize-ms MS` / `--query-ms MS` | AX のリサイズと `SLSWindowQueryWindows` の間隔（既定 16 / 4） |
| `--serialize` | ボーダーと代役のスレッドが 1 つの mutex を取ってからオーバーレイを触る（`lock_overlays` と同じ。撮影は mutex の外） |
| `--bridge-conn` | 代役と板の transform を、3 つ目の接続から掛ける（Dock ブリッジの真似。下の「stall」を参照） |
| `--no-picture` | 代役に fixture の絵を入れず、紺で塗るだけにする |
| `--pool` | stall の窓を各フェーズの始めに 1 度だけ作り、使い回す（cpu と ca の両方。下の「stall」） |
| `--reshape` / `--no-reshape` | `--pool` のボーダーの大きさを変えるか（既定 `--reshape`）。`--no-reshape` は枠を変えず、path（cpu は描き直し）と色と線だけ変える |
| `--reshape-every N` | `--pool --reshape` で、N 周期ごとに大きさを 260×160 と 276×172 で入れ替える（既定 1） |
| `--capture-method hw\|iossck` | ca の代役の撮り方。既定は `--pool` なら `iossck`（`SLSHWCaptureWindowListToIOSurfaceProxying` の IOSurface をそのまま contents に）、なしなら `hw`（CGImage）。cpu はいつも `hw`（CGImage が要る） |
| `--visible-ms MS` | stall の画面の見張りの間隔（既定 500、最小 50） |
| `--interval-s S` | stall の区間統計の長さ（既定 10） |
| `--settle-ms MS` | teardown で、最後に捨ててから窓を問い合わせるまで待つ時間（既定 1000） |
| `--strategies A,B` | settle で回す方式（既定 `none,hold_updates,wait_commit`。`fence` は macOS 26.2 の `SLSTransactionCommit` でアサーション終了するため明示指定のみ） |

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
- `ca-plate-pooled` / `cpu-plate-pooled`（5 節 #4）: 1×1 pt の板を show の始めに 1 度だけ作り、1 度重ねてから alpha 0 + order out にしておく。各回で、色を変え（偶数回は橙、奇数回は青緑。`colour`）、level・alpha 1・300×200 pt への拡大の transform・order in を 1 つの transaction でコミットし、`visible_after_order_ms` と `visible_frames` を測る。測ったら alpha 0 + order out に戻す。`timing.draw_ms` は色の変更（ca: `backgroundColor` の commit + flush、cpu: overlay.rs の fill）
- `ca-window-ops`: CA の窓に、ウィンドウとしての操作が効くか。`transform_half`（右半分が背後の色になる）、`alpha_0_4`（色が薄くなる）、`global_clip_left_half`（右半分が消え、左は残る）、`recolour`（表示中に `backgroundColor` を変えて、何 ms で出るか）、`ring`（`borderWidth 6`、`cornerRadius 16`、塗りなし: `edge_mid_top` が橙、`inside` が背後の色、`corner_1pt` が背後の色）。各 `ms` が -1 なら効かなかった
- 最後に `mode: ordering-group` の行が出る（下の「ordering-group」）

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

1 行が 1 フェーズ（`kind` が `cpu` か `ca`）。fixture のウィンドウを AX で 800×500 と 600×380 に交互に変え続け、別スレッドで `SLSWindowQueryWindows` を 4 ms ごとに呼ぶ（コアの真似）。その間、2 つのスレッドが、それぞれスレッドの中で作った自分の SkyLight 接続でオーバーレイを触る（MeguriWM の painter と代役のスレッドの真似。QoS は user-interactive）。

- **painter**: ボーダー N 個（x 100 pt から 280 pt おきに 4 列、180 pt おきの行）。`--painter-ms` ごとに、各ボーダーへ移動・transform（周期によって 1.02 倍の拡大）・重ね順の非同期 transaction をコミットし、**その直後に最初の描画**をする（cpu: overlay.rs と同じ手順で輪を描いて flush、ca: `borderColor` / `borderWidth` / `cornerRadius` を変えて `CATransaction commit + flush`）。角の半径は周期によって楕円（rx ≠ ry。border::ring がリサイズ中に描くもの。ca の `cornerRadius` は rx だけ）。`--recreate-every` 周期ごとに 1 つを解放し、新しい `SLSNewWindow` で作り直して描く。
- **cover**: `--cover-ms` ごとに、fixture の窓を撮り（mutex の外。cpu は `hw`、ca は `--capture-method`）、その絵の代役（400×250 pt。cpu: `CGContextDrawImage`、ca: CGImage か IOSurface を contents に。中央に 16 pt の緑の印）と、1×1 pt の板（cpu: 塗り、ca: `backgroundColor`）を新しく作って描く。重ね順と level を持ち主の接続でコミットし、transform（代役は 1.1 倍、板は 300×80 pt に拡大）を同じ接続か、`--bridge-conn` なら 3 つ目の接続からコミットする。直近 3 組を残し、古いものを解放する。代役と板は、ボーダーと重ならないよう、その右（x 1240 pt、代役は y 140、板は y 440）に出す（前の版は fixture の左上だった）。
- **`--pool`**: 窓をフェーズの始めに 1 度だけ作り、フェーズの終わりまで捨てない。
  - ボーダー: N 個。輪は ca なら `CAShapeLayer` の path（`CGPathCreateWithRoundedRect`、楕円の角）、cpu なら overlay.rs と同じ描画。`--reshape`（既定）なら `--reshape-every` 周期ごとに 260×160 と 276×172 を入れ替え、描く前に `SLSSetWindowShape`（cpu は overlay.rs と同じく先に `SLSWindowFreezeWithOptions`）と、ca なら `SLSSetSurfaceBounds` をする（その時間が `reshape`）。`--no-reshape` なら枠はそのままで、path・色・線の幅だけ変える
  - 代役と板: 3 組。各周期で 1 組を alpha 0 + order out にし（`release` の時間）、代役に新しい絵（ca で `iossck` なら IOSurface をそのまま contents に。前の IOSurface は持っておき、差し替えた transaction の `setCompletionBlock:` で解放する）、板に新しい色（青緑 2 色を交互）を入れ（`draw` の時間）、level・alpha 1・order in・transform をコミットする（`commit`）
- **sampler**: `--visible-ms` ごとに、画面からボーダー（最初の 4 個の上辺の中央。橙か青緑なら ok）、最新の代役（中央の緑の印）、最新の板（中央が青緑）の画素を読む。作り直しの最中の取りこぼしはありうる

`--bridge-conn` は Dock ブリッジと同じではない。Dock ブリッジは別のプロセス（Dock、universal owner の権限）の接続から掛けるので、その commit はオーバーレイの接続の「最後の transaction」にならず、オーバーレイの接続からの読み出しはそれを待たない。プローブの 3 つ目の接続は同じプロセスの別の接続なので、「別の接続から掛ける」ところだけが同じ。始めに `bridge_check`（3 つ目の接続から 2 倍の transform を掛け、持ち主の接続から `SLSGetWindowTransform` で読み戻す）を出す。`effective` が false なら、別の接続からの transform はプロセス内では効いていない。

- `painter` / `cover`: スレッドごとの `commit`（transaction のコミット）、`draw`（painter の、コミット直後の最初の描画。`--pool` の cover では、新しい絵と色を入れる時間）、`reshape`（`--pool --reshape` の painter の、窓と surface の大きさの変更）、`create`（窓を作って最初に描くまで。`--pool` では始めの分だけ）、`capture`（cover の撮影）、`release`（cover の解放。`--pool` では隠すコミット）、`cycle`（1 周期）。それぞれ `p50`、`p99`、`max`、`over100`、`over400`（ms）と `worst_ms_at`（長かった上位 3 つの `[ms, 時刻]`）。`cycles` は周期の数、`error` は途中で止まった理由
- `query_windows`: 並行する `SLSWindowQueryWindows` の同じ統計。`over400` が「500ms 止まった」の回数
- `ax_resize`: fixture への AX のサイズ設定の同じ統計
- `begin_ms` と `worst_ms_at` の時刻は同じ時計なので、どのスレッドが同じ時刻に止まったかを並べられる
- `intervals`: フェーズを `--interval-s`（既定 10 秒）で区切った統計の配列。各要素に `from_s` / `to_s`（フェーズの始めからの秒）と、`painter` / `cover` の `create`・`release`・`draw`・`reshape`・`commit`・`capture`・`cycle`、`ax_resize`、`query_windows`（それぞれ `n`、`p50`、`p99`、`max`、`over100`、`over400`）。区間ごとの p50 / p99 が上がっていけば、WindowServer が重くなっている
- `visible_checks` / `visible_ok`: 見張りの画素の読み取りの合計と、そのうち期待した色だったもの。内訳は `visible.border` / `visible.stand_in` / `visible.plate`（`checks` と `ok`）、`visible.samples` は見張りの回数。cpu で ok がほとんどなければ、cpu の描画は画面に届いていない
- `resources`: `begin`（スレッドを立てる前）、`end`（スレッドが窓をすべて捨てた直後）、`after_1s`（その 1 秒後）の、このプロセスの窓の数（`CGWindowListCopyWindowInfo` の自分の PID の窓。画面外も含む）、`rss_mb`（resident）、`footprint_mb`（`phys_footprint`）。`end` の窓の数が `begin` より多ければ、捨てたはずの窓が残っている
- `surface_swaps` / `surface_swaps_completed`: `--pool` の ca の代役で、前の IOSurface を completion block で解放することにした回数と、その block が実際に呼ばれた回数。追いつかなければ、run loop のないスレッドで completion block が呼ばれず、IOSurface が溜まっている
- `capture_method`: そのフェーズの代役の撮り方（`hw`、`iossck`、`--no-picture` なら `none`）

cpu で `over400` が出て、ca で出なければ、CA にすると止まらない。両方で出るなら、止まるのは描き方ではなく WindowServer 側（調査ドキュメントの「仮説」）。cpu の結果は、CPU の窓が画面に出ていること（`visible.border.ok`）が前提（出ていなければ、cpu のフェーズは今の MeguriWM と同じ仕事をしていない）。

### teardown

コーディネーターのスレッドが自分の接続で、`--reps` 回、CA のオーバーレイ（窓 + CAContext + surface + `CAShapeLayer` の輪。show の slot 0）を作り、輪を描き、重ね、上辺の中央が橙になるのを待ち（1 秒まで）、order out し、次の順で捨てる: `SLSRemoveSurface` → `CATransaction` の中で `context.layer = nil` して commit + flush → `-[CAContext invalidate]` → `[CATransaction flush]` → `SLSReleaseWindow`（すべて作ったスレッドで）。このほかのモードの CA の窓も同じ順で捨てる。最後に `--settle-ms` 待ってから、作ったすべての窓の番号を問い合わせる。

- `leaked_wids`: `SLSWindowQueryWindows`（主接続から、1 つずつ）で、まだ見つかった窓。`leaked_wids_cg`: `CGWindowListCopyWindowInfo`（`IncludingWindow`）に、まだ出てくる窓
- `query_control`: 問い合わせ自体が効いているかの確かめ。捨てる前の窓で `live`（1 のはず）、捨てて `--settle-ms` 待った後で `after_release`（0 のはず）。-1 はシンボルがない
- `window_count_before` / `_after`: このプロセスの窓の数（始めと、待った後）。`rss_before_mb` / `_after_mb`、`footprint_before_mb` / `_after_mb`
- `made`（作れた回数）、`visible`（画面に出た回数）、`wids`
- `timing`: 1 回ごとの `create`、`draw`、`visible_after_order`、`destroy`（全体）と、捨てる手順ごとの `remove_surface`、`drop_layer`、`invalidate`、`flush`、`release_window`（それぞれ `n`、`min`、`p50`、`p99`、`max`、ms）

### settle

ボーダー（CA、線の幅 10 pt、角の半径 12 pt、`CAShapeLayer`）を、紺の背景の窓（1 つ下の level）の上に置く。前の状態は、窓が古い大きさ（260×160）で、transform で新しい大きさ（400×240）に拡大されている（ブリッジが拡大しているところ）。そこから 1 回で落ち着かせる: `SLSSetWindowShape` → `SLSSetSurfaceBounds` → path と layer の大きさの更新（commit + flush）→ transform を等倍に戻すコミット。奇数回は逆向き（400×240 を 260×160 に縮めた状態から）。方式は次の 4 つで、`--strategies` で選べる。

- `none`: 上の手順だけ
- `hold_updates`: 全体を `SLSDisableUpdate` / `SLSReenableUpdate` で挟む（overlay.rs の `hold_updates`、今の painter）
- `wait_commit`: path の commit + flush の後、`-[CAContext commitId]` の番号で `-[CAContext waitForCommitId:timeout:]`（0.1 秒）を待ってから transform を戻す。`call.commit_id`、`call.wait_ok`
- `fence`: 始めに `-[CAContext createFencePort]`（この context の次の commit をその port が放されるまで止める、と見ている。推定）、transform を戻す transaction で `SLSTransactionGetFencingContext(tx)`（SkyLight の transaction を運ぶ CA の context）に `-setFencePort:` し、コミットした後で port を `mach_port_deallocate` して両方を同時に放す。`call.fence_port`（port が作れた）、`call.fenced_transaction`（fencing context に付けられた）

別のスレッドが、50 ms 前から 400 ms 後まで、できるだけ速く画面のその範囲を読み、7 つの点を分ける（`R` 輪の橙、`B` 背景の紺、`X` それ以外）。4 辺の中央は `R` のはず（違えば `missing_ring`）、拡大されたまま大きさを変えたときの輪の位置は `B` のはず（`R` なら `stretch`）、transform を先に戻したときの古い大きさの輪の位置も `B` のはず（`R` なら `old_size`）。もう 1 つの印の点は、拡大で太くなった輪が本来の幅の輪に変わると色が変わり、その時刻が `visible_ms`。

- 1 回ごとの行（`mode: settle`、`strategy`、`rep`、`direction`）: `call`（`reshape_ms`、`ring_ms`、`wait_ms`、`transform_ms`、`release_ms`、`call_ms`）、`samples`（落ち着かせ始めてからの読み取りの数）、`sample_interval_ms`（読み取りの間隔の中央値。これより短い崩れは見逃す）、`pre_samples` / `pre_bad`（前の状態で崩れていた読み取り。0 でなければ、前の状態の作り方がおかしい）、`artifacts`（`missing_ring`、`stretch`、`old_size`、`other_colour`（どれかの点が `X`。境目のにじみもありうるので崩れには数えない））、`bad_samples`、`first_bad_ms`、`visible_ms` / `previous_read_ms` / `visible_frames`（-1 は 400 ms 以内に変わらなかった）
- `summary` の行（方式ごと）: `reps_with_bad_frame`、`bad_samples`、`pre_bad_samples`、`artifacts` の合計、`settled_seen`（印が変わった回数）、`visible_ms` と `call_ms` の統計
- `start` の行の `capabilities`: `commitId`、`waitForCommitId:timeout:`、`createFencePort`、`setFencePort:`、`setFencePort:commitHandler:`、`addFence:`、`invalidateFences` に CAContext が応えるか、`SLSTransactionGetFencingContext` と `SLSTransactionSetSurfaceBounds` があるか、fencing context のクラス名と、それが `setFencePort:` に応えるか

### ordering-group

6 節 #3。2 つの「アプリの窓」A、B（1 つの接続の CA の窓。A は紺、B は青緑）と、使い回すボーダー O（別の接続の CA の窓、橙）を作る。O を A の直上に重ねて A の ordering group に入れ（`SLSAddWindowToWindowOrderingGroup(cid, A, O, 1)`）、B、A の順に前へ出して、O が A に付いてくるか（`group_effective`）を見る。次に O を alpha 0 + order out にし（`Border::Hide` と同じ）、グループから外すか外さないかを変えて、O を B の直上に重ね、B のグループに入れる。そこで A を前に出し、次に B を前に出す。

case は 6 つ: 外さない（`keep`）、`SLSRemoveFromOrderingGroup(cid, O)` で外す（`remove`）、`SLSTransactionRemoveWindowFromWindowOrderingGroup(tx, O)` で外す（`tx_remove`）の 3 つを、グループの呼び出しを A・B の持ち主の接続から（`_from_owner`）とオーバーレイの接続から（`_from_overlay`）の 2 通りで。Dock ブリッジは Dock の接続から呼ぶが、プローブにはその接続がないので、この 2 通りで代える（border.md: オーバーレイの接続から呼ぶと 0 が返るが、クリックでは追い越された）。

- `stack_*`: その時点のこのプロセスの画面上の窓の重なり（前から奥。`A`、`B`、`O` の並び）
- `rc_add_a` / `rc_remove` / `rc_add_b`: 戻り値（`-20` はシンボルがない。`tx_remove` は 0 固定）
- `group_effective`: 最初に A を前に出したとき O が先頭で A の直上（`OAB`）。false なら、その接続からのグループは効いておらず、その case の残りは判定できない（`verdict: group_not_effective`）
- `dragged_by_a`: 付け替えの後に A を前に出したら、O が A の直上に来た。`follows_b`: A を前に出しても O は B の直上に残り（`AOB`）、B を前に出すと O も先頭に来た（`OBA`）
- `verdict`: `follows_b`（付け替えが効いた）、`stale_a`（A のグループに残っている）、`group_not_effective`、`other`
- 最初の行の `symbols`: 26.2 にある ordering group の関数。`SLSRemoveWindowFromWindowOrderingGroup` はない（逆アセンブルで確かめた。外す関数は `SLSRemoveFromOrderingGroup(cid, wid)` と transaction 版）

## 2026-11-23 の実測（7ca1a9c の版）

仮想ディスプレイ（60 Hz、scale 1）で、show、`show --ca-conn main`、`capture --fixture`、`stall --fixture` を回した。結果のまとめと解釈は [calayer-overlays.md](../../calayer-overlays.md) の「実測」にある。この版で直したこと:

- CPU の窓が一度も画面に出ず（`visible_after_order_ms -1`）、CPU で描いた被写体の撮影は真っ白（中身が WindowServer に届いていない）だったので、capture の幾何がすべて -1 だった。→ CPU の手順を overlay.rs と同じにし、cpu_fix で出る条件を探す。被写体は既定で CA の窓にし、撮る前に `subject_check` で確かめる
- fixture の窓で `ios` がエラー 1002 だった。→ 他のアプリの窓で `SLSHWCaptureWindowList` が実際に使う経路（`iossck`）と、本物の token（`iostoken`）を足した
- stall で停止が出なかった。ただし cpu のフェーズは、上のとおり CPU の描画が届いていなかった。→ 停止が出たときの条件（非同期のコミット直後の描画、リサイズ中の新しい窓の作成と flush、2 スレッド、`lock_overlays` 相当、別の接続からの transform）に合わせて作り直し、長く回すオプションを足した

## 2026-11-23 の 2 度目の実測（6ac1623 の版）

その版の README の「実行」のコマンド（今の「そのほか」と、`show`、`show --appkit`、長い stall）をそのまま回した。どれも終了コード 0。結果は [calayer-overlays.md](../../calayer-overlays.md) の「2 度目の実測」にある。この版の弱いところ（まだ直していない）:

- **メインスレッドで run loop を回していない。** show の `cpu_fix_try` では `runloop` だけが CPU の窓を出したが、本番の `cpu` の行は出なかった。stall の描画はワーカースレッドなので、`runloop` の fix は効かず、cpu の段階の描画は画面に届いていなかった見込みが高い。`--appkit` では CA の窓まで出なくなった。
- **CA の窓を毎回作って捨てている。** 作るのと捨てるのが CPU の窓の 10〜100 倍遅く、CA の段階のあと WindowServer 全体が重くなっていった。使い回す方式との比較がない。
- **統計が段階ごとの 1 つだけ。** 重くなっていく推移が見えない。

直し方は calayer-overlays.md の「止めた時点で残っていること」に書いた。調査はそこで止めている。

## Go/No-Go 用の版（まだ回していない）

gpu-decorations.md の 5 節と 6 節 #3 のために直した。ビルド（`-Wall -Wextra -Werror`）だけ確かめ、仮想ディスプレイではまだ回していない。

- メインスレッドは NSApplication（prohibited）の run loop を回し、各モードはコーディネーターのスレッドで動く（「本番と同じ動かし方」）。stall のスレッドは自分で接続を作る。`--main` で 6ac1623 と同じ形とも比べられる
- stall に `--pool`（`--reshape` / `--no-reshape`、`--capture-method iossck`）、10 秒ごとの `intervals`、`resources`、画面の見張り（`visible_*`）を足した。代役と板をボーダーの右に移した
- `teardown`、`settle`、`ordering-group` のモードと、show の `ca-plate-pooled` / `cpu-plate-pooled` を足した
- CA の窓を捨てる手順の最後に `[CATransaction flush]` を足した（`invalidate` の後）
- `--cpu-fix appkit` / `appkit-all` をなくした（`--main` に置き換え）

## 復旧

1. プローブが固まったら Ctrl-C（SIGINT）。fixture も終わる。
2. それでも fixture が残ったら、その PID（stdout の `{"event":"fixture","pid":…}`）だけに `kill -TERM <pid>`。
3. オーバーレイはプローブのプロセスと一緒に消える。
