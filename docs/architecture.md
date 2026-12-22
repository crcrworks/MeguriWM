# MeguriWM のアーキテクチャ

MeguriWM は macOS 26 / 27・Apple Silicon 向けのタイル型ウィンドウマネージャである。Hyprland の体系を踏襲した Lua で設定し、性能を最優先に設計している。本書では設計の根拠と各コンポーネントの連携を説明する。設定仕様は [skills/meguriwm](../skills/meguriwm/SKILL.md)、Dock 注入と運用は [dock-injection.md](dock-injection.md)、外部 IPC は [ipc.md](ipc.md)、ステータスバーは [bar.md](bar.md) を参照。

## 1. プラットフォーム方針

### SIP 無効化を前提とする

SIP の無効化（`csrutil status` が `disabled`、または Custom Configuration で Debugging / NVRAM / Boot-arg Restrictions がすべて disabled）とカーネル引数 `-arm64e_preview_abi` を動作要件とする。要件を満たさない環境では起動を拒否し、性能を落とした縮退モードは持たない。`meguriwm doctor` と `meguriwm run` は起動前に次を検証する。

- macOS 26 または 27（対応メジャーは Dock ブリッジの `SUPPORTED_MACOS` で管理）、SIP の要件、カーネル引数、yabai や skhd などの競合 WM が稼働していないこと
- アクセシビリティ権限が付与されていること
- Dock ブリッジに接続でき、ビルド ID が一致し、移動用シンボルを解決できていること（capabilities bit 1）。transform 用シンボル（bit 2）がない場合は警告を出し、アニメーションなしで動作する

画面収録権限は必須ではない。未許可の場合はウィンドウタイトルの取得とリサイズ補完用のキャプチャが無効になるだけで、基本動作には影響しない。

### SkyLight を AX より優先する

WindowServer で読み書きできるものは SkyLight で扱い、AX はアプリ側の処理が必要な操作と、SkyLight で代替できない情報に限定する。SkyLight の経路が失敗しても AX へフォールバックせず、エラーとして記録する。経路を一本化することで、検証とテストの対象を半分に抑える。

| 観点 | AX | SkyLight |
|---|---|---|
| 呼び出し先 | 対象アプリ（同期 IPC のため無応答アプリでブロックする） | WindowServer |
| 位置・サイズの取得 | 1 枚ずつ | 20 枚を 1 往復で一括取得、p95 0.091ms |
| 移動 | 通知完了まで 7.0ms | Dock 経由の transaction で 0.6ms |

SkyLight の利用経路は、自プロセスの接続（T1）と Dock に注入したペイロードの接続（T2a）の 2 系統である。Dock 内部関数のバイト列を書き換える方式（T2b）は、OS のマイナーアップデートで壊れやすいため採用しない。

### 役割分担

| 用途 | 経路 |
|---|---|
| ウィンドウの列挙・発見・状態・種別・タイトル | SkyLight（`SLSCopyWindowsWithOptionsAndTags`、`SLSWindowQueryWindows`、通知 804/806/807/808/815/816/1325/1326） |
| アプリの起動・終了・非表示 | NSWorkspace（公開 API） |
| 移動・transform・重ね順・クリップ | Dock 経由の `SLSTransaction*`（T2a） |
| フォーカス | `_SLPSSetFrontProcessWithOptions` + `SLPSPostEventRecordTo`（T1、`meguri-sys/src/process.rs`） |
| 実サイズの変更、クローズ・最小化 | AX（アプリ側の再レイアウトを伴うため原理的に必須） |
| フォーカスとタイトルの変更通知 | AX（タイトル文字列自体は SkyLight で再取得する） |

### SkyLight 利用上の制約

- 関数シグネチャは非公開で推測に基づくため、OS 更新で変わりうる。必須シンボルは直接リンクし、任意機能とデータシンボルは `dlsym` で解決する。
- 書き込みの成否は戻り値ではなくクエリによる読み戻しで検証する。`SLSTransactionCommit` の戻り値は `CGError` ではなく、`SLSGetWindowBounds` も移動を要求した接続上では実際に移動していなくても要求位置を返すためである。
- `SLSWindowQueryWindows` の第 3 引数はウィンドウ数ではなく flags である（bit 0 がタイトル取得）。
- 通知コードの名称は既存の参考実装ごとに異なるため、採用前に fixture で発火条件とペイロードを検証する。

## 2. クレート構成とデータフロー

