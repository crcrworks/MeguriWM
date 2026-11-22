# リサイズのクリップのプローブ

リサイズのアニメーションの方式 1 を実機で試せるかを確かめる。方式 1 では、ウィンドウを先に最終サイズへ AX でリサイズし、見せる範囲だけを WindowServer で 1:1 に切り取る（`SLSTransactionSetWindowGlobalClipShape`）。縮小のときは代役とクロスフェードする。**他プロセスのウィンドウを変える能動的なプローブ**で、対象はこのプローブの fixture だけ。macOS 26.2 (25C56)、SIP 無効、`-arm64e_preview_abi` が前提（[platform-policy.md](../../../design/platform-policy.md)）。

2026-11-22 の実行結果と判定（Go）は [resize-clip-probe.md](../../resize-clip-probe.md) にまとめた。

## 安全のための作り

- **MeguriWM.app の Dock ブリッジとは別物。** ソケットは `/tmp/meguri-clip-probe-<uid>.sock`（0600、同じ uid の peer だけ）。magic は `MGC1` で、PoC 1 とも meguri-dock とも違う。payload の関数と変数はすべて `static` で、`nm -gU` で何も export しないことを `build.sh` が確かめる。同じソケットにもう応答する payload がいれば、2 つ目はサーバーを立てない。
- **触るのは fixture だけ。** `SNAPSHOT` は PID と WID を受け取り、次をすべて満たすときだけ受け付ける。WID の owner がその PID であること。その PID の実行ファイル名が `meguri-clip-fixture` であること。その PID が Dock 自身でないこと。`APPLY` のたびに owner を確かめ直す（WID が使い回されても触らない）。
- **すべて元に戻す。** 戻すのは、EOF、例外、30 秒間リクエストがないとき（`IDLE_TIMEOUT_S`。ランナーは撮影の解析中も `PING` を送り続ける）、`RESTORE`、`STOP`。順序は次のとおり（位置を transform より先に戻すのは PoC 1 と同じ）。
  1. 位置
  2. 1 つの transaction で: locked bounds の解除（使った place すべてと既定の place）、global clip（既定は NULL。`MGC_S_RESTORE_HUGE` なら 65536pt 四方の矩形）、shape（SNAPSHOT 時の矩形。今の位置からのローカル座標で渡す）、corner radius と system corner radius（0）、overlay compositing group（false）、alpha
  3. transform（SNAPSHOT 時の値。ただし、AX が動かした後の原点に合わせる）

  ハンドラはすべて `@try / @catch / @finally` で囲む。Dock が落ちても、Dock の接続から掛けた global clip は WindowServer が外す（持ち主以外の接続からの設定は `WSConnectionTrackOverrideImpl` で追跡され、接続が死ぬと NULL に戻る）。`STOP` は、戻してからソケットを unlink し、スレッドを終える。
- **新しい API はすべて `dlsym(RTLD_DEFAULT, …)` で解決する。** SkyLight はリンクしない。見つからないシンボルを使う op は `symbol missing`（-20）を返し、その op だけを飛ばす。`CAPS` で、どのシンボルが解決できたかを返す。
- **シグネチャは [abi.h](abi.h) の 1 か所にまとめた。** 新しい API のシグネチャは、26.2 の逆アセンブル（クライアントのエンコードと WindowServer のハンドラ）で確かめた。推定のままなのは `SLSCopyWindowClipShape` / `SLSCopyWindowShape` だけで、これを呼ぶ読み戻しは `--copy-shapes` を付けたときだけ行う。`SetWindowOverlayContext` は他アプリのウィンドウに 0 を渡したときの動きが分からないので、`--experimental` と `MGC_F_EXPERIMENTAL` の両方がないと呼ばない。
- **危ない呼び方は payload が断る。** `SetWindowShape` に NULL（`CFRetain(NULL)` で Dock が落ちる）と、`…LockedBoundsAtPlace` / `…ClearWindowLockedBoundsAtPlace` の place 0（WindowServer がほかの transform の層を恒等にリセットする）。`SLSTransactionResetWindow` は Space のリセットで見た目を戻さないので使わない。
- **元に戻せない変更をした後は、fixture を作り直す。** Test 5（角丸）と Test 7（shape、overlay）の後。SetWindowShape は fixture の bounds を shape の矩形へ動かし、2026-11-22 の実行では戻らなかったので、`--shape` を付けたときだけ試す。shape と角丸の元の値は読み戻せないため（PoC 1 の影と同じ扱い）。
- **ランナーは仮想ディスプレイの上だけで動く。** `$MEGURIWM_TEST_DISPLAY_ID` がないと、`--allow-any-display` を付けない限り起動しない。

