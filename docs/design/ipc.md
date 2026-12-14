# 外部 IPC 設計（`meguri-ipc` / `meguriwm`）

2026-11-23 作成（レビュー反映版）。対象は macOS 26 / Apple silicon（[platform-policy.md](platform-policy.md)）。

MeguriWM の外部プロセス（第一クライアントは [bar.md](bar.md) の `meguribar`、将来は CLI・SwiftUI 製コンパニオン・外部スクリプト）から、ウィンドウマネージャの状態取得、イベント購読、コマンド実行、およびディスプレイ端の予約領域（exclusive zone）登録を行うための IPC 基盤を設計する。

- 既存の内部状態モデル: [query.rs](../../crates/meguriwm/src/query.rs)（`Snapshot`）、[events.rs](../../crates/meguriwm/src/core/tiler/events.rs)（`CoreEvent` / `Observer`）、[inbox.rs](../../crates/meguriwm/src/core/inbox.rs)（`Inbox` / `Input`）
- 既存の領域計算: [tiling/query.rs](../../crates/meguri-core/src/tiling/query.rs)（`Tiling::surfaces`）、[floating.rs](../../crates/meguri-core/src/tiling/floating.rs)、[dim.rs](../../crates/meguriwm/src/core/tiler/dim.rs)
- 既存のコマンド語彙: [config.md](../development/config.md#dispatcher)、[tiling/types.rs](../../crates/meguri-core/src/tiling/types.rs)（`Command`）

---

## 1. 目的と非目標

### 目的

1. **整合した状態クエリ**: ワークスペース、モニタ、ウィンドウ、フォーカス、前面アプリ、サブマップの一貫したスナップショットを取得できること。
2. **欠落・重複のないイベント購読**: 状態変化をポーリングなしで低遅延・厳密順序保証付きで受け取れること。
3. **操作ディスパッチ**: ワークスペース切替、ウィンドウフォーカス・移動・浮動切替、サブマップ切替、リロード、HUD 通知等の WM 操作を外部から実行できること。
4. **予約領域（Exclusive Zone）**: バー等の常駐 UI がディスプレイ端の領域を宣言し、タイル・浮動配置・HUD 通知の作業領域から自動的に差し引けること。クライアント異常終了時は自動解放されること。
5. **多言語・将来拡張性**: Rust クライアント（`meguribar` / CLI）だけでなく、将来 SwiftUI アプリやシェルスクリプトからも最小限のコードで接続できること。

### 非目標

- Dock 注入ブリッジ（`crates/meguri-dock` のバイナリ IPC）の置き換え。
- ネットワーク越しのリモート制御（ローカル同一ログインユーザー専用）。
- バー自身の描画やメニュー項目管理（それはクライアント側の責務）。

---

## 2. 設計原則

1. **コアスレッドを絶対にブロックしない・CPU を奪わせない。**
   - `meguri-core` スレッドは `UserInteractive` QoS で動作する（[core/mod.rs](../../crates/meguriwm/src/core/mod.rs)）。ソケット I/O・JSON 変換・クライアント管理は専用スレッド `meguri-ipc`（QoS はコアより低い **`UserInitiated`**）で行う。
   - コアへの状態クエリは IPC スレッド側で **in-flight 最大 1 件に統合**し、同時に待機している複数クライアントへ同じ `Arc` を返す。
   - 接続ごとに `query` / `dispatch` のレート上限（例: 1 秒 120 件、バースト 32 件）を設ける。
2. **遅いクライアントに引きずられない。**
   - 接続ごとに有界の送信キュー（例: 256 件 / 1 MiB）を持つ。キューが溢れた場合は**キュー内の未送信イベントをすべて破棄して `ipc.resync` 1 件に置き換える**。書き出し停滞が一定時間（例: 5 秒）続いた接続は切断する。
   - `window.title` のような「最新値のみが意味を持つ」イベントは、同一ウィンドウ ID の未送信分を最新で上書き（コアレス）する。
3. **状態とイベントの一貫性を構造的に保証する。**
   - `seq` は**コアスレッド**で発番し、コア → IPC の経路は **1 本の FIFO チャネル**に統一する。
   - IPC に返すスナップショットは `Snapshot::new` ではなく、イベント差分を検出している **`Observer` 自身の保持状態（`Observer::state()`）** から生成し、未確定フォーカスや `frame` の食い違いを根本的に防ぐ。
4. **接続寿命に紐づく自動クリーンアップ。**
   - `reserve.set` の予約テーブルは接続 ID（`ClientId`）と `key` に紐づけて `meguri-ipc` が管理する。ソケット切断・クラッシュ時は即座（または `linger_ms` 経過後）に再合成してコアへ送り直す。
5. **最小依存を維持する。**
   - 非同期ランタイム（Tokio 等）は導入せず、標準ライブラリのノンブロッキング `UnixListener` / `UnixStream` + macOS `kqueue` による単一イベントループで実装する。
   - ワークスペースに新しく導入する外部クレートは `serde` / `serde_json` のみとし、利用は `crates/meguri-ipc` に閉じる。

---

## 3. クレート構成とトランスポート

### 3.1 クレート分割

| クレート | 役割 |
|---|---|
| `crates/meguri-ipc` | ワイヤー型（リクエスト、レスポンス、バッチイベント、DTO、エラーコード）、ソケットパス解決、NDJSON フレーミング、同期／イベント駆動クライアント。`meguri-core`・`objc2` には依存しない（`serde` / `serde_json` のみ依存） |
| `crates/meguri-core` | `Tiling::work_area(monitor)` による予約領域反映、`Command::FocusWindow(WindowId)`、`WorkspaceRef::parse(&str)` の移設 |
| `crates/meguriwm` | `src/ipc/` にサーバー（`meguri-ipc` スレッド）と `Core` / `Observer` / `Config` / `Hud` との橋渡しを追加 |
| `crates/meguribar` | `meguri-ipc` クライアントとして接続（[bar.md](bar.md)） |

### 3.2 トランスポートとソケットパス

- **Unix Domain Socket (`SOCK_STREAM`)** を 1 本だけ公開する。
- 1 接続上で「リクエスト/レスポンス」「イベント購読」「予約保持」を多重化できる。

#### ソケットパスの解決順（サーバー・クライアント共通）

launchd サービスとログインシェル（fish / zsh / ssh 等）で環境変数 `TMPDIR` や `XDG_RUNTIME_DIR` が食い違う問題を避けるため、既定パスは macOS の **`confstr(_CS_DARWIN_USER_TEMP_DIR)`** から決める。

1. CLI 引数 `--socket <path>`
2. 環境変数 `MEGURIWM_SOCKET`（明示指定時のみ）
3. `<_CS_DARWIN_USER_TEMP_DIR>/meguriwm/ipc.sock`（取得不能時のみ `/tmp/meguriwm-<uid>/ipc.sock`）

- `meguriwm` が `hl.exec_cmd` で子プロセスを起動するとき、環境変数に `MEGURIWM_SOCKET` を自動で引き継ぐ。
- `sockaddr_un.sun_path` の上限（macOS は **104 バイト**、NUL 終端含む）を起動時に検証し、超過時は明示エラーで終了する。

#### セキュリティ・同時起動競合・終了時クリーンアップ

- 親ディレクトリは `0700`、ソケットファイルは `0600` で作成する。
- 同ディレクトリの `ipc.lock` に `flock(LOCK_EX | LOCK_NB)` を取得した上で既存ソケットの掃除と `bind` を行い、同時起動時の `unlink` 競合を防ぐ（ロック取得に失敗した場合は別の `meguriwm` が稼働中とみなす）。ロックはプロセス終了まで保持する。
- 正常終了時のソケット `unlink` は、`Core::exit` だけでなく Dock ブリッジスレッドから終了する経路も通る **`run::exit`**（[run.rs](../../crates/meguriwm/src/run.rs#L35-L43)）に置く。

---

## 4. ワイヤープロトコル（NDJSON）

1 メッセージ = 1 行の UTF-8 JSON（`\n` 終端、1 行最大 1 MiB）。UTF-8 不正やサイズ超過の接続はエラーを返して切断する。

### 4.1 メッセージエンベロープ

**クライアント → サーバー（リクエスト）**

```json
{"id": 1, "op": "query.state"}
{"id": 2, "op": "dispatch", "name": "focus", "args": {"workspace": "2"}}
```

- `id`: クライアント任意の整数または文字列。
- **応答順序保証**: 1 接続の中では、サーバーは必ず**リクエストを受け取った順序どおり**にレスポンスを返す（コア往復を伴う要求と即時応答の要求が入れ替わらないようにする）。

**サーバー → クライアント（レスポンス）**

```json
{"id": 1, "ok": true, "data": { ... }}
{"id": 2, "ok": false, "error": {"code": "invalid_args", "message": "Invalid workspace 0"}}
```

**サーバー → クライアント（バッチイベント、`id` なし）**

コアスレッドの 1 バッチで発生した複数イベント（例: ワークスペース切替時の `workspace.active` + `window.active`）は、バー側の途中フレームちらつきを防ぐため **1 行のバッチフレーム** として配信する。

```json
{
  "seq_from": 1042,
  "seq_to": 1043,
  "events": [
    {"seq": 1042, "event": "workspace.active", "data": {"workspace": "2", "monitor": "37D8832A-..."}},
    {"seq": 1043, "event": "window.active", "data": {"window": { ... }, "reason": 0}}
  ]
}
```

- `seq`: MeguriWM 起動中単調増加する 64-bit 連番（**コアスレッドで発番**）。フィルタにより接続へ届かないイベントがあるため、クライアント側で「`seq` が飛んだこと」を欠落判定に使ってはならない（欠落時はサーバーが必ず `ipc.resync` を送る）。
- **コア外のイベント**（`keybinds.submap`, `config.reloaded`, `ipc.resync`, `wm.shutdown`）は自前の `seq` を持たず、IPC サーバーがその時点までに見た最新のコア `seq`（`last_seq`）をそのまま付ける。したがってこれらは直前のイベントと同じ `seq` になりうる（単調非減少）。厳密に増加するのはコアイベントの `seq` だけである。また `subscribe(initial_state = true)` の保留バッファ整理（§5.3 の `drop_through(S)`）の対象外で、`seq <= S` でも破棄しない（`state` にはこれらの通知内容が含まれないため）。
- バッチ内の順序は既存 `Observer` の順を仕様とする（[events.rs](../../crates/meguriwm/src/core/tiler/events.rs)）:
  1. `monitor.changed`
  2. `monitor.removed`
  3. `monitor.added`
  4. `monitor.focused`
  5. `workspace.active` / `workspace.special_active`
  6. ウィンドウ属性変化（`window.title`, `window.move_to_workspace`, `window.minimize`, `window.float`, `window.pin`, `window.fullscreen`）
  7. `window.close`
  8. `window.open`
  9. `workspace.changed`
  10. `app.active`
  11. `window.active`
- システムイベント（`state.reset`, `ipc.resync`, `wm.shutdown`）はフィルタ設定に関わらず全購読接続へ配信する。

### 4.2 ハンドシェイク（`hello`）

```json
// Request
{"id": 0, "op": "hello", "protocol": 1, "client": "meguribar", "version": "0.1.0"}

// Response
{
  "id": 0,
  "ok": true,
  "data": {
    "protocol": 1,
    "instance": "8f3c2d10-...",
    "meguriwm_version": "0.1.0",
    "pid": 12345,
    "ready": true,
    "capabilities": ["query", "dispatch", "subscribe", "reserve"]
  }
}
```

- `instance`: MeguriWM 起動ごとに生成するランダム識別子。クライアントは再接続時に `instance`（または `pid`）の変化を検知して `seq` 基準をリセットし、予約を再送する。
- `ready`: 初期同期と初回レイアウト（`Tiler::on_start`）が完了しているか。
- メジャー `protocol` が不一致の場合は `unsupported_protocol` を返す。同一メジャー版内の未知フィールドは相互に無視する。

---

## 5. オペレーション仕様（v1）

### 5.1 クエリ系（`query.*`）

| `op` | 戻り値 `data` | 用途 |
|---|---|---|
| `query.state` | `{ ready, seq, monitors, workspaces, windows, focused_window, focused_monitor, frontmost_app, submap }` | 起動時・再接続時の完全同期 |
| `query.monitors` | `{ ready, seq, monitors }` | モニタ一覧のみ |
| `query.workspaces` | `{ ready, seq, workspaces }` | ワークスペース一覧のみ |
| `query.windows` | `{ ready, seq, windows }` | 管理中ウィンドウ一覧のみ |
| `query.focused` | `{ ready, seq, window, monitor, workspace, frontmost_app, submap }` | 現在のフォーカス要約 |
| `query.reserves` | `{ reserves: [{ client_id, pid, client, key, entries }] }` | 診断用（どのプロセスがどの辺を予約中か確認。`LOCAL_PEERPID` で PID を記録） |

#### データモデル（DTO）

座標系は MeguriWM 内部と統一し、**グローバル左上原点（ポイント単位、`f64`）** とする。

```json
// Monitor
{
  "uuid": "37D8832A-2D66-02CA-B9F7-8F30A301B230",
  "display_id": 1,
  "index": 0,
  "name": "Built-in Retina Display",
  "primary": true,
  "bounds":            {"x": 0.0, "y": 0.0,  "w": 1512.0, "h": 982.0},
  "visible":           {"x": 0.0, "y": 38.0, "w": 1512.0, "h": 944.0},
  "effective_visible": {"x": 0.0, "y": 70.0, "w": 1512.0, "h": 912.0},
  "os_reserved":       {"top": 38.0, "right": 0.0, "bottom": 0.0, "left": 0.0},
  "ipc_reserved":      {"top": 70.0, "right": 0.0, "bottom": 0.0, "left": 0.0},
  "clamped": false,
  "scale": 2.0,
  "current_space": 7,
  "fullscreen_space": false,
  "focused": true,
  "shown": "1",
  "special": null,
  "numbers": ["1", "2", "3", "4", "5", "6", "7", "8", "9", "10"]
}

// Workspace（ワークスペース識別子はすべて文字列に統一）
{
  "id": "1",              // 番号は "1".."10"、スペシャルは "special:<name>"
  "kind": "number",       // "number" | "special"
  "number": 1,            // kind == "number" のときのみ数値、special は null
  "name": "1",            // special のときは "<name>"
  "monitor": "37D8832A-...",
  "shown": true,
  "focused": true,
  "window_count": 3,
  "last_window": 421,
  "tiled_layout": "scrolling" // "dwindle" | "scrolling"。古いサーバーは省く（クライアントは "dwindle" とみなす）
}

// Window
{
  "id": 421,
  "pid": 8842,
  "class": "com.mitchellh.ghostty",
  "title": "nvim docs/design/ipc.md",
  "frame": {"x": 8.0, "y": 78.0, "w": 744.0, "h": 896.0},
  "workspace": "1",
  "monitor": "37D8832A-...",
  "floating": false,
  "pinned": false,
  "mapped": true,
  "offscreen": false,     // 表示中の Scrolling ワークスペースで画面外の列にあり隅へ退避中（mapped は true のまま）。古いサーバーは省く
  "fullscreen": false,
  "focused": true,
  "layout": {             // タイルのみ。浮動・離脱中のウィンドウでは省く
    "name": "scrolling",  // "dwindle" | "scrolling"
    "column": {           // Scrolling のときのみ（WindowLayoutColumnDto）
      "index": 0,         // 0 始まりの列番号
      "width": 0.5,       // work 幅に対する列幅の割合
      "windows": [421, 422] // 列内のウィンドウ（上から）
    },
    "index_in_column": 0  // 0 始まりの列内の位置。Scrolling のときのみ
  }
}

// FrontmostApp（管理対象外アプリも含む前面 Regular アプリ）
{
  "pid": 8842,
  "bundle_id": "com.mitchellh.ghostty",
  "name": "Ghostty",
  "managed": true
}
```

- **ワークスペース表記の統一**: 番号ワークスペースもスペシャルワークスペースも、DTO・イベント・`dispatch` 引数すべてで文字列（`"1"`〜`"10"`, `"special:<name>"`）に統一する。既存の `dispatch.rs` のセレクタ解析は `WorkspaceRef::parse(&str)` として `meguri-core` へ切り出し、Lua と IPC で共用する。
- **Scrolling のフィールド**: `WorkspaceDto.tiled_layout` はワークスペースのレイアウト（ウィンドウがなければ最初のタイルが入ったときのもの）。`WindowDto.offscreen` は `Tiling::is_viewport_offscreen`（[workspace.md](../development/workspace.md#隅に置いた-2-種類のウィンドウ)）で、`mapped`（`away.is_none()`）とは独立に立つ。`offscreen` の窓の `frame` は隅の退避位置ではなく、テープ上の論理位置（スクロールすれば見える位置）を返す。`WindowDto.layout`（`WindowLayoutDto`）は Lua の `win.layout`（Hyprland 実スキーマ）と同じ内容で、dwindle のタイルは `{ "name": "dwindle" }` のみ、Scrolling のタイルは `column`（`WindowLayoutColumnDto`）と `index_in_column` を持つ（[config.md](../development/config.md#何を返すか)）。いずれも `serde(default)` 付きで、古いサーバーの応答も読める。
- **`os_reserved` と `ipc_reserved` の分離**: Lua の `monitor.reserved`（[objects.rs](../../crates/meguriwm/src/config/lua/objects.rs#L414-L421)）との混同を避けるため、OS 由来（`bounds` と `visible` の差）を `os_reserved`、IPC 予約反映後の `bounds` 端からの最終距離を `ipc_reserved` として明示する。なお Lua の `monitor.reserved` は `effective_visible` 基準（`bounds - effective_visible`）へ更新する。

### 5.2 ディスパッチ系（`dispatch`）

```json
{"id": 3, "op": "dispatch", "name": "focus", "args": {"workspace": "2"}}
{"id": 4, "op": "dispatch", "name": "focus", "args": {"workspace": "2"}, "wait": true}
{"id": 5, "op": "dispatch", "name": "window.focus_id", "args": {"id": 421}}
```

- `wait`（任意、既定 `false`）: `false` なら検証通過＆コアへの投入完了時点で `{ "queued": true }` を即返却。`true` ならコアの該当バッチ処理完了を待って `{ "effect": "none"|"focus"|"relayout"|"switched"|"focus_and_relayout", "seq": 1044 }` を返す（CLI での結果確認用）。`effect` は `DispatchEffect`（`snake_case`）で、コアの `Effect` に 1 対 1 で対応する。`focus_and_relayout`（`DispatchEffect::FocusAndRelayout`）は、フォーカスの移動に伴って Scrolling ワークスペースのカメラが動き、フォーカスと同じバッチで再配置したことを表す（`window.focus` や `layout` の `focus l` で画面外の列へ移ったときなど）。
  - コアを経由しないディスパッチャでは `wait` の意味が異なる。`reload_config` と `notify` は `wait: true` でも完了を待たず、投入した時点で `{ "effect": "none", "seq": <最新のコア seq> }` を即返す（リロード結果は `config.reloaded` イベントで知る）。`submap` は Config スレッドが切替を適用した時点で返る（存在しない名前ならその時点で `not_found`）。
- **read-your-writes**: コアの `Inbox` に入る操作については、`dispatch` の直後に同一接続で送った `query.*` がその `dispatch` の結果を含むことを保証する（ただし `ready == false` またはディスプレイ再構成 settling 中はコア側でコマンドが延期される。[core/mod.rs](../../crates/meguriwm/src/core/mod.rs#L447-L453)）。

#### v1 対応ディスパッチャと宛先

| `name` | `args` | 宛先 | 動作 |
|---|---|---|---|
| `focus` | `{ direction }` / `{ workspace, on_current_monitor? }` / `{ monitor }` | Core (`Inbox`) | フォーカス移動・ワークスペース切替（`COUNT` 超過など未対応セレクタは `unavailable`） |
| `window.focus_id` | `{ id }` | Core (`Inbox`) | 指定 `WindowId` へ直接フォーカス（§7.2 の `Command::FocusWindow`） |
| `window.move` | `{ direction, group_aware?, id? }` / `{ workspace, follow?, id? }` / `{ monitor, follow?, id? }` / `{ into_group, id? }` / `{ into_or_create_group, id? }` / `{ out_of_group: true\|direction, id? }` | Core (`Inbox`) | ウィンドウ移動。`group_aware: true` は Hyprland の `movewindoworgroup`、`into_group` / `into_or_create_group` / `out_of_group` はグループへの出し入れ（向きは `direction` と同じ語） |
| `window.deny_from_group` | `{ action?: "toggle"\|"on"\|"off"\|"set"\|"unset", id? }` | Core (`Inbox`) | フォーカス中ウィンドウが属するグループを拒否状態にし、新規参加を防ぐ（`denywindowfromgroup`） |
| `group.toggle` / `group.next` / `group.prev` | `{ id? }` | Core (`Inbox`) | グループ化・解除（`togglegroup`）と表示メンバーの切替（`changegroupactive f` / `b`） |
| `group.active` | `{ index, id? }` | Core (`Inbox`) | `index` 番目（1 から。0 以下は最後）を表示。`index` は整数で必須 |
| `group.move_window` | `{ forward?: bool, id? }` | Core (`Inbox`) | 表示中のメンバーをタブ 1 つ前後へ（既定 `forward: true`） |
| `group.lock` / `group.lock_active` | `{ all?: bool, action?: "toggle"\|"lock"\|"unlock"\|"on"\|"off", id? }` | Core (`Inbox`) | グループのロック（`all: true` で全グループ、`lockgroups`）。`group.lock_active` は `all` なし |
| `window.swap` | `{ direction, id? }` | Core (`Inbox`) | 隣接タイルと入替 |
| `window.float` | `{ action?: "toggle"\|"on"\|"off", id? }` | Core (`Inbox`) | 浮動切替 |
| `window.pin` | `{ action?: "toggle"\|"on"\|"off", id? }` | Core (`Inbox`) | ピン留め切替 |
| `window.resize` | `{ x, y, relative: true, id? }` | Core (`Inbox`) | リサイズ |
| `layout` | `{ msg: string, id?: WindowId }` | Core (`Inbox`) | Hyprland の `layoutmsg`。dwindle（`togglesplit` / `swapsplit` / `rotatesplit` / `preselect` / `splitratio` / `movetoroot`。[tiling.md](../development/tiling.md#レイアウトメッセージ)）と Scrolling（`focus` / `move` / `colresize` / `rowresize` / `resetheight` / `togglemax` / `fit` / `swapcol` / `movecol` / `movecoltoworkspace` / `movecoltomonitor` / `promote` / `expel` / `consume` / `consume_or_expel` / `center` / `centervisible` / `fit_into_view` / `inhibit_scroll`。[tiling.md](../development/tiling.md#scrolling-のレイアウトメッセージ)）の両方を受け付ける。dwindle のメッセージは dwindle のタイルに、Scrolling のメッセージは Scrolling のワークスペースにだけ効き、それ以外では `effect: "none"`。`msg` は 256 バイトまで。書式の誤り（`focus` の向きなし、`colresize nope`、`inhibit_scroll maybe` など）は `invalid_args`、master / monocle のメッセージと `movetoroot` のウィンドウセレクタ（`active` 以外。代わりに `id` を渡す）は `unavailable`。`movecoltoworkspace` / `movecoltomonitor` の行き先は、`focus` / `window.move` の `workspace` / `monitor` と同じ検証を通す（知らないモニタは `not_found`） |
| `set_scrolling_offset` | `{ offset: number }` | Core (`Inbox`) | Lua の `hl.set_scrolling_offset(n)` と同じ。フォーカス中モニタの前面ワークスペース（スペシャルワークスペースが開いていればそちら）が列のある Scrolling なら、カメラ位置（`work` 左端に見せるテープ上の点）を `offset` にする。`inhibit_scroll` 中も負値も反映する。`offset` が有限の数でなければ `invalid_args`。対象が Scrolling でなければ何もしない（`effect: "none"`） |
| `workspace.move` | `{ workspace?, monitor }` | Core (`Inbox`) | ワークスペースを他モニタへ移動 |
| `workspace.swap_monitors` | `{ monitor1, monitor2 }` | Core (`Inbox`) | モニタ間のワークスペース入替 |
| `workspace.toggle_special` | `{ name? }` | Core (`Inbox`) | スペシャルワークスペース開閉 |
| `submap` | `{ name }` | Config (`Msg::SetSubmap`) | サブマップ切替（`""` / `"reset"` で解除、存在しない名前は `not_found`） |
| `reload_config` | `{}` | Config (`Msg::Reload`) | MeguriWM 設定リロード |
| `notify` | `{ text, color?, duration_ms?, icon? }` | `Arc<Hud>` | 既存 HUD 通知を表示 |

- すべての `window.*` / `group.*` 操作と `layout` は任意の `id` を受け取り、既存の `Inbox::command(cmd, subject)` に乗せる（省略時はフォーカス中ウィンドウ。`layout` の `preselect` は、そのウィンドウのワークスペースに効く）。Scrolling のメッセージは `id` のウィンドウのテープに効き、それがテープのタイルでなければ（浮動のウィンドウ、ウィンドウなし）、そのモニタ（なければフォーカス中のモニタ）の前面ワークスペース（スペシャル優先）が Scrolling ならそのテープに効く。

### 5.3 イベント購読系（`subscribe` / `unsubscribe`）

```json
// Subscribe
{
  "id": 10,
  "op": "subscribe",
  "events": ["workspace.*", "window.active", "window.title", "window.open", "window.close", "monitor.*", "keybinds.submap"],
  "initial_state": true
}

// Response
{
  "id": 10,
  "ok": true,
  "data": {
    "ready": true,
    "seq": 1042,
    "state": { ... }   // initial_state == true のとき query.state と同形式
  }
}

// Unsubscribe（全購読解除。引数 events 指定時は該当パターンのみ除外）
{"id": 11, "op": "unsubscribe"}
```

#### `subscribe(initial_state = true)` の原子性手順

1. `meguri-ipc` がリクエストを受領した時点で、当該接続を「**初期同期待ち（pending）**」状態にし、フィルタを登録しつつコアへ 1 件の状態クエリ（in-flight 統合済み）を依頼する。
2. コアからの応答を待つ間に FIFO 経由で届いたバッチイベントは、当該接続の**一時保留バッファ**へ積む（ソケットにはまだ書かない）。
3. コアから `StateReply { seq: S, state, ready }` が同一 FIFO 経由で届いたら、保留バッファ内の**コアイベント**のうち **`seq <= S`** のものをすべて破棄する（`drop_through(S)`）。コア外のイベント（§4.1、`keybinds.submap` など）は `seq <= S` でも残す。
4. 先に `subscribe` のレスポンス（`seq: S, state, ready`）を書き出し、続けて残った保留バッファ（コアイベントはすべて `seq > S`）を書き出して通常購読状態へ移行する。クライアント（`meguri_ipc::Client::subscribe`）も、レスポンスより前に受け取って自前で保留していたバッチに同じ整理を行う。
5. もし `ready == false`（起動直後の初期同期前）だった場合、コアが初回同期・初回配置を終えた時点（`Tiler::on_start`）で FIFO に **`state.reset`**（完全な状態＋`seq`）を流し、クライアントが空状態のまま固定される問題を防ぐ。

### 5.4 予約領域（`reserve.set` / `reserve.clear`）

```json
// Request（同一接続・同一 key の予約を全置換する）
{
  "id": 20,
  "op": "reserve.set",
  "key": "top-bar",
  "linger_ms": 500,
  "entries": [
    {
      "monitor": "37D8832A-2D66-02CA-B9F7-8F30A301B230",
      "anchor": "visible",
      "insets": {"top": 36.0, "right": 0.0, "bottom": 0.0, "left": 0.0}
    }
  ]
}

// Clear（key 省略時は当該接続の全予約を解除）
{"id": 21, "op": "reserve.clear", "key": "top-bar"}
```

#### セマンティクスと合成ルール

- **置換ルール**: `reserve.set` は同一接続・同一 `key` の登録内容を**全置換**する（`entries: []` は `reserve.clear` と同義）。バーはマルチモニタ分のエントリを 1 回の `reserve.set` でまとめて送る。
- **`anchor`（既定 `"visible"`）**:
  - `"visible"`: OS の `d.visible` の内側から `insets` 分をさらに確保する（メニューバー常時表示や Dock 併用時に、`visibleFrame` が変わっても WM が 1 回の再配置で追従できる）。
  - `"bounds"`: ディスプレイの `d.bounds` 端から `insets` 分を確保する（メニューバー自動非表示 ON や `status` レベルで画面端を直接覆う配置向け）。
- **統一合成式（ディスプレイ `d` の各辺）**:
  - 各エントリを `d.bounds` 端からの絶対距離に換算し、辺ごとに `max` を取る（以下は上辺の例。右・下・左も対称）:
    - `anchor == "bounds"` → `dist_top = insets.top`
    - `anchor == "visible"` → `dist_top = (d.visible.origin.y - d.bounds.origin.y) + insets.top`
  - `effective_top = d.bounds.origin.y + max(d.visible.origin.y - d.bounds.origin.y, max_all(dist_top))`
  - `monitor` には UUID 文字列または `"*"`（全モニタ既定値）を指定できる。未知の UUID は `Monitor::named` を呼ばず IPC 側の文字列マップに保持し、該当ディスプレイが接続されたときに自動適用する（§7.2 のインターン表保護）。
- **配置時クランプ**: 解像度変更で予約が過大になった場合も壊れないよう、**要求時ではなくコアの配置時**に残存領域が最小サイズ（`width >= 200pt` かつ `height >= 120pt`）を下回らないようにクランプし、Monitor DTO に `clamped: true` を立てる。負数・NaN・無限大のみ要求時に `invalid_args` で拒否する。
- **ループ防止**: コアは `effective_visible` が実際に変化したときだけ再レイアウトし、`monitor.changed` を発火する。バー側も送信値が前回と同一なら `reserve.set` を再送しない。
- **`linger_ms`（任意、既定 0、上限 3000ms）**: 接続が切れたとき、`linger_ms > 0` であれば `meguri-ipc` が `kqueue` タイマーで猶予を置き、猶予内に新しい接続が同じ `key` で `reserve.set` を送ればタイルが一瞬戻って跳ねるのを防ぐ。猶予経過後に再登録がなければ解放して再レイアウトする。

---

## 6. イベントカタログと既存 `CoreEvent` の拡張

すべてのイベントは「トグル」ではなく**最新の絶対値**を運ぶ。

| IPC イベント名 | 既存 `CoreEvent` からの変更要否 | ペイロード要約 | 備考 |
|---|---|---|---|
| `monitor.added` | 既存あり（DTO 付与） | `{ monitor }` (`Monitor` DTO) | |
| `monitor.removed` | 既存あり（DTO 付与） | `{ monitor }` (`Monitor` DTO) | |
| `monitor.focused` | 既存あり | `{ monitor }` (UUID 文字列) | キー名を他と統一 |
| `monitor.changed` | **新規追加** | `{ monitor }` (`Monitor` DTO) | `bounds` / `visible` / `effective_visible` / `scale` / `current_space` / `fullscreen_space` 変化 |
| `workspace.active` | **拡張必要**（`Monitor` 追加） | `{ workspace, monitor }` | 既存 `WorkspaceActive` はモニタなし。マルチモニタ対応のため追加 |
| `workspace.special_active` | 既存あり | `{ workspace, monitor }` | `workspace` は `null` で閉じた状態 |
| `workspace.changed` | **新規追加** | `{ workspaces }` | ウィンドウ増減・移動で既存ワークスペース集合や `window_count` が変化 |
| `window.open` | **拡張必要**（`WindowInfo` 付与） | `{ window }` (`Window` DTO) | IPC スレッドは `World` を読めないためコア側で構築 |
| `window.close` | 既存あり | `{ window }` (`Window` DTO) | |
| `window.active` | **拡張必要**（`WindowInfo` 付与） | `{ window, reason }` | `window` は `Window` DTO または `null` |
| `window.title` | **新規追加** | `{ id, title }` | 現在 `events.rs` L312 で更新のみで未発火 |
| `window.move_to_workspace` | 既存あり（`Monitor` 追加） | `{ id, workspace, monitor }` | |
| `window.minimize` | 既存あり | `{ id, minimized }` | |
| `window.float` | **新規追加** | `{ id, floating }` | |
| `window.pin` | **拡張必要**（`pinned` 追加） | `{ id, pinned }` | 既存 `WindowPin(WindowId)` に真偽値を追加 |
| `window.fullscreen` | **新規追加** | `{ id, fullscreen, monitor }` | 補助イベント（ネイティブフルスクリーン検知は `monitor.changed` の `fullscreen_space` と AppKit 側 `FullScreenAuxiliary` を正とする） |
| `app.active` | **新規追加** | `{ app }` (`FrontmostApp` DTO) | 管理外アプリを含む前面 Regular アプリ変化 |
| `keybinds.submap` | 既存 `config::Msg::Submap` を転送 | `{ name }` | 通常時は `""` |
| `config.reloaded` | 既存リロード完了を転送 | `{ ok, errors }` | リロード失敗時も発火するため成否を明示。`ok` はリロードが成功し、組み込み設定へのフォールバックが起きず、`errors` が 0 件のときだけ `true` |
| `state.reset` | **新規（`on_start` 起点）** | `query.state` と同形式 | 初期同期完了時に全購読者へ配信 |
| `ipc.resync` | IPC サーバー内部 | `{ reason, seq }` | キュー溢れ時。クライアントは `query.state` を再実行 |
| `wm.shutdown` | `Core::quit` 起点（ベストエフォート） | `{}` | 配送保証なし。クライアントはソケット EOF を切断の正とする |

- **Lua `hl.on` との互換性**: `CoreEvent` の拡張フィールド（`Monitor`, `pinned`, `WindowInfo` 等）は `config/lua` 側では既存どおりの引数へ写像し、Hyprland 互換の `hl.on` ハンドラ仕様を壊さない。

---

## 7. MeguriWM 内部の統合設計

### 7.1 スレッド・データフロー

```
  External Clients (meguribar / CLI / SwiftUI / scripts)
          │  Unix Domain Socket (NDJSON)
          ▼
  ┌──────────────────────────────────────────────────────┐
  │ meguri-ipc thread (QoS: UserInitiated)               │
  │  - kqueue loop (listen/client FDs + EVFILT_USER)     │
  │  - client registry, per-client bounded outbound buf  │
  │  - reserve table (per client_id + key, linger timer) │
  │  - cached submap, in-flight query coalescer          │
  └──┬──────────────┬───────────────┬──────────────▲─────┘
     │ Inbox        │ mpsc::Sender  │ Arc<Hud>     │ 単一 FIFO +
     │ (Command,    │ (SetSubmap,   │ (notify)     │ EVFILT_USER
     │  StateReq,   │  Reload)      │              │ wakeup
     │  SetReserved)│               │              │
     ▼              ▼               ▼              │
  ┌─────────┐   ┌──────────────┐                   │
  │ meguri- │──▶│meguri-config │───────────────────┘ (submap, reload)
  │  core   │   │  (Lua 5.5)   │
  │         │───┴──────────────────────────────────┘ (seq 付き BatchEvents,
  └─────────┘                                         StateReply, Ready)
```

#### `kqueue` イベントループの実装要件

- **起床機構**: コアおよび `config` から単一 FIFO チャネルへメッセージを送った直後に `EVFILT_USER`（`NOTE_TRIGGER`）を叩いて `kevent` を起床させる（ポーリング禁止）。
- **書き込み監視**: `EVFILT_WRITE` は接続の未送信バッファが空でない間だけ登録し、書き切ったら即座に無効化する。
- **読み込みと EOF**: `EV_EOF` を受けてもソケットの読み残しを `EAGAIN`/0 バイトまで読み切ってから切断処理へ進む（`reserve.clear` を送って即 close するクライアントを取りこぼさないため）。
- **ソケット設定**: listen FD は `EAGAIN` までループで `accept` し、受理した FD には必ず `O_NONBLOCK`・`FD_CLOEXEC`・`SO_NOSIGPIPE` を設定する。

### 7.2 `meguri-core` と `meguriwm` への変更点

1. **作業領域の一本化（`Tiling::work_area`）**:
   - `Tiling` に `TilingConfig` とは独立したフィールド `reserved: ReservedMap` と `Tiling::set_reserved(&mut self, map: ReservedMap) -> bool`（`effective_visible` に変化があれば `true`）を追加する（設定リロードで `TilingConfig` が差し替わっても IPC 予約が消えない）。
   - `Tiling::work_area(world, monitor)` を唯一の入口とし、以下すべての `d.visible` 直接参照を置き換える:
     - [tiling/query.rs](../../crates/meguri-core/src/tiling/query.rs#L236)（`surfaces`）
     - [tiling/floating.rs](../../crates/meguri-core/src/tiling/floating.rs#L205) / [:235](../../crates/meguri-core/src/tiling/floating.rs#L235)（浮動の収め込み・リサイズ上限）
     - [tiling/navigate.rs](../../crates/meguri-core/src/tiling/navigate.rs#L109)（浮動の端寄せ）
     - [tiling/monitor.rs](../../crates/meguri-core/src/tiling/monitor.rs#L362) / [:469](../../crates/meguri-core/src/tiling/monitor.rs#L469) / [:644](../../crates/meguri-core/src/tiling/monitor.rs#L644)（モニタ間移動時の収め込み）
     - [core/tiler/dim.rs](../../crates/meguriwm/src/core/tiler/dim.rs#L136)（HUD 通知の配置領域。上部バーと重ならないようにする。あわせて HUD のウィンドウレベルもバーの `status` (25) と競合しない 26 を検討）
     - [config/lua/objects.rs](../../crates/meguriwm/src/config/lua/objects.rs#L414)（Lua `monitor.reserved`）
   - ウィンドウルールの `monitor_w` / `monitor_h` / `center` も `work_area` 基準となる（`area_of_ws` 経由）。なお浮動ウィンドウのユーザー手動ドラッグは `work_area` 外（バー上）への移動を制限しない。
   - `dim_special` は従来どおり `d.bounds` 全体を覆う（バーは level 23/25 で上にいるため暗くならない）。
2. **`Observer::state()` と `seq` 発番**:
   - コアが `seq: u64` を持ち、1 バッチの `Observer` 出力イベントへ連番を振って単一 FIFO へ流す。
   - IPC 向けの `Input::IpcState` クエリに対しては、同じ `Observer` の内部状態から `IpcState` DTO（`seq` 付き）を構築して同じ FIFO へ返す。これにより未確定フォーカスや `frame` のズレを排除し、`Snapshot::new` の `tiling.unparked()` 全再計算も回避できる。
   - Monitor の `fullscreen_space` は、SkyLight の現在 Space 種別（`SLSSpaceGetType` 等、`kCGSSpaceFullscreen`）で判定する（実機プローブで確認する）。
3. **`Command::FocusWindow(WindowId)` の追加**:
   - `meguri-core::Command` に `FocusWindow(WindowId)` を追加する。
   - 挙動: 対象ウィンドウが隠れたワークスペースにあればそのワークスペースへ切り替えてからフォーカスする。最小化・非表示・別 Space（`away`）にある場合は `Effect::None` とし、IPC `wait: true` では `unavailable` を返す。
4. **インターン表の保護**:
   - `Monitor::named` / `Special::named` / `Label::new`（[event.rs](../../crates/meguri-core/src/event.rs#L23)、[workspace.rs](../../crates/meguri-core/src/workspace.rs#L21)）へ IPC 由来の未検証文字列を直接渡さない。
   - モニタ指定は現在接続中ディスプレイの UUID（大文字小文字無視）またはセレクタと照合し、予約エントリの未知 UUID は IPC 側で文字列のまま保持する。
   - `special:<name>` の名前は最大 64 バイト、同時登録可能な新規スペシャル名数にも上限（例: 64 件）を設ける。
   - DTO 出力時の UUID 文字列はコア側で `Arc<str>` として保持し、シリアライズのたびにグローバル `MONITORS` ロックを取らない。
5. **`meguri-config` との接続**:
   - `config::Msg` に `SetSubmap { name: String, reply: ... }` を追加し、存在しないサブマップをエラー返却できるようにする。
   - `Msg::Submap` とリロード完了（成否・エラー一覧付き）を単一 FIFO 経由で `meguri-ipc` へ通知する。`query.state.submap` は `Tap` ロックを取らず IPC 側の写しから返す。

### 7.3 エラーコード規約

| `code` | 意味 |
|---|---|
| `invalid_json` | JSON パース失敗・1 MiB 超過・未知形式 |
| `unknown_op` | 未対応の `op` |
| `invalid_args` | 引数不足・型違い・負数/NaN の予約・長さ上限超過 |
| `not_found` | 指定された `id` / `monitor` / `submap` が存在しない |
| `unavailable` | その操作やセレクタが現在の環境・状態（最小化ウィンドウ、範囲外ワークスペース番号等）で利用不可 |
| `unsupported_protocol` | `hello` のメジャー `protocol` 不一致 |
| `starting` | 起動処理中でコアへアタッチ完了前 |
| `rate_limited` | 接続ごとのレート上限超過 |
| `timeout` | コア／設定スレッドからの応答待ちタイムアウト（250ms、`config` の `QUERY_WAIT` と統一） |
| `shutting_down` | MeguriWM が終了処理中 |

---

## 8. 検証計画

1. **実機プローブ（実装着手前）**
   - ノッチ付き内蔵ディスプレイにおけるメニューバー自動非表示 4 設定（常に / デスクトップのみ / フルスクリーンのみ / しない）ごとの `visibleFrame` と `bounds` の実測。
   - Dock 自動非表示時の数 pt 帯、および「ディスプレイごとに個別の操作スペース」ON で Dock が別ディスプレイへ移動したときに `monitor.changed` のトリガーが拾えるかの確認。
   - `SLSSpaceGetType` 等によるネイティブフルスクリーン Space 判定の確認。
2. **単体テスト（`meguri-core`）**
   - `Tiling::work_area` の `anchor: "visible"` / `"bounds"` 統一合成、複数クライアント・複数 `key` の `max` 合成、配置時クランプ（`clamped: true`）、設定リロード時の予約保持。
   - 浮動ウィンドウの収め込み・端寄せ・モニタ間移動が `work_area` を尊重すること。
   - `Command::FocusWindow`（表示中・退避中・`away` の各ケース）と `WorkspaceRef::parse`。
   - `events::Observer` の新規・拡張イベント発火と `Observer::state()` の一致。
3. **単体テスト（`meguri-ipc`）**
   - NDJSON 分割受信・複数行一括受信・1 MiB 超過拒否。
   - 保留バッファを使った `subscribe(initial_state=true)` の `seq <= S` 重複排除・欠落ゼロ検証。
   - 送信キュー溢れ時の `ipc.resync` 置換と `window.title` コアレス、他クライアントへの非波及。
   - `linger_ms` による切断後猶予と同一 `key` 再登録でのキャンセル。
4. **E2E テスト（仮想ディスプレイ `with_virtual_display.py` + fixture）**
   - 予約領域テストは既存 `--area` 付きテストとは別に、仮想ディスプレイ上で **`--area` なし** で実行する。
   - `reserve.set(anchor="visible", top=40)` → タイルおよび浮動中央配置・HUD 領域が下がる → クライアント `SIGKILL` → 元の位置に戻る。
   - `subscribe(initial_state=true)`（起動直後接続からの `state.reset` を含む）+ `dispatch(wait=true)` でイベント順序と状態一致を確認。

---

## 9. 未決定事項

1. **CLI サブコマンドの配置**: `meguriwm msg <subcommand>` として既存バイナリに同梱するか、独立バイナリ `megurictl` とするか（初期は `meguriwm msg` の方がビルド・配布物が増えず検証が速い）。
2. **設定側の静的予約（Hyprland `addreserved` 相当）**: WM 起動直後からバーが接続するまでの数百 ms の間にタイルが一瞬画面上端へ広がってから縮むのを防ぐため、`meguriwm.lua` 側にも固定の静的予約キーを持たせるかは、`meguribar` 実機結合時の体感を見て判断する。