| クレート | 役割 |
|---|---|
| `meguri-core` | macOS API に依存しない純粋モデル。`World`、レイアウト、ワークスペース、アニメーション曲線、ボーダー外観、セッション構造を担い、単体テストで決定的に検証する |
| `meguri-sys` | AX・SkyLight・ディスプレイ・入力（イベントタップ）・オーバーレイ・シグナル・タイマーの薄いラッパー |
| `meguri-dock` | Dock への注入と IPC。Dock 内のペイロードは `meguri-dock/native/payload.m` |
| `meguri-ipc` | 外部クライアント向けの IPC プロトコルとフレーミング |
| `meguriwm` | CLI、観測スレッド、コアスレッド、配置（`place/`）、ボーダー、設定、IPC サーバー |
| `meguribar` | ステータスバー |

### スレッド

| スレッド | 役割 |
|---|---|
| main | `NSApplication` の run loop。NSWorkspace・画面構成変更・SkyLight の通知を受け、ウィンドウ ID のみをコアへ送る |
| `meguri-ax-<pid>` | アプリごとに 1 スレッド。フォーカス・タイトル変更の `AXObserver` と AX によるサイズ変更を担う（`meguriwm/src/observe/app.rs`） |
| `meguri-core` | `World` と `Tiling` を所有する。受信メッセージを 1 回の起床で一括処理し、AX は呼ばない。フレームクロックもここで駆動する |
| Dock ブリッジ | `MANAGE`・`MOVE`・`UPDATE` の IPC と再接続（`meguriwm/src/bridge.rs`） |
| `meguri-focus` | `process::focus_window` を実行する。前面化には 30ms 前後かかるため、コアスレッドをブロックしないよう分離している |
| `meguri-borders` | ボーダー用オーバーレイの操作全般 |
| `meguri-covers` | リサイズ補完用のウィンドウキャプチャ（`meguriwm/src/cover.rs`） |

各スレッドは `CFRunLoop` で待機し、`Mailbox`（`meguriwm/src/observe/runloop.rs`）でメッセージをやり取りする。キューが空から非空に変わったときだけ受信側を起床させるため、連続する通知は 1 回のバッチにまとまる。

### 観測パイプライン

1. 起動時、main がディスプレイ、regular アプリ、`InitialAppsListed`、前面アプリの順に送る。
2. コアは各ディスプレイの現在の Space のウィンドウを列挙し、未知の ID を同一バッチ内の `SLSWindowQueryWindows` で一括取得する。
3. `meguri_core::world::classify` が tags・level・親・attributes から tile / float / ignore を判定する。tags に ON_ALL_SPACES（bit 11）を持つもの（Quick Look のプレビューなど）、親ウィンドウを持つもの、最小化・非表示のもの、level が 0〜8 以外のものは ignore とする。残りのうち FLOATING は float、TILE_CAPABLE を持つ DOCUMENT は tile、それ以外は float とする。
4. 追跡対象が変わったら `SLSRequestNotificationsForWindows` で購読集合を差し替え、直後に再取得して競合による取りこぼしを防ぐ。
5. 以後は通知 1325（Space への追加）で新規候補を検出し、806/807/808/815/816 で属性を再取得し、804 で破棄する。

一括クエリの結果は「失敗」「不完全」「該当なし」を区別する。「該当なし」が 2 回連続したら破棄とみなし、列挙から消えただけでは削除しない。失敗した呼び出しは初期値 7ms の指数バックオフ（2 倍ずつ増加、上限 1 秒）で再試行する。AX スレッドのイベントには世代番号を付与し、PID の再利用やプロセス終了後の遅延到着を破棄する。初回同期は AX を待たない。

ディスプレイ情報は `CGDirectDisplayID`・UUID・可視領域・scale を `DisplaysChanged` で送る。`CGDisplayRegisterReconfigurationCallback` の変更前コールバックで `DisplaysChanging` を送り、構成が変わった場合は 3 秒（`SETTLE`）待機してから再配置する。macOS が `NSScreen` の通知より先にウィンドウ座標を動かすためである。

### コアのバッチ処理

1. 観測イベントによる変化を `World` に反映する。
2. `Tiling::update` でレイアウト木を `World` に同期させてから、キー・IPC・マウスのコマンドを処理する。
3. 状態が変化していれば目標 frame を再計算する。
4. `Placer::apply`（`meguriwm/src/place/mod.rs`）が、目標位置に未到達のウィンドウを Dock ブリッジへ送る。
5. 必要に応じて `meguri-focus` へのフォーカス要求、painter へのボーダー更新送信、`Saver` へのセッション保存を行う。