## ファイル

| ファイル | 役割 |
|---|---|
| `payload.m`, `protocol.h`, `abi.h` | Dock に読み込む代理。固定長のプロトコル（要求 2800 B、応答 216 B）。1 つの `APPLY` に最大 8 個の op を入れ、配列の順に 1 つの transaction に積んで 1 回 commit する |
| `loader.m`, `LICENSE.yabai.txt` | PoC 1 の loader（yabai b2dc8b4 由来）をそのまま使う |
| `fixture.m` | `meguri-clip-fixture`。緑一色の背景ウィンドウ（影なし、対象より 320pt 広い）と、模様のある対象ウィンドウを出す。対象は既定で 640×420pt。自分を前面に出さない |
| `tool.m` | ランナー側の補助。表示の撮影（`CGDisplayCreateImageForRect`、なければ ScreenCaptureKit）、連続撮影（ScreenCaptureKit の届いた全フレーム）、`SLSHWCaptureWindowList`、`SLSFindWindowAndOwner`、クリック、fixture への AX の frame 設定 |
| `probe.py` | プロトコルの ctypes 版と画素の解析（標準ライブラリだけ） |
| `run.py` | Test 1〜7 の実行。撮影と `results.json` / `summary.txt` の出力 |
| `verify.py` | 後片付けの確認と `STOP` |

対象ウィンドウの模様（左上原点、device RGB）は次のとおり。リサイズしても、左端から測った画素は 1 つも変わらない。

- x < 256 は赤、それより右は青
- 白の縦縞（x % 32 ∈ [8,12)）と黒の横縞（y % 32 ∈ [8,12)）
- 4 辺に 4pt の黄色の枠。四隅の内側に 12pt のマゼンタの正方形

画素は 7 色（R B W K Y M と背景の G）に分類する。影の落ちた緑も G に入る。

## ビルド

```sh
sh docs/research/probes/resize-clip/build.sh /tmp/mg-clip
```

`xcrun clang`（Nix の clang は使わない）で、次を `-Wall -Wextra -Werror` でビルドし、ad hoc 署名する。

- payload: arm64e。PoC 1 と同じ `-O2 -fobjc-arc -arch arm64e -dynamiclib`
- fixture、tool
- loader: PoC 1 のファイルとフラグのまま

続けて次を確かめる。

- payload が何も export しないこと
- payload が arm64e であること
- `protocol.h` と `probe.py` の構造体の大きさが一致すること
- Python 3 ファイルの `py_compile`

## 実行

ランナーのプロセス（ターミナル）に、画面収録の許可が要る。`--resize-via ax`（既定）では、アクセシビリティの許可も要る。

```sh
B=/tmp/mg-clip
sh docs/research/probes/resize-clip/build.sh $B
sudo $B/loader $B/payload.dylib            # Dock に注入。ソケットができるのを待つ
tools/fixture/with_virtual_display.py -- \
    python3 docs/research/probes/resize-clip/run.py --runtime $B --out /tmp/mg-clip-results
python3 docs/research/probes/resize-clip/verify.py /tmp/mg-clip-results --stop
```

個別に試すには `--only 1,3` や `--skip 7` を使う。未知の API で問題が起きたときも、テストごとに切り分けられる。主なオプションは次のとおり。

| オプション | 意味 |
|---|---|
| `--resize-via ax\|fixture` | AX（MeguriWM と同じ）か、アプリ自身の `setFrame:display:` か |
| `--commit 0\|1` | `SLSTransactionCommit` の第 2 引数（MeguriWM は 0） |
| `--perf-methods 0,1` / `--frames 180` / `--hz 144` | Test 6 |
| `--delta 200` / `--animation-frames 36` | Test 4 と Test 7 のリサイズ量、4f のフレーム数 |
| `--locked-places 1,2` | Test 7 で `…LockedBoundsAtPlace` に渡す place を足す（既定の place は 0x7ffffeff だけ。0 は payload が断る） |
| `--no-null-region` | Test 3 で NULL での解除を飛ばす（26.2 では安全なので既定で試す） |
| `--shape` | Test 7 で `SetWindowShape` も試す（fixture の bounds が動くので、後で作り直す） |
| `--experimental` | Test 7 で `SetWindowOverlayContext(0)` も試す |
| `--copy-shapes` | `SLSCopyWindowClipShape` / `SLSCopyWindowShape` で読み戻す（ABI が推定のままなので既定では呼ばない） |
| `--no-click` | クリックを送らず、hit test だけにする。クリックすると fixture が前面になり、使っているアプリからフォーカスが移る |
| `--borderless` | 枠なしの対象ウィンドウ |
| `--keep-raw` | 解析後も `.bgra` を残す（既定では消し、PNG だけ残す） |

