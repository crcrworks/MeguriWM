# MeguriWM 実機 PoC 結果

## PoC 1 — Dock 注入と他プロセスのウィンドウへの SLS 操作

**判定: 条件付き合格。p95 性能基準は合格。機能の完全合格は sticky の Space 横断表示が未確認のため保留。**

他プロセスの transform、alpha / system alpha、移動、重ね順、level / sublevel、影なしタグは反映した。sticky の bit 11 も設定・解除できたが、既存 Space が1つのため横断表示は観察していない。角丸と影の詳細プロパティは今回の経路・値では描画に効果なし。明度と2×2メッシュのワープは効いた。

20枚の実 bounds 読み取り→transform 計算→Dock IPC→1 Transaction の経路は、通常の非同期で **全処理 p95 6.879ms**、追加の `CommitUsingMethod(4) + CATransaction.flush()` 経路で **p95 6.650ms**。どちらも 144Hz の 6.944444ms を下回る。ただし最大は8ms以上、表示期限超過も残る。**安定した毎フレーム144Hzの達成を示す結果ではない。**

PoC 1の実施時点ではPoC 2〜6は未実施だった（後続の結果は本書の各節）。ネイティブ Space の作成・削除・切替、システム設定変更、yabai / skhd 起動は行っていない。

### 実施日時・環境・参照 HEAD