## 3. レイアウトとワークスペース

各ワークスペースは `WorkspaceLayout::Dwindle` または `Scrolling` を持つ（`meguri-core/src/tiling/layouts.rs`）。`general.layout` またはワークスペースルールの `layout` で選択し、設定リロード時に切り替わる。自動配置の対象は `World` で tile に分類されたウィンドウのみで、浮動切り替え操作で tile と float を相互に変換できる。

### Dwindle

`meguri-core/src/layout.rs` の `Dwindle` は Hyprland の dwindle と同じ規則の二分木である。

- 新規ウィンドウはアクティブウィンドウ（なければカーソルに最も近い box）を二分割し、カーソルがある側に入る。
- 分割方向は、既定では配置のたびに `box の高さ × split_width_multiplier > box の幅` で再決定する。`preserve_split`・`smart_split`・`precise_mouse_move` のいずれかが真なら既存の向きを維持する。
- 余白は `general.gaps_in` / `gaps_out`（既定 5pt / 20pt、辺ごとに指定可能）。ウィンドウの目標 frame は割り当て領域からボーダー幅を引いた矩形になる。
- `layoutmsg` は `togglesplit`・`swapsplit`・`rotatesplit`・`preselect`・`splitratio`・`movetoroot` を受け付ける。
- `resizeactive` は直近の左右・上下の分割境界を動かし、比率を box の 5〜95% に収める。

### Scrolling

`meguri-core/src/scrolling.rs` の `Scrolling` は、列（`Column`）を水平方向に無限に並べたテープをカメラで切り出して表示する。設定と `layoutmsg` は Hyprland、カメラ挙動と余白計算は Niri に準拠している。

- カメラ位置はアクティブ列からの相対オフセット `view_offset` で保持する。アクティブ列より左側で列が増減しても、画面上のアクティブ列は動かない。
- フォーカス移動時は `FocusFitMethod`（既定 `OnOverflow`、ほか `Fit`・`Center`・`ClampedCenter`）に従ってカメラを動かす。
- 列幅はアプリの最小幅（`AXMinimumSize`、および縮小要求後に実際にとどまった幅）を下回らない。
- 静止時のタイルは Visible・Peeking・Offscreen のいずれかになる。Peeking はディスプレイ外を Dock のクリップで切り落とし、Offscreen は画面隅に退避させる。静止中は実 frame と表示位置を一致させ、中心が別ディスプレイへ出ないようにする。
- トラックパッドのスワイプとマウスホイールは `meguriwm/src/core/tiler/swipe.rs` が処理する。

### ウィンドウグループ

`meguri-core/src/group.rs` と `meguri-core/src/tiling/group.rs` が Hyprland 0.57.0 準拠のウィンドウグループ（タブ）を扱う。1 つのグループは複数のウィンドウを同じ矩形に重ねて表示し、同時に見えるのは表示中の 1 枚（`current`）だけである。

- グループはタイル配置の葉として扱い、`GroupId` で識別する。メンバーの移動・入れ替え・ロック・拒否（`deny_from_group`）を `GroupCommand` で行い、`group = "deny"` のウィンドウルールでも拒否できる。
- フォーカス・移動・ドラッグ・スクロール・ワークスペース移動・セッション保存（session v5）はグループを考慮し、`binds.ignore_group_lock` と `binds.movefocus_cycles_groupfirst` で挙動を変えられる。
- グループバーは `group.groupbar.*` で設定し、Core Animation オーバーレイ（`meguriwm/src/decor/groupbar.rs`）で描画する。タブのクリック・ドラッグ・中クリックでのクローズなどのマウス操作を扱い、`group.auto_group`・`group.drag_into_group` などでグループへの参加を制御する。
- IPC には `group.*` と `window.move` / `window.deny_from_group` があり、`docs/ipc.md` に定義する。

### 仮想ワークスペース

番号 1〜10 のワークスペース（`meguri-core/src/workspace.rs` の `COUNT`）を全ディスプレイで共有する。macOS の Space は追加も切り替えもしない。