結果は `--out`（既定は `/tmp/mg-clip-results-<日時>`）に保存する。内容は次のとおり。

- `results.json`: 全数値
- `summary.txt`: 各テストの verdict、復元の確認、Test 6 の分位点
- `testN/*.png`: 撮影
- `*-burst/`: 連続撮影。`flagged-NNN.png` は異常のあったフレーム、`last.png` は最後のフレーム

成果物はリポジトリの外に出す。リポジトリに残すときは、PoC 1 の [redact-screenshots.py](../poc1/redact-screenshots.py) と同じ扱いにする。

## テスト

各手順の後で、次の 2 つを確かめて `restored` に記録する。

- `RESTORE` の後の状態の読み戻し（bounds と transform）
- 撮影が開始時と一致するか（分類の一致率が 0.97 以上）

| # | 内容 | 主な出力 |
|---|---|---|
| 1 | GlobalClip を 1 つの矩形で、グローバル座標とウィンドウ座標の両方で試す。2 つの矩形の region も試す | `bbox`、クリップの外側の緑の割合、内側の一致率、縞の周期（32pt × scale なら 1:1）、`verdict.coordinate_system` |
| 2 | sx = sy = 1 の平行移動と GlobalClip を同じ transaction に積む。順序は両方試す。最初に transform だけで tx の符号を測る | クリップが画面座標に留まるか（bbox が「動いた後のウィンドウ ∩ クリップ」）、ウィンドウと一緒に動くか。連続撮影で、前でも後でもないフレームの数（`mixed_frames`） |
| 3 | クリップを外す。巨大な矩形、ウィンドウの矩形、ディスプレイの矩形、空の region、NULL（最後に行う） | 外した後の bbox が元と一致するか。`--copy-shapes` なら `SLSCopyWindowClipShape` の読み戻し |
| 4 | クリップを保ったまま AX でリサイズする（方式 1 の中心）。4a 右へ拡大、4b 右から縮小、4c 左へ拡大（pos→size と size→pos）、4d 左から縮小、4e 下へ拡大、4f 最終サイズへ一度にリサイズしてから、144Hz でクリップを開いていく | フレームごとの bbox、クリップの外への漏れ、固定した辺の黄色の枠の位置。崩れたフレームの数（`bad_after_action`）と、リサイズ後もクリップが残るか（`clip_kept`） |
| 5 | 影、角丸（CornerRadius、SystemCornerRadius、rect list で近似した角丸の region）、hit test とクリック（クリップの外で背景に届くか）、`SLSHWCaptureWindowList` の絵にクリップが効くか | `shadow_profile`（各辺 24pt の帯の暗さ）、`corner_insets`（クリップの角から対角方向に最初の画素までの距離で、半径 r なら約 0.29r。CornerRadius はウィンドウ本来の枠の角にしか掛からないので、切り口では 0 になる）、`hits`、`capture_*` |
| 6 | `CGSNewRegionWithRect` + `SetWindowGlobalClipShape` + `SetWindowTransform` を 180 フレーム、144Hz で送る。比較として、transform だけとクリップだけ。commit 0 と 1 | rtt / build / region / commit / service の p50・p95・max（ms）と、予算超えの数 |
| 7 | LockedBounds（既定の place と `--locked-places`）を掛けて AX でリサイズする。`--shape` で SetWindowShape（ウィンドウ座標の矩形と、その外のクリック）。overlay compositing group とクリップ | リサイズ中・後の見え方、shape がどの座標で効くか、復元後の比較 |

verdict の閾値（緑 0.97、影 0.05 など）は目安。判断は `results.json` の数値と画像で行う。

## 復旧

1. 接続が切れると、payload が戻して session を捨てる。ランナーを Ctrl-C で止めても同じ。
2. Dock が落ちたら、launchd が再起動する（payload は消える）。ランナーは `disconnected` を記録して止まる。
3. 終わったら `verify.py --stop` を実行する。dylib は Dock の再起動まで残る。Dock の PID を確かめてから、その PID だけに `kill -TERM <pid>` を送る。
4. fixture が残っていたら `pkill -x meguri-clip-fixture` で終わらせる。