- 実機作業: 2026-11-14 18:39〜19:06 JST。性能試行の正確な UTC 開始時刻は各 `metadata.json` に収録。
- macOS **26.2 (25C56)**、arm64、Apple M5 10 cores、24 GB。
- DELL S3422DWG、3440×1440、設定144Hz。CADisplayLink 実測約143.975Hz（約6.945625ms）。予算判定は要件の厳しい側である `1000/144` を使用。
- `csrutil status`: disabled。`nvram boot-args` と稼働カーネルの `sysctl kern.bootargs` はともに `-arm64e_preview_abi`。起動時刻18:26:46、検証開始はその後。設定履歴自体は取得していないが、引数の実起動への反映と arm64e ペイロードの稼働を確認。
- 検証バイナリの `AXIsProcessTrusted() = 1`、`CGPreflightScreenCaptureAccess() = 1`。入力監視権限は本 PoC の独立要件ではない。
- 競合 WM は開始時・終了時とも未起動。既存 `/Library/ScriptingAdditions/yabai.osax` をロード・変更していない。
- yabai は**読む前に `git fetch --all --prune`**、ローカル HEAD と origin/master は差分0。参照 HEAD: [`b2dc8b4c892d74738a6e865d73048ed2dc3c9ed1`](https://github.com/asmvik/yabai/commit/b2dc8b4c892d74738a6e865d73048ed2dc3c9ed1)。Hyprland / glide のクローンは今回読んでいない。
- Apple clang 17.0.0、Rust 1.99.1。最終ソースは `xcrun clang` を使用。Nix の clang を拾った初回ビルドは別試行として除外。

環境の記録: [environment.json](probes/poc1/results-20261114/environment.json)。

### 注入方式・対象・復元

Rust の計測クライアントから、arm64e の小さな ObjC dylib をロードした Dock に Unix stream socket で要求を送った。Dock の `SLSMainConnectionID()` で操作する。Dock 内部関数のパターン検索・パッチは使用しない。loader は [yabai の実装](https://github.com/asmvik/yabai/blob/b2dc8b4c892d74738a6e865d73048ed2dc3c9ed1/src/osax/loader.m)をパス引数化・例外ラップし、MIT と元の帰属を [LICENSE.yabai.txt](probes/poc1/LICENSE.yabai.txt) に保持した。

**SLS 操作対象はすべて PoC 自身が別プロセスで作った Cocoa ウィンドウ。既存ユーザーウィンドウを閉じたり kill したりしていない。** Dock とクライアントにとって他プロセスのウィンドウであり、アプリ側から移動・alpha・transform 設定を依頼するコードはない。所有アプリを SIGSTOP した状態でも WindowServer の実 bounds が変わることも補助確認した。

| 採用した試行 | owner PID | ウィンドウID（全20枚） |
|---|---:|---|
| 1-1〜1-10 | 61027 | 497〜516 |
| 通常 commit / UsingMethod 1〜4 | 68533 | 554, 556, 557, 558, 559, 560, 561, 562, 563, 564, 565, 566, 567, 568, 569, 570, 571, 572, 573, 574 |
| UsingMethod 3/4 + flush | 77223 | 584〜603 |

標準ウィンドウは340×272pt（内容240pt＋タイトル領域）。20枚のうち2枚は重ね、クリック透過と前後関係を観察した。性能試験にも同じ配置を使ったため、20枚すべてを非重複で最大表示した負荷試験ではない。全フレームで20枚を読み、20個の transform を追加した。

補助試験・初期試行の PID/ID と元の矩形・alpha 等は [window-inventory.json](probes/poc1/results-20261114/window-inventory.json) および各 `windows.json` に残した。枠なしの対象は PID 58242 / WID 472。影辞書観測の採用補助プロセスは PID 57232 / WID 446〜465。初回の影辞書観測は転送が再帰したため生成完了前にテストプロセスを終了し、PID は記録できていない（WID 432 のログのみ）。これは Dock 操作・採用測定には使っていない。

各項目の後に復元し、最後に20枚すべての実矩形・transform・alpha・level/sublevel・変更した tag bits と重ね順を照合した。[操作後](probes/poc1/results-20261114/operations/restore-verification.json)、[通常測定後](probes/poc1/results-20261114/benchmark/restore-verification.json)、[flush 測定後](probes/poc1/results-20261114/benchmark-flush/restore-verification.json)、[最終確認](probes/poc1/results-20261114/final-restore-verification.json) はすべて成功。IPC を復元要求なしで切断しても [自動復元に成功](probes/poc1/results-20261114/disconnect-restoration.json)した。

**復元の制限:** 影プロパティの元辞書を外部取得する API は実装していない。変更後は空辞書で解除し、そのテスト用ウィンドウを終了している。元の影辞書を完全に戻せたとは主張しない。性能測定前には新規 fixture を作り直した。system alpha / brightness / corner / warp の復元値は新規 fixture の既知の初期状態を前提とする。

### 1-1〜1-10 の可否

| # | 操作 | 結果 | 根拠・制約 |
|---|---|---|---|
| 1-1 | transform による移動・拡縮 | **可** | 1.3倍の逆変換行列で約0.769倍に縮小し、45×30pt移動。読み戻しと描画が一致。実 bounds は不変 |
| 1-2 | alpha / system alpha | **可** | alpha 0.4を読み戻し、半透明化を確認。system alpha 0では背後の WID 497 にクリックが届いた。system alpha と通常 alpha は別で、通常 alpha の getter は1のまま |
| 1-3 | `SLSMoveWindowWithGroup` | **可** | 実 bounds `(160,148,340,272)` → `(220,600,340,272)`。再関連付けなし／ありの両方で WID 498 にクリックが届き、ローカル座標も `(110,172)` で一致。同じディスプレイ・Space 内の結果であり、他 Space / モニターでの不要性までは示さない |
| 1-4 | OrderWindow / OrderWindowGroup | **可** | WID 498 を WID 497 の下へ差し込み、group版では上へ。CGWindowList の順序と描画を確認し復元 |
| 1-5 | level / sublevel | **可** | level `0→3→0`、sublevel `0→7→0` を読み戻し。前後関係の変化も確認 |
| 1-6 | sticky / 影なしタグ | **設定可・一部保留** | bit 11 / bit 3 の設定・解除を getter で確認。bit 3では周縁の影・rimが消える。bit 11の複数Space横断表示は**未確認**。Space 1つの構成を変更しなかった |
| 1-7 | `SetWindowCornerRadius` | **今回の経路では効かない** | 半径85を標準／枠なしの両方へ適用。通常版・System版とも形状は変わらず。既存 AppKit の形状を上書きできたとは言えない。他手法まで不可能という証明ではない |
| 1-8 | `SetWindowBrightness` | **可** | `0`で中立、`-0.5`で暗くなる。正の値は明るくなり、`1`では白飛びした。乗算 opacity のように1へ戻す実装は誤り |
| 1-9 | `SetWindowWarp` | **可** | float×4×2×2の local→screen メッシュで上辺を左右65pt内側へ入れ、台形に描画。`(0,0,NULL)`で解除。wobble の物理演算やメッシュ時の144Hz性能までは測っていない |
| 1-10 | ShadowProperties | **今回の設定では効かない** | AppKit が実際に渡す `...Active/Inactive` の density/radius/vertical offset と白い rim の設定でも、他プロセスの対象の描画は変わらず。任意 RGB 色の実現は未確認。影の単純なON/OFFは1-6で可 |

根拠: [operations.json](probes/poc1/results-20261114/operations/operations.json)、[クリック記録](probes/poc1/results-20261114/operations/clicks.csv)、同ディレクトリの各 PNG、[枠なし等の補助試験](probes/poc1/results-20261114/supplemental/)、[AppKit の実影辞書](probes/poc1/results-20261114/shadow-schema/schema.log)。

影辞書の元の候補キー（Active/Inactiveなし）だけでは結論を出さず、fixture 内の setter を観測して再試験した。角丸も API シンボルの存在だけで成功扱いせず、標準ウィンドウと枠なしの負の結果を分けて保存した。

### 性能測定の定義

各方式10秒、1440標本。毎フレーム Rust 本体が SkyLight の20枚の実 bounds を逐次読み、時刻と実 bounds から transform を計算する。Dock に1要求を送り、Dock が1 Transactionへ20個追加して1回コミットする。AX はフレーム内で呼ばない。CADisplayLink は NSScreen、preferred frame rate range 144/144/144、両ワーカーは user-interactive QoS。60回の経路予熱、各1000回の空 IPC ping は本計測の外。

中央値は通常の median、p95は nearest rank、最大は全標本から集計。単位はms。**IPC RTT は構築・commit を含む**ので、RTTにこれらを再加算しない。「全処理」は bounds 開始〜応答完了。非同期 commit は呼び出し元への復帰時間であり、画面の提示完了時間ではない。明示 flush を足した経路では、その時間も commit に含めた。

#### IPC 往復 / Transaction 構築 / commit

| 方式 | 区間 | 中央値 ms | p95 ms | 最大 ms | N |
|---|---|---:|---:|---:|---:|
| Commit(0) 非同期 | IPC往復（処理込み） | 0.107583 | 0.143625 | 1.017292 | 1440 |
| Commit(0) 非同期 | Transaction構築 | 0.017937 | 0.031000 | 0.044583 | 1440 |
| Commit(0) 非同期 | commit（該当経路はflush込み） | 0.046667 | 0.063208 | 0.081333 | 1440 |
| Commit(1) 同期 | IPC往復（処理込み） | 0.135104 | 0.242958 | 6.542833 | 1440 |
| Commit(1) 同期 | Transaction構築 | 0.003167 | 0.014167 | 0.046125 | 1440 |
| Commit(1) 同期 | commit（該当経路はflush込み） | 0.094625 | 0.166542 | 6.503417 | 1440 |
| UsingMethod(1) | IPC往復（処理込み） | 0.134250 | 0.247334 | 7.577334 | 1440 |
| UsingMethod(1) | Transaction構築 | 0.003083 | 0.016583 | 0.046750 | 1440 |
| UsingMethod(1) | commit（該当経路はflush込み） | 0.094229 | 0.172000 | 7.538458 | 1440 |
| UsingMethod(2) | IPC往復（処理込み） | 0.108916 | 0.144917 | 0.561542 | 1440 |
| UsingMethod(2) | Transaction構築 | 0.018750 | 0.031500 | 0.046833 | 1440 |
| UsingMethod(2) | commit（該当経路はflush込み） | 0.047604 | 0.064292 | 0.093042 | 1440 |
| UsingMethod(3)+flush | IPC往復（処理込み） | 0.149812 | 0.200541 | 1.364375 | 1440 |
| UsingMethod(3)+flush | Transaction構築 | 0.017292 | 0.030708 | 0.048250 | 1440 |
| UsingMethod(3)+flush | commit（該当経路はflush込み） | 0.089250 | 0.117792 | 0.164458 | 1440 |
| UsingMethod(4)+flush | IPC往復（処理込み） | 0.146083 | 0.194416 | 0.310916 | 1440 |
| UsingMethod(4)+flush | Transaction構築 | 0.016625 | 0.029333 | 0.044833 | 1440 |
| UsingMethod(4)+flush | commit（該当経路はflush込み） | 0.085708 | 0.112917 | 0.161542 | 1440 |

#### 実 bounds 読み取りと全処理

表内は「中央値 / p95 / 最大 ms」。各列N=1440。

| 方式 | bounds 20枚 | 全処理 |
|---|---:|---:|
| Commit(0) 非同期 | 5.939375 / 6.761958 / 8.244166 | 6.060542 / 6.879042 / 8.373208 |
| Commit(1) 同期 | 5.937625 / 6.732458 / 8.205000 | 6.090249 / 6.893042 / 8.365792 |
| UsingMethod(1) | 5.960250 / 6.706250 / 8.401750 | 6.103917 / 6.920208 / 8.568750 |
| UsingMethod(2) | 5.909479 / 6.771333 / 13.357208 | 6.034708 / 6.898709 / 13.584333 |
| UsingMethod(3)+flush | 5.812458 / 6.607542 / 9.080583 | 5.975459 / 6.772958 / 9.244625 |
| UsingMethod(4)+flush | 5.742770 / 6.498334 / 8.726125 | 5.903187 / 6.650375 / 8.919416 |

#### フレーム欠落・期限超過・CPU

| 方式 | CADL欠落 | 処理予算超過 / 1440 | 表示期限超過 / 1440 | Rust CPU % | Dock CPU % | WindowServer CPU % | fixture CPU % |
|---|---:|---:|---:|---:|---:|---:|---:|
| Commit(0) 非同期 | 0 | 55 | 95 | 6.73 | 1.66 | 51.24 | 0.39 |
| Commit(1) 同期 | 0 | 55 | 113 | 6.68 | 0.65 | 53.67 | 0.40 |
| UsingMethod(1) | 0 | 66 | 99 | 6.70 | 0.56 | 53.56 | 0.30 |
| UsingMethod(2) | 0 | 49 | 101 | 6.62 | 1.64 | 52.80 | 0.39 |
| UsingMethod(3)+flush | 0 | 47 | 67 | 6.55 | 2.21 | 50.90 | 0.39 |
| UsingMethod(4)+flush | 0 | 29 | 45 | 6.18 | 2.05 | 50.50 | 0.39 |

「CADL欠落」は timestamp 間隔から欠落スロットを数えたもの。N−1=1439間隔の中央値/p95はすべて6.945625ms、最大は約7.000ms。これはコールバック供給の欠落0を示すが、**そのフレームの処理完了が表示期限へ間に合ったことは意味しない**。期限超過は `callback_now + total > targetTimestamp`。別列の処理予算超過は `total > 6.944444ms`。

CPU は10秒窓の平均、100%=1コア。Rust / Dock は proc_pid_rusage、WindowServer は ps の累積 CPU 差分で、後者は元から存在する全アプリの描画負荷を含む。空 CADL の対照は Rust 1.18%、Dock 約0.00%、WindowServer 7.35%、fixture 0.40%。通常試行の CPU stdout は Mach tick の換算前なので、summaryでは実機の125/3を掛けた。補正幅の丸め誤差は約±0.0021 percentage points。flush試行は取得時に換算済み。[250msの計時較正](probes/poc1/results-20261114/cpu-calibration.json)では変換後0.2496135秒、getrusageは0.2496140秒で一致した。XNUでも [rusage の時間を task power info から代入](https://github.com/apple-oss-distributions/xnu/blob/main/osfmk/kern/bsd_kern.c)しており、nsだと仮定せず timebase 変換した。

完全な統計・生データ:

- [有効な6経路の中央値・p95・最大の比較図](probes/poc1/results-20261114/latency-comparison.html)。
- [通常方式の全指標](probes/poc1/results-20261114/benchmark/latencies.md)、[summary.json](probes/poc1/results-20261114/benchmark/summary.json)、各フレームのCSVと1000回のping CSV。
- [明示flush付きの全指標](probes/poc1/results-20261114/benchmark-flush/latencies.md)、[summary.json](probes/poc1/results-20261114/benchmark-flush/summary.json)、各フレームのCSVとping CSV。
- transform計算のp95は各有効経路で0.0017〜0.0019ms。純粋な空IPCのp95は各試行0.007〜0.028ms程度。負荷時の `RTT − service` はp95約0.05〜0.06ms。ただし輸送だけを分離した厳密な値ではない。

#### CommitUsingMethod の落とし穴

`CommitUsingMethod(1/2)` は通常の同期／非同期と同様に反映した。一方、**(3/4)は、この run loop を持たない Dock ソケットワーカーでは戻るだけで transform が反映されなかった**。このとき全処理p95が1.140ms / 3.937ms、WindowServer CPUが10.52% / 16.47%になったが、描画が伴わないため性能合格例から除外した。

同スレッドで `[CATransaction flush]` を足すと反映したが、負荷と bounds 待ちも戻った。単発の見た目と getter で [全方式の反映を照合](probes/poc1/results-20261114/method-validation/validation.json)し、[flush後の反映](probes/poc1/results-20261114/method-validation-flush/validation.json)も画像で確認している。API名の数字だけから同期待ちや提示完了の意味を推測しない。

[Dock / WindowServer の error・faultログ](probes/poc1/results-20261114/system-errors.log)も保存した（18:39〜19:06:32、2214行）。`transaction ... timed out` は2003件あり、未flushの3/4試行の後の19:00台に集中している。内部transaction番号と本プローブの要求を関連付けていないため、全件をPoC由来と断定はしない。このほか、注入前からの `Invalid window`、Dock再起動時の `Clearing override ... due to connection death` が含まれる。角丸・影の無反映を直接説明する固有エラーは見つからなかった。未flush経路の大量送信は再実行の既定値から外し、単発の負の対照と明示指定だけに残した。

### 判明したこと・推奨方式

1. **T2a の SLS 代理は成立した。** 一般的な外部ウィンドウの transform / alpha / 移動 / order / level / tags を、Dock 内部関数パッチなしで操作できる。
2. **性能の律速は IPC や構築ではなく、実描画負荷下の bounds 逐次取得。** 読み取り専用の基準5.6µs/枚を、そのまま144Hzの描画中へ外挿できなかった。20枚分の中央値は約5.7〜6.0ms。WindowServerとの待機が疑われるが、内部ロック/GPUフェンス等の原因は切り分けていない。
3. **通常の `SLSTransactionCommit(tx,0)` を初期実装の基本に推奨。** 同期版で見えた6〜7ms級のcommit最大待ちが非同期版では小さく、追加のCA連携も不要。`UsingMethod(4)+flush` は今回の全処理p95が最小だった追加候補だが、試行順や負荷差を統制した反復比較ではなく、安定した優位性までは言えない。
4. **144Hzのp95判定と、安定した144Hz提示を区別する。** 全処理のp95は有効な各経路で予算内。しかし通常非同期は処理予算超過55/1440、表示期限超過95/1440。最良p95のflush経路にも29/1440と45/1440が残った。PoC4のp99目標や実提示フレームを保証していない。
5. **brightnessは中立0。corner/shadowは存在だけで採用できない。** warpは描画できるが、視覚の変形に対する入力領域の追従やメッシュの性能は別試験が必要。
6. 通常 getter / setter でも、未知の戻りレジスタを CGError と誤解しない。`Commit` と `ReassociateWindowsSpacesByGeometry` は今回の呼び方では意味のあるエラー値として扱えなかった。例外・既知の getter・描画結果を記録して判断した。

### 初期試行の失敗と修正

`attempt1〜4` は採用値へ混ぜていない。

| 症状 | 記録・修正 |
|---|---|
| 未 flush の AppKit ウィンドウの初期 bounds が0 | 初期fixtureで発生。run loopで初期commitを反映してから記録するよう修正 |
| commit / reassociate の戻り値をエラー判定し、1790963400 / 490827 などを誤検出 | 参照の宣言だけを信頼せず、実コードと読み戻しで判断するよう修正。Dockのクラッシュではない |
| 移動前にtransformを復元すると、移動が復元値を変える | 位置→transformの順序へ修正。新規fixtureで再試験 |
| brightnessを1へ戻して白飛び | 中立0へ修正。全操作と性能試験を新規fixtureで取り直し |
| 空CADL対照で3秒のIPCタイムアウト後にBrokenPipe | 対照はsnapshot・終了時restoreを不要にし、ウィンドウを変更しない形に修正 |
| 影辞書観測で元APIへの転送が再帰 | 専用テストプロセスを終了。採用observerはsetterを抑制する観測専用版にした。Dockへ入れていない |
| Dock再起動後、古いfixtureのtransformが初期記録と変わる | 再起動前の初期状態と同じと仮定しない。採用測定は新規fixtureを使った |
| UsingMethod 3/4が高速だが描画されない | 画像とgetterで検出し、無効な経路として分離。明示flush付きで再測定 |

### Dock 復旧・終了確認

例外はconstructor、serverスレッド、各要求で `@try/@catch`、Transaction解放は`@finally`。IPC切断/3秒無通信でも復元する。ソケットは同一uid・0600、許可されたowner PIDとWIDに制限した。

Dock の異常終了は観察していない。開発中の差し替えと最後の除去のため、確認したDock PIDへ計画的にTERMを送り、launchdの再起動と再注入を確認した。PID列は **885→38236→41984→47430→56124→76661→82930**。最後の82930は再注入していない。

復旧手順は [probes/poc1/README.md](probes/poc1/README.md) に実行可能な形で記載した。要点は、新DockのPID確認→必要なら再注入→PoC所有fixtureだけを作り直す→新しいsnapshot。一般のユーザーウィンドウへ拡張する製品では、外部プロセスに復元ジャーナルを保持し、旧値を再適用する設計が必要。

終了時に20枚の復元、fixture全終了、ソケット除去、Dock生存、競合WM未起動を確認した。system defaults、SIP、boot-args、既存Space構成は変更していない。

### hyprland-feasibility.md の判定変更案

調査文書自体の表は今回書き換えず、PoC1だけで言える差分をここに提案する。

| 対象 | 変更案 | 根拠・残す制約 |
|---|---|---|
| §4.2 / §3 読み取り予算 | 「5.6µs×20≒0.1ms」から、**描画中は実測で約6msになる場合がある**へ追記 | 読み取り専用と描画負荷下を分ける。逐次getterを固定の前提にしない |
| §4.4 IPC/commit | 通常非同期commitを基本、UsingMethod 3/4には同スレッドflushが必要な実装例を追記 | APIの復帰時間と表示完了を分ける。フレーム欠落と期限超過を併記 |
| §6.4 rounding / §6.7 rounding | `?` → **△（今回の他プロセスへのCornerRadius APIでは変化なし）** | System版、標準／枠なしでも負の結果。一般の角丸表現全体を✕とはしない |
| §6.4 dim系 / §6.7 dim | brightness経路の `?` → **○** | 中立0、負値で暗くなる。実際のdimを観察 |
| §6.6 wobble | `?` → **○（メッシュ変形の基盤）** | 他プロセスへの2×2 warpが描画された。物理演算・大メッシュの性能は未計測 |
| §6.7 影の形・色 | `?` → **△（今回のShadowPropertiesでは効果なし）** | AppKitの実キーでも反映なし。単純ON/OFFは○、任意RGBは未確認 |
| §2 T2a の実績操作 | 「yabai使用実績」に本PoCの直接確認を追記 | stickyの実表示は単一Spaceで未確認、と明記 |
| §5 方式Bの隠蔽 | system alpha 0のクリック透過を、この条件での確認結果として追記 | ウィンドウ退避、MC/cmd+tab、マルチモニターはPoC3未実施のまま |

§4/§5全体の確定版はまだ提案しない。PoC2〜5とstickyの残条件を検証してから確定する。特に「毎フレーム20回の同期getter」を前提に144Hz安定動作を約束する設計は、今回の結果では支持できない。

### 使用ソース・スクリプト

すべて [probes/poc1/](probes/poc1/) に保存した。ビルド・全試験・後片付けは [run.sh](probes/poc1/run.sh)、方式ごとの実行は [benchmark.py](probes/poc1/benchmark.py)、生値の再集計は [summarize.py](probes/poc1/summarize.py)。最終ソースのビルド、Python構文、shell構文を確認した。最終ソースにはCPU単位の修正と明示flushの追加が含まれ、初期の通常方式の生stdoutに対する補正はmetadataで追跡できる。

---

## PoC 1b — 描画負荷下での bounds 読み取り方式（PoC 1 の追試）

**判定: 合格。** PoC 1 で 144Hz の予算を食い潰していたのは `SLSGetWindowBounds` を 1 枚ずつ逐次呼ぶことだった。1 回の問い合わせでまとめて読むと、毎フレームの処理全体が p95 0.21ms（予算の 3%）に収まる。

- 実施: 2026-11-14 19:53〜20:05 JST、macOS 26.2 (25C56)、Apple M5。PoC 1 の loader / payload / fixture（20 枚、PID 32135 / WID 726〜745）を流用した。対象は fixture のウィンドウのみ。
- まとめ読み: `SLSWindowQueryWindows` + `SLSWindowIteratorGetBounds`。計測前に、20 枚とも `SLSGetWindowBounds` と同じ値を返すことを照合した。
- コミット: 通常の `SLSTransactionCommit(tx,0)`。CADisplayLink 144Hz で各 10 秒、N≈1440。
- ソース: [probes/poc1b/](probes/poc1b/)。生データ: `results-20261114*/`。

| 方式 | 読み取り（中央値 / p95 / 最大 ms） | 全処理（中央値 / p95 / p99 / 最大 ms） | 予算超過 | 期限超過 | WindowServer CPU |
|---|---|---|---:|---:|---:|
| 1 枚ずつ逐次 + commit（PoC 1 と同じ） | 5.838 / 6.668 / 20.547 | 5.952 / 6.791 / 7.897 / 20.684 | 45 | 65 | 51.0% |
| **まとめ読み + commit** | **0.076 / 0.091 / 0.382** | **0.171 / 0.207 / 0.231 / 0.532** | **0** | **0** | 32.8% |
| 読まない（キャッシュ）+ commit | — | 0.095 / 0.135 / 0.158 / 3.183 | 0 | 3 | 31.0% |
| 1 枚ずつ逐次、commit なし | 0.390 / 3.977 / 27.803 | — | 3 | 7 | 18.9% |
| まとめ読み、commit なし | 0.076 / 0.096 / 0.188 | — | 0 | 0 | 9.4% |

- 逐次の getter は、commit がなくても WindowServer の CPU を約 19% 使い、最大 28ms の待ちが出る。**フレームループで同期 getter を回してはいけない。**
- **通知の確認**（`notify.m`、fixture の WID 727 で測定）:
  - **806 = 移動**: AX での移動から 7.0ms、Dock 経由の `SLSMoveWindowWithGroup` から 0.6ms。
  - **807 = リサイズ**: AX でのリサイズから 10.2ms。
  - **808 = 重ね順の変更**: 0.4ms。重なっていた相手のウィンドウには 815 が 4.8ms で届く。
  - transform と alpha の変更では通知が来ない（見た目だけの変更のため）。
  - したがって設計は「806/807 が来たウィンドウだけまとめ読みし、それ以外はキャッシュ」にできる。
- 復元: 20 枚の矩形・transform・alpha・level・重ね順を `verify.py` で照合し、すべて一致した。

## PoC 4 — 144Hz コアループのジッタ

**判定: 合格（QoS が default 以上の場合）。** 毎フレームの処理はまとめ読み + Transaction のコミット。CADisplayLink を専用スレッドの run loop で回し、QoS を変えて比べた。

| 条件 | 全処理 p99 / 最大 ms | 起床遅延 p99 / 最大 ms | 予算超過 | 期限超過 | 欠落 |
|---|---|---|---:|---:|---:|
| メインスレッド | 0.242 / 0.297 | 0.968 / 1.376 | 0 | 0 | 0 |
| 専用スレッド user-interactive | 0.246 / 0.296 | 0.918 / 2.517 | 0 | 0 | 0 |
| 専用スレッド default | 0.243 / 2.887 | 0.912 / 1.508 | 0 | 0 | 0 |
| 専用スレッド utility | 0.270 / 0.352 | 1.699 / 8.172 | 0 | 1 | 0 |
| **CPU 過負荷**（busy プロセス 14 本 / 10 コア）+ user-interactive | 0.135 / 2.480 | 0.081 / 6.993 | 0 | 2 | 0 |
| CPU 過負荷 + default | 0.132 / 2.695 | 0.839 / 2.347 | 0 | 0 | 0 |
| CPU 過負荷 + メインスレッド | 0.116 / 0.144 | 0.544 / 2.393 | 0 | 0 | 0 |
| CPU 過負荷 + utility | 50.158 / 83.355 | 24.374 / 53.581 | 52 | 96 | **744** |

- フレーム間隔の p99 は全条件で 6.946ms、最大は 7.0ms（utility を除く）。
- コアループの QoS は default 以上にする。utility 以下は負荷がかかると破綻する。外部ディスプレイが 1 枚のため、複数 displayLink の比較は未実施。

## PoC 2 — AX 書き込みのアプリ種別レイテンシ

**判定: 計測のみ。「見た目は WindowServer、実サイズは AX で非同期」という分離が必要であることを確認した。**

- 対象: 種類ごとに、PoC が新しく起動したインスタンスを 1 つずつ使った（ユーザーのウィンドウには触れていない）。
  - TextEdit（空の一時ファイル）
  - VS Code Insiders / Chrome / Firefox Developer Edition（それぞれ一時プロファイル）
  - 自作の Swing ウィンドウ
  - Alacritty
- 計測方法: AX での書き込み開始から、SkyLight の 806 / 807 通知が届くまでを測った。試行は各 20 回。計測後に全インスタンスを終了した。
- ソース: [probes/poc2/](probes/poc2/)。生データ: `results-20261114/`。

| 種類 | 初回接触 | リサイズの AX 呼び出し（中央値 / p95） | リサイズ→807 反映（中央値 / p95） | 移動→806 反映（中央値 / p95） | 30 フレーム、1 フレームの AX 時間（中央値 / p95） | 144Hz 予算超過 |
|---|---:|---:|---:|---:|---:|---:|
| Cocoa (TextEdit) | 25.2ms | 4.61 / 5.88 | 14.44 / 17.46 | 6.42 / 9.56 | 3.23 / 9.88 | 6/30 |
| Electron (VS Code) | 16.6ms | 2.11 / 2.54 | **51.08 / 67.48** | 8.02 / 9.92 | 3.39 / 19.74 | 11/30 |
| Chromium (Chrome) | 19.2ms | 3.32 / 3.82 | 8.81 / 12.49 | 5.94 / 10.43 | 7.29 / 15.44 | 19/30 |
| Firefox | 25.6ms | 2.02 / 2.58 | 21.06 / 26.16 | 8.39 / 10.92 | 4.85 / 13.27 | 10/30 |
| Java (Swing) | 16.0ms | 6.82 / 9.57 | 13.63 / 16.19 | 11.42 / 13.63 | 13.00 / 22.08 | 29/30 |
| GPU 端末 (Alacritty) | 26.4ms | 2.33 / 6.40 | 15.98 / 22.53 | 8.12 / 10.71 | 20.69 / 27.64 | 30/30 |

単位は ms（初回接触以外）。表は EUI を OFF にした状態の値。移動の 20 回のうち 1 回目は位置が変わらない試行なので、通知なしになり集計から除外した。

判明したこと:

1. **EUI を ON にすると、6 種類すべてで最終フレームが目標に届かない。** 目標 1300×900 に対し 1011〜1155 × 707〜805 で止まり、500ms 後も変わらなかった。アプリ側がフレーム変更をアニメーションさせ、途中の要求を捨てるためと考えられる。**AX で書き込む間は EUI を必ず OFF にする。** Firefox は起動直後から EUI = 1 だった。
2. AX のリサイズが WindowServer に反映されるまで、中央値 9〜51ms（144Hz で 1〜7 フレーム）かかる。AX だけで 144Hz のアニメーションを回せるアプリ種別はない（予算超過 6〜30 / 30 フレーム）。
3. AX での移動も 6〜11ms かかる。一方、Dock 経由の WindowServer 側の移動は 0.6ms。位置の変更は WindowServer 側で行う。
4. **書き込み順序の問題**: 「サイズ → 位置」の順だと、移動前の位置で画面端に当たってサイズが切り詰められる。Chrome の復元が 1200×1366 から 1200×897 になった。移動先によって順序を切り替えるか、最後にサイズを再設定する必要がある。Firefox の復元失敗は、プローブが EUI を元の ON に戻してからフレームを戻したため（プローブ側の不具合）。どちらも PoC 自身のテスト用インスタンスで、計測後に終了した。

## hyprland-feasibility.md への追加の差分提案

| 対象 | 変更案 |
|---|---|
| §3 読み取り予算 | 「逐次 getter は描画中に約 6ms／20 枚。まとめ読み（`SLSWindowQueryWindows` + `IteratorGetBounds`）なら 0.08ms」と明記する |
| §4.2 | 毎フレームの bounds 読み取りをやめ、806/807 で該当ウィンドウだけをまとめ読みする。位置は WindowServer 側の移動、サイズは AX で非同期（EUI は OFF、書き込み順序に注意） |
| §4.4 | コアループは QoS を default 以上にする（user-interactive を推奨）。utility は禁止 |
| §6.7 ボーダー | `SLSWindowIteratorGetCornerRadii` / `GetResolvedCornerRadii` で各ウィンドウの角丸半径を取得できる見込み（未検証） |

上記PoC 2までのセッションではPoC 3/5は未実施だった。後続セッションの結果を以下に追記した。

---

<a id="poc3"></a>

## PoC 3 — 仮想ワークスペース方式 B の非表示

**判定: 不合格。画面外退避を維持できず、order outもアプリ自身の再表示で解除される。方式 Bは現行の静的隠蔽案では本採用しない。**

移動API・クリック透過・アクティブ化検知は動いたが、隠し続ける機能基準を満たさなかった。
通常のCocoa fixtureが反例になったため、他アプリ全般へ一般化した合格にはできない。
通知に応じた再隠蔽、その間の描画・入力漏れを検証できれば方式 Bを再検討する。この維持ループは今回未実装。

### 環境・対象・証拠

- 2026-11-14 20:43〜21:10 JST、macOS **26.2 (25C56)**、Apple M5、3440×1440 @144Hz、display1枚・通常Space1つ。
- `cargo run -- doctor`: ready。SIP disabled、稼働中のboot-argsは `-arm64e_preview_abi`。AX / 画面収録権限は1。
- 参照前に `git fetch --all --prune`。yabai [`b2dc8b4c892d74738a6e865d73048ed2dc3c9ed1`](https://github.com/asmvik/yabai/commit/b2dc8b4c892d74738a6e865d73048ed2dc3c9ed1)、glide [`ce1593d4eb3ef464fa90e582ae1d47b0cac93788`](https://github.com/glide-wm/glide/commit/ce1593d4eb3ef464fa90e582ae1d47b0cac93788)。Hyprlandは今回読んでいない。
- 自分で起動したregular policyのCocoaアプリ2つだけを操作（A=20枚、B=2枚）。既存ユーザーウィンドウは移動・終了・killしていない。追加のアプリ種別は未検証。

| 採用データ | A: PID / WID | B: PID / WID | 内容 |
|---|---|---|---|
| [repeat](probes/poc3/results-20261114-repeat/) | 6816 / 905〜924 | 6818 / 929,930 | 移動、クリック、自己再表示 |
| [ui-final](probes/poc3/results-20261114-ui-final/) | 18342 / 1017〜1036 | 18343 / 1041,1042 | 実際のMC / Exposé、cmd+tab、Dock |
| [policy](probes/poc3/results-20261114-policy/) | 23931 / 1113〜1132 | 23932 / 1137,1138 | 移動なしのsystem alpha 0 + order out |
| [parking](probes/poc3/results-20261114-parking/) | 36483 / 1199〜1218 | 36485 / 1223,1224 | 上下左右・遠方、移動API2経路 |

全PID/WID、初期矩形・alpha・transform、読み戻し、通知の時刻は各manifest / baseline / journal / eventsに保存。
ソースと再現手順は [probes/poc3/README.md](probes/poc3/README.md)。

### 3-1 — 完全退避は一時的に成功するが維持できない

単体を `y=-100000` へ出した約25ms後の読み戻しは、非Transaction / Transactionとも30/30回で指定座標だった。
しかし20枚で待機すると、約0.1〜0.2秒後に画面上端へ戻る。timelineの待機値は増分で、getter / IPC時間も加わるため、厳密な戻り時刻の分布ではない。
806通知でも戻り方向の移動を観察した。発生主体がAppKitか別のOS機構かは切り分けていない。

方向も追試した。各条件20枚、各方向1回、約0.8秒以上待機。非Transaction / Transactionとも下表の結果となり、**10条件すべてで20/20枚が完全な画面外に留まらなかった**。

| 要求した退避先（x,y） | 最後の読み戻し（x,y） | 可視領域との重なり |
|---|---|---|
| 上・近傍 (160,-300) | (160,30) | 画面内へ戻る |
| 下 (160,1456) | (160,1408) | 32pxが画面内 |
| 左 (-356,148) | (-300,148) | 40pxが画面内 |
| 右 (3456,148) | (3400,148) | 40pxが画面内 |
| 上・遠方 (160,-100000) | (160,30) | 画面内へ戻る |

窓は340×272、displayは3440×1440。system alpha 0、order outを加えた退避でも位置が戻った。
アプリ自身のorder-front・明示的なframe書き戻しでも退避状態は維持できなかった。

### 性能値

単位ms。p95はnearest rank。commitは非同期APIの復帰であり、提示完了ではない。

| 指標 | 中央値 | p95 | 最大 | N |
|---|---:|---:|---:|---:|
| 単体・非Transaction移動 IPC RTT | 0.228 | 0.928 | 1.965 | 30 |
| 同・送信前→最初の806 | 0.356 | 1.955 | 2.107 | 30 |
| 単体・Transaction移動 IPC RTT | 0.152 | 2.288 | 3.007 | 30 |
| 同・送信前→最初の806 | 0.347 | 2.463 | 3.163 | 30 |
| 20枚・移動 + system alpha 0 IPC RTT | 0.795 | 3.003 | 3.142 | 30 |
| 同・Transaction構築 | 0.013 | 0.033 | 0.034 | 30 |
| 同・非同期commit呼び出し | 0.026 | 0.080 | 0.101 | 30 |
| 20枚・order out + system alpha 0 IPC RTT | 0.728 | 2.253 | 2.516 | 20 |

[移動の全指標](probes/poc3/results-20261114-repeat/summary.json)、[移動なしの隠蔽](probes/poc3/results-20261114-policy/summary.json)。性能が十分でも、隠蔽の機能合格にはならない。

![PoC 3とPoC 5の中央値・p95・最大。上下のグラフは単位が異なる](probes/poc3/latencies-3-5.svg)

### 3-2 — クリック透過と再表示後の違い

座標(280,280)。A-1を操作し、背後のA-0を受信先にした。Bはorder outして交絡を除いた。
system alpha 0、移動+system alpha 0、order out、移動+system alpha 0+order outの各1回で、クリックはA-0に届いた。
[クリック結果](probes/poc3/results-20261114-repeat/journal.json) の `click-2/3/8/11` を参照。

移動なしのsystem alpha 0 + order outの後、fixture自身がorder-frontするとordered-in=1に戻り、クリックも手前のA-1（WID 1114）に届いた。frame書き戻し後も同じ。
[policy journal](probes/poc3/results-20261114-policy/journal.json) の `order-alpha-app-order/frame`。
**system alpha 0の効力をアプリの再表示後まで保証できない。** 通常alphaのgetter値からsystem alphaを推定していない。

### 3-3 — cmd+tab / Mission Control / App Exposé

採用画像は [ui-final](probes/poc3/results-20261114-ui-final/) の試行で撮影し、リポジトリには個人の窓・メニューバー・デスクトップをモザイク化した縮小版（12枚）だけを [probes/poc3/screenshots/](probes/poc3/screenshots/) に置いた。PoCの窓・cmd+tabのPoCアイコン・App Exposé本体だけは元の解像度のまま残している（[redact-screenshots.sh](probes/poc3/redact-screenshots.sh)）。全画面の元画像はリポジトリ外へ移した。MCはMission Control.app、App Exposéは対象Dockアイコンの `AXShowExpose` で切り替え、DockのAXExpose enter / exit通知も確認。
各UIへ入る直前に隠蔽を適用し直した。各候補・UIは1回の観察。

| 手段 | cmd+tab | Mission Control | App Exposé |
|---|---|---|---|
| 画面外移動 | アイコンが残る | 戻った窓のサムネイルが見える | 窓が見える |
| system alpha 0 | アイコンが残る | Aのアイコンが残り、内容は透明 | 内容は透明でも窓名と配置が残る |
| order out | アイコンが残る | Aの窓群が消える | `No Available Windows` |
| 移動 + system alpha 0 + order out | アイコンが残る | Aの窓群が消える | `No Available Windows` |

例: [alphaのみのMC](probes/poc3/screenshots/system-alpha-mc.jpg)、[alphaのみのExposé](probes/poc3/screenshots/system-alpha-expose.jpg)、[order outのMC](probes/poc3/screenshots/order-out-mc.jpg)、[order outのExposé](probes/poc3/screenshots/order-out-expose.jpg)、[cmd+tab](probes/poc3/screenshots/combined-cmdtab.jpg)、[画面外移動後のcmd+tab（上端へ戻った窓が見える）](probes/poc3/screenshots/offscreen-cmdtab.jpg)。

### 3-4 — アクティブ化検知は成功

基準は合成操作の送信直前、終点は通知callback入口。**OSの切替時間も含み、純粋な通知配送時間ではない。** Dock表示待ち650msは基準時刻の前。

| 操作 / 検知経路 | 中央値 ms | p95 ms | 最大 ms | N |
|---|---:|---:|---:|---:|
| cmd+tab / NSWorkspace | 55.642 | 63.086 | 63.086 | 18 |
| cmd+tab / Carbon | 55.664 | 63.110 | 63.110 | 18 |
| Dockクリック / NSWorkspace | 27.309 | 29.011 | 29.102 | 20 |
| Dockクリック / Carbon | 27.441 | 29.162 | 29.226 | 20 |

[全指標](probes/poc3/results-20261114-ui-final/summary.json)。cmd+tabは20試行中18回でBへ切り替わり、その18回すべてで両通知を取得。残り2回はBへの前面化自体を観察できず欠測とした。Dockは20/20回。
NSWorkspaceを基本、Carbonを補助にできる。SLS 1202はswitcherの目印で、PID付きアクティブ化通知の代わりにはしない。
MCはSLS 1204の実績よりDockのAXExpose通知を根拠にする。macOS 27は別途検証が必要。

### 3-5 — マルチモニターは設計のみ

全active displayを囲むCG座標の矩形U、窓群の高さH、余白mに対して `y=minY(U)-H-m` なら要求矩形は全displayと非交差になる。
display変更時は先に非表示にして再計算・移動・読み戻しする。ただし今回の座標引き戻しがある限り、計算だけでは退避できない。
order outなら退避領域は不要だが、再表示への対処が必要。複数displayでの実証は未実施。

### 復元・失敗の扱い・方式 Bの結論

各試行のfinallyでRESTORE / STOP、所有fixture終了、Dock再起動によるdylib除去を実行。
EOFと3秒無通信による復元も [ui-final journal](probes/poc3/results-20261114-ui-final/journal.json) の `disconnect-restored` / `watchdog-eof` / `watchdog-restored` に記録した。

矩形・transform・通常alpha・ordered-in・level / sublevelは最終baselineと一致したが、**fixture同士の重ね順は完全一致しなかった**。
直下アンカー、復元済み窓をアンカーにする方式、Transaction内のorderを試したが、[最終restoration](probes/poc3/results-20261114-parking/restoration.json) は `equal=true, order_equal=false`。
すべて新規fixtureなので最後に終了し、残留をなくした。system alphaのgetter照合は未実施。既存ユーザー窓に使える復元実装が完成したという結果ではない。

初回はDockアイコン探索で中断、次は非表示Dockの座標でクリックが成立しなかった。採用版はアイコン名/URLを限定照合し、Dock表示後に座標を再取得。
Ctrl+矢印ではMC遷移を確認できなかったため、その画像は除外した。sudo認証切れの `results-20261114-ui/` も測定に混ぜていない。
Dock異常終了は観察せず、除去のための計画的再起動のみ。最終Dock PIDは38344、fixture / tap / monitorは終了。
最終Space情報は [final-managed-spaces.json](probes/poc3/results-20261114-parking/final-managed-spaces.json)。yabai / skhd / yabai.osaxは使わず、システム設定と既存Space構成も変更していない。
最終追試区間の [Dock error / faultログ](probes/poc3/results-20261114-parking/dock-errors.log) も保存した。IPCのstatusが0でもboundsと描画が要件を満たさないため、APIの復帰だけを成功判定にはしていない。

**§5の確定判断は「現行の静的隠蔽案を採用しない」。** 次の候補はorder outを基本にsystem alphaを一時的な補助に使い、806/808・アプリアクティブ化で隠蔽状態を再適用する設計。
自己通知とのループ、再表示〜再隠蔽の描画・入力漏れ、通常アプリでの再現性、正確な重ね順復元を測るまで本採用に格上げしない。ネイティブSpace方式の合格を意味しない。

---

<a id="poc5"></a>

## PoC 5 — キーバインドの入力経路

**判定: 合格。固定バインドの判定はp95 1ms未満、実際のtap無効化通知から自動復帰し、物理オートリピートを判別できた。Secure Input中は処理を停止する。**

- 採用試行: 2026-11-14 **20:53:53〜20:55頃 JST**、macOS 26.2 (25C56) / Apple M5。
- 専用fixture PID **99147**、tap PID **99149**。Dock注入なし。参照glideのHEADはPoC 3と同じ `ce1593d4eb3ef464fa90e582ae1d47b0cac93788`（fetch後）。
- 能動 `kCGSessionEventTap` / `kCGHeadInsertEventTap` をuser-interactive専用スレッドで実行。
  固定3バインド（Control+Option+Command+J/K/L）のID 1/3を消費、ID 2を透過。固定1非バインドも透過した。
- fixtureが前面の区間だけを計測。CSVには時刻・判定ID・透過・repeat・合成区分・phase・処理時間だけを残し、**キーコード・文字・修飾キーの値は一切保存しない**。
- 生データ: [results-20261114-repeat/](probes/poc5/results-20261114-repeat/)、[summary.json](probes/poc5/results-20261114-repeat/summary.json)。ソース・再現手順: [poc5/README.md](probes/poc5/README.md)。

### 5-1 — バインド判定時間

単位µs。callback入口の時計から、バインド判定とrepeat読み取り完了まで。配列記録、OSの配送、アプリへの到達、Lua/AX/実コマンド実行は含まない。
時計は `mach_absolute_time`、p95はnearest rank。1.2秒の意図的なstallは別phaseで、通常測定に混ぜない。

| 条件 | 中央値 µs | p95 µs | 最大 µs | N |
|---|---:|---:|---:|---:|
| 合成・全判定 | 0.125 | 0.291 | 4.125 | 2000 |
| 合成・消費 | 0.125 | 0.333 | 3.333 | 1000 |
| 合成・透過 | 0.125 | 0.291 | 4.125 | 1000 |
| 物理キー・固定バインド一致 | 0.500 | 1.416 | 2.166 | 50 |

物理バインドは通常phaseで40件、Secure Input解除後に10件。体感上の遅延を定量評価する試験は行っていないが、判定区間は目標を十分に下回った。
この結果を複雑なchordや本番のコマンド実行時間へ外挿しない。

### 5-2 — 自動再有効化

| 条件 | 観察 | 復帰後の確認 |
|---|---|---|
| タイムアウト | 固定の合成バインド1回だけcallbackを1.2秒stall。OSから実際のTimeout通知1回 | 自動再有効化後の合成100件を取得 |
| UserInput通知 | 専用run loop上の `CGEventTapEnable(tap,false)` に対し、OSから実際のByUserInput通知1回 | 自動再有効化後の合成100件を取得 |

採用試行の疑似通知直接呼び出しは0回。`tap-summary.json` の `timeouts=1, userinput_notifications=1, userinput_branch_checks=0` と後続samplesを照合した。
本番ではglide同様に「意図的に無効化している間は再有効化しない」という状態も持つ。本PoCのdisableは復帰試験のためのもの。
APIの再有効化手順は [Apple CGEventTapEnable](https://developer.apple.com/documentation/coregraphics/cgevent/tapenable(tap:enable:)) と参照コードでも確認した。

### 5-3 — オートリピート

`kCGKeyboardEventAutorepeat` を読み取り、合成対照2000件中400件のrepeat指定を識別。
ユーザーの物理的な長押しでは、一致した50件中49件をrepeatとして記録した。
合成フラグの識別だけで物理repeatを実証した扱いにはしていない。

### 5-4 — Secure Inputは観察のみ

別プロセスの専用 `NSSecureTextField` にフォーカスし、fixtureで `EnableSecureEventInput` を有効化。
監視側プロセスで `IsSecureEventInputEnabled()` を観察した。Secure Input中は**合成を行わず、解除・迂回も試みていない**。

| phase | 監視側keyDown | 固定ID一致 | 入力先fixtureのkeyDown / repeat | Secure状態の標本 |
|---|---:|---:|---:|---|
| 通常25秒 | 46 | 40 | 6 / 3（バインドは消費） | 0: 213/213 |
| Secure Input 25秒 | **0** | **0** | **61 / 53** | 1: 213/213 |
| 解除後15秒 | 20 | 10 | 10 / 1 | 0: 129/129 |

Secure期間中のtapは `enabled=1` が213/213標本。tap自体が無効になった状態との取り違えを避けた。
`RegisterEventHotKey` は固定バインド1つの観測だけを行い、登録は成功したがSecure期間の通知は0回。
**この条件でCarbon fallbackの動作は確認できず、Secure Input中も操作を続ける経路には採用しない。**
入力先の受信数は全keyDownの集計であり、入力内容は記録していない。

### 初回との差・終了確認

初回 [results-20261114/](probes/poc5/results-20261114/) は送信元PIDフィルタが厳しすぎ、解除後の入力が集計されなかった。
採用版は専用fixtureが前面という制限を維持し、送信元PIDで除外せず内容を保存しない判定メタデータだけを記録する。
初回の物理入力結果と採用試行を混ぜていない。

fixture / tapともexit 0。Secure Inputの解除後状態は0、tapとCarbon hotkeyは除去済み、当時のDock PID 76268の生存を確認。
後続PoC 3の最終Dock PIDは38344。yabai / skhdは起動せず、システム設定も変更していない。

<a id="poc-remaining"></a>

## 調査文書への反映と残条件（2026-11-14）

- [hyprland-feasibility.md](hyprland-feasibility.md) §5を確定判断へ更新。現行の静的退避案は不採用。再隠蔽と復元を検証するまで方式 Bの本採用は見送る（[PoC 3](#poc3)）。
- §6.3は能動tap・repeat・無効化復帰を確認済みに更新。Secure Input中の停止を明記し、Carbon fallbackを採用しない（[PoC 5](#poc5)）。
- §6.1 / §6.5 / §6.6は、ワークスペースのロジックと非表示backendの未解決事項を分けて記載。§8はPoC 3の不合格理由とPoC 5完了を反映。
- §4のループ設計は既存PoC 1/1b/2/4の確定を維持。
- PoC 6とstickyの複数Space横断表示は、Space構成を変える操作への明示許可がなく**未実施**。
- 残条件: 再隠蔽までの表示・入力漏れ、正確な重ね順復元、実アプリ種別、複数display、macOS更新後の互換性。新しいクレート構成の実装には着手していない。コミットは作成していない。