- 非表示ワークスペースのウィンドウは、サイズを変えずにディスプレイ全体（bounds）の右下隅へ退避させ、1pt だけ画面内に残す（`park`、`REVEAL`）。完全に画面外へ出すと macOS が位置を戻すためである。
- 画面隅への退避は `workspace_hidden`（非表示ワークスペース）と `viewport_offscreen`（表示中のテープで画面外にある列）に分けて管理する（`meguri-core/src/tiling/scroll.rs`）。後者はコマンドとフォーカスの対象に残り続ける。
- 退避中のウィンドウをアプリ自身がタイトルバーが見える位置まで押し戻した場合は、再送せずその位置を受け入れる。
- スペシャルワークスペース（スクラッチパッド）は表示中のワークスペースの上に重ねて開閉する。重ね順のレイヤー定義は `meguri-core/src/stacking.rs` にある。
- 切り替え時のスライドとフェードは `meguri-core/src/switch.rs` が計算し、Hyprland の `workspaces` アニメーションと同じ向きと移動量で遷移させる。

### マルチディスプレイ

- ディスプレイは UUID で識別する。各ワークスペースはいずれか 1 台のディスプレイに属し、新規接続されたディスプレイには未使用の最小番号を表示する。
- 別ディスプレイ上のワークスペースへ切り替えた場合、ワークスペースを引き寄せるのではなくフォーカスがそのディスプレイへ移る。方向指定のフォーカスと移動はディスプレイ境界を越えて連続する。
- ディスプレイを取り外すと所属ワークスペースは残りのディスプレイへ非表示状態で移り、再接続すると元のディスプレイへ戻る。浮動ウィンドウの位置はディスプレイ原点からの相対座標で保持する。
- フォーカスが別ディスプレイへ移る際、カーソルを対象ウィンドウの中央へ移動する（`cursor.no_warps` で無効化できる）。

### 停止と保存

- SIGHUP・SIGINT・SIGTERM は `Termination`（`meguri-sys/src/signal.rs`）が kqueue で捕捉する。退避中のウィンドウを `Tiling::unparked` の位置へ戻してから終了するが、2 回目のシグナル受信または 3 秒（`STOP_PATIENCE`）経過で即座に終了する。
- レイアウト状態は `meguri-core/src/session.rs` の `Session`（二分木、テープ、ワークスペース割り当て）として、`meguriwm/src/session.rs` の `Saver` が変更停止から 500ms 後に書き出す。ウィンドウはウィンドウ ID と PID で照合するため、復元できるのは `meguriwm` の再起動時のみである。

## 4. 配置・アニメーション・ボーダー

### 移動とサイズ変更

移動は Dock 経由の SkyLight、実サイズの変更は AX で行う。

1. 位置が変わるウィンドウを 1 回の `UPDATE`（または `MOVE`）にまとめて送る。Dock は単一の transaction で commit 後に読み戻し、移動しなかったウィンドウを `not-applied` として返す。
2. 移動を確認できたウィンドウにのみ AX でサイズ変更を送る。アプリが古い位置を基準にサイズを切り詰めるのを防ぐため、AX スレッドはサイズ変更の直前に AX でも同じ位置を設定する。`AXEnhancedUserInterface`（EUI）はその間だけ無効にする。
3. `Schedule`（`meguriwm/src/place/schedule.rs`）が再送を制御する。500ms（`SETTLE`）待っても目標と異なれば再送し、3 回（`ATTEMPTS`）で `gave-up` として現在の frame を受け入れる。マウスの左ボタン押下中は送信しない。

Dock は `MANAGE` で登録された PID（最大 64 件）のウィンドウしか操作しない。接続が閉じると、その接続が変更した transform を元に戻す。

### マウス操作

Option（`SUPER`）を押さない左ボタンの操作で、タイルを直接動かし・大きさを変えられる（`meguriwm.mouse.*`、既定で有効）。

- タイトルバー（`meguriwm.mouse.title_bar_height`、既定 28pt）の左ドラッグでタイルを持ち上げて並びを変え、タイルの枠の際（内側と `meguriwm.mouse.border_grab_area`（既定 6pt）だけ外側）の左ドラッグでその辺の分割を動かす。動かす先がない辺（ワークスペースに 1 枚だけのタイルの辺、高さいっぱいの列の上下など）は掴まず、押下をアプリへ渡す。
- 持ち上げたタイルは、押した点からウィンドウ左上までの相対オフセットを保存し、ドラッグ中もそのオフセットを保つ（中心をポインターへ寄せない）。Option + 左のドラッグも同じで、浮動のウィンドウも押した点がポインタの下に残る。
- 押して 3pt（`DRAG_SLOP`）動くまではクリックとして扱い、離せば押下と解放をアプリへ返す。修飾キー付きの押下は対象外である。
- 浮動ウィンドウ・非表示ワークスペースやテープ画面外のタイル・開いているスペシャルワークスペースの下のウィンドウは対象にしない。普通のウィンドウより上の level のウィンドウ（スクリーンショットの範囲選択、メニュー、通知の帯、Dock）がある点では掴まず、押下をそのウィンドウへ渡す。
- タイトルバーの移動は、`AXWindow` の子にウィンドウ全体を覆う `AXGroup` があるアプリ（Chromium 系・Safari・Electron アプリなど、自前でタイトルバーを描くアプリ）では効かない。判定はアプリごとに AX へ問い合わせて 60 秒キャッシュする。辺のリサイズと Option + 左はそのまま効く。
- 掴める位置はイベントタップが `Tiling::plain_targets` から決め、押下を飲み込んだかどうかはフィルタが覚える。WindowServer が押下を透過させる app alpha 0 の浮動ウィンドウは押下を止めない。タップは WindowServer を呼べないため、`meguri-overlays` スレッドが 50ms ごとに上位レベルのウィンドウを読んでフラグにする。

### アニメーション

実際の frame は初回の操作で目標値へ変更し、アニメーション中は transform で見た目だけを補間する。

- `meguri-core/src/animation.rs` の `Motion` が位置とサイズを独立した値として保持する。既定は Hyprland と同じ 800ms、ベジェ (0, 0.75)・(0.15, 1) である。spring 曲線も同様に閉形式で開始からの経過時間から求める。
- フレームクロック（`meguriwm/src/clock.rs`）は、最大リフレッシュレートのディスプレイの `CADisplayLink` をコアスレッドで駆動する。垂直同期の直後に送ると Dock の commit が WindowServer の更新判定に間に合わず 1 フレームおきに落ちるため、垂直同期から半フレーム後に `StrictTimer`（`meguri-sys/src/timer.rs`）でフレームを生成する。
- 各フレームでは、遷移中のウィンドウとボーダーをまとめて VERIFY なしの `UPDATE` 1 回で送る。前回の応答が未着ならそのフレームはスキップする。完了時に RESET で transform を解除し、遷移中のウィンドウがなくなればフレームクロックを停止する。
- Scrolling のカメラは、ワークスペースごとに 1 本のばね（`CameraSpring`、`meguriwm/src/place/camera.rs` の `Cam`）で `camera_x` のみを動かし、テープ全体を同じ量だけ平行移動させる。
- 不透明度（`active_opacity` / `inactive_opacity`）の変化は `UPDATE` の ALPHA でフェードさせる。

### リサイズ補完

アプリによるリサイズと Dock の transform は別プロセスから発行されるため、同一の transaction にまとめられない。そこで、サイズが変わるウィンドウは本体を拡縮せず、1 回のリサイズ区間（エピソード）にわたり背面から次の 4 層を Dock の単一 transaction で同期して動かす。

| 層 | 実体 | 表示方法 |
|---|---|---|
| 背景板 | 自プロセスの 1×1pt 単色ウィンドウ | 表示矩形 `r(t)` に拡縮して実ウィンドウの直下に置く。拡大時のみ生成する |
| 実ウィンドウ | 対象アプリのウィンドウ | 平行移動のみ行い、アンカー辺に合わせて `r(t)` でクリップする（`SLSTransactionSetWindowGlobalClipShape`） |
| カバー（代役） | エピソード開始時のキャプチャ（`SLSHWCaptureWindowList`） | 実ウィンドウと同じアンカーとクリップで 1:1 表示し、新サイズでの描画完了時に外す |
| ボーダー | 既存のオーバーレイ | `r(t)` の外周に配置する。クリップしない |

カバーは `meguriwm/src/cover.rs` のスレッドが撮影する。100ms（`PICTURE_PATIENCE`）以内に取得できなければカバーなしでサイズ変更を送る。クリップを使えない環境では、カバーを拡縮して実ウィンドウを覆い隠す。アニメーション無効時も、サイズが変わるウィンドウは目標矩形でクリップし、カバーの下でアプリにリサイズさせる。

リサイズの見せ方は設定で選べる。

- `meguriwm.resize.scale = true`: リサイズだけを拡縮して見せる（`--no-clip` より狭く、代役とビューポートのクリップは残す）。`--no-clip` はビューポートのクリップも外す。
- `meguriwm.resize.drag_outline = true` / `--drag-outline`: クリップするとき、リサイズのドラッグ中はウィンドウを動かさずボーダーだけを出す。フラグが設定より優先し、どちらも次に始まるドラッグから効く。
- `meguriwm.resize.live = true`: リサイズのドラッグの各ステップで実ウィンドウを AX でリサイズする。拡縮・クリップ・アウトラインの代理表示を作らず、`scale` と `drag_outline` より優先する。途中で切り替えると進行中の代理表示を片付けて RESET する。移動のドラッグは対象外である。

### ボーダー

ボーダーは MeguriWM 自身が描画するオーバーレイで、ウィンドウごとに 1 枚割り当てる。既定は Hyprland と同じ幅 1pt、アクティブ `0xffffffff`、非アクティブ `0xff444444`、800ms のフェード（OkLab で混色）である。

- 外観モデルは `meguri-core/src/border.rs`（`Style`、`Gradient`、`Fade`、枠形状 `ring`、アニメーション中の矩形 `around`）にある。角丸半径はウィンドウ自身の値を `SLSWindowIteratorGetResolvedCornerRadii` で取得する。
- オーバーレイの操作はすべて painter スレッド（`meguriwm/src/border/painter.rs`）で行う。WindowServer の高負荷時には 1 回で数 ms ブロックするためである。コアは 1 パス分の操作を `Vec` で送り、完了を待たない。painter は描画を先に済ませ、重ね順・移動・transform を単一の非同期 transaction でコミットする。
- 利用可能な場合は Core Animation のオーバーレイ（`meguri-sys/src/overlay/border.rs` の `CaBorder`）でグラデーションと glow を描画する。生成と破棄が重いため、閉じたウィンドウのものは 100ms 待機させた後にプール（`meguriwm/src/border/pool.rs`）へ戻す。
- Dock がオーバーレイを対象ウィンドウの ordering group に入れる（`UPDATE` の `GROUP`）。クリック時に WindowServer がウィンドウ本体だけを前面に出し、ボーダーが一瞬隠れるのを防ぐためである。非表示時は group から外さず alpha 0 にする。
- 静止中はウィンドウ frame の通知に追従する。アニメーション中は `Placer` がウィンドウと同じ `UPDATE` でボーダーも動かし、サイズが変わる場合は角丸部分のみ再描画する。RESET 後に painter が新しい frame に配置し直す。
- 色の更新時は枠の帯領域だけを別の `CGLayer` に描画してから一括転送する。消去してから描くと、枠の欠けたフレームが合成されうるためである。
- オーバーレイ破棄時は描画コンテキストを解放してからウィンドウを解放する。逆順では WindowServer 上にウィンドウが残留することがある。

## 5. デバッグと E2E

| コマンド | 用途 |
|---|---|
| `meguriwm doctor` | 動作要件（SIP・カーネル引数・競合 WM など）を検証する |
| `meguriwm dock inject` | 現在ビルドのブリッジを Dock に注入する |
| `meguriwm run [--manage <bundle-id>] [--no-animations] [--no-borders]` | 常駐実行する。`--commands-stdin` で標準入力からコマンドを受け付ける |
| `meguriwm debug windows [--redact]` / `debug watch [--redact]` | 観測のみを実行し、ウィンドウ状態とバッチ処理時間を表示する |
| `meguriwm config check` | Lua 設定のエラーと無効な項目を表示する |
| `meguriwm service …` | launchd エージェントを管理する |

E2E テストはユーザーのウィンドウを操作しない。`tools/` の fixture アプリ（`fixture.m`、`build.sh` で `target/fixture/MeguriFixture.app` を生成）が自身のウィンドウだけを所定の手順で変更し、Python スクリプトが `meguriwm` の出力と照合する。

- `e2e.py`: 観測パイプライン（`debug watch` との照合）
- `tile_e2e.py`: タイル配置、アニメーション、ボーダー、ドラッグ、ワークスペース
- `with_virtual_display.py`、`virtual_display.m`: 仮想ディスプレイによるマルチディスプレイ試験
- `tiling/`: 共通ハーネス、シナリオ、ジオメトリ、レポート

```sh
cargo build && tools/build.sh
cargo run -- dock inject
tools/e2e.py && tools/tile_e2e.py
```
