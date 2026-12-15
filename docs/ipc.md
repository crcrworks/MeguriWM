# IPC リファレンス（プロトコル v1）

`meguriwm run` が公開する外部 IPC の仕様である。ワイヤー型の定義は [protocol.rs](../crates/meguri-ipc/src/protocol.rs)、サーバー実装は [crates/meguriwm/src/ipc/](../crates/meguriwm/src/ipc/) にある。

## 1. トランスポート

| 項目 | 値 |
|---|---|
| ソケット | Unix ドメインソケット（`SOCK_STREAM`）1 本。1 接続でリクエスト・購読・予約を多重化する |
| 権限 | 親ディレクトリ `0700`、ソケット `0600`。同じディレクトリの `ipc.lock` を `flock` で保持する |
| パス長 | `sun_path` の上限 104 バイト（NUL 含む）。超過時は起動エラーで終了する |
| 同時接続 | 最大 64 |

ソケットパスはサーバー・クライアントとも次の順で決定する（[path.rs](../crates/meguri-ipc/src/path.rs)）。

1. `--socket <path>`（`meguriwm run` / `meguriwm msg`）
2. 環境変数 `MEGURIWM_SOCKET`（空でないとき）
3. `confstr(_CS_DARWIN_USER_TEMP_DIR)/meguriwm/ipc.sock`
4. 3 を取得できない場合は `/tmp/meguriwm-<uid>/ipc.sock`

`hl.exec_cmd` で起動した子プロセスには環境変数 `MEGURIWM_SOCKET` が渡される。

### クライアント

- Rust: `meguri_ipc::Client`（`crates/meguri-ipc`）
- CLI: `meguriwm msg [--socket PATH] [--raw] [--timeout-ms MS] <command>`。応答を JSON で出力する。`--timeout-ms` の既定は 5000（0 で無期限）

| `meguriwm msg` | 送信する `op` |
|---|---|
| `hello` | `hello` |
| `state` / `monitors` / `workspaces` / `windows` / `focused` / `reserves` | `query.*` |
| `dispatch <name> [--args JSON] [--wait]` | `dispatch` |
| `subscribe [PATTERN...] [--initial-state] [--count N]` | `subscribe`（既定パターン `*`） |
| `reserve --key K [--monitor UUID\|*] [--anchor visible\|bounds] [--top/--right/--bottom/--left N] [--linger-ms MS] [--hold]` | `reserve.set` |
| `clear-reserve [--key K]` | `reserve.clear`（自接続の予約のみ） |

## 2. ワイヤープロトコル

1 メッセージは `\n` で終わる 1 行の UTF-8 JSON（NDJSON）である。1 行の上限は 1 MiB（`MAX_LINE_BYTES`）で、不正な UTF-8 や上限超過時はエラーを返して切断する。

### リクエスト

```json
{"id": 1, "op": "query.state"}
{"id": 2, "op": "dispatch", "name": "focus", "args": {"workspace": "2"}}
```

- `id`: 整数または文字列。応答にそのまま返る。
- `op`: セクション 3 のいずれか。残りのフィールドは `op` ごとの引数であり、同じ階層に置く。
- 同一接続内の応答は、リクエストの受信順に返る。
- 接続ごとのレート上限は毎秒 120 件、バースト 32 件である。

### レスポンス

```json
{"id": 1, "ok": true, "data": { ... }}
{"id": 2, "ok": false, "error": {"code": "invalid_args", "message": "..."}}
```

`id` を読み取れなかったリクエストへの応答では `"id": null` となる。

### エラーコード

| `code` | 意味 |
|---|---|
| `invalid_json` | JSON として解析できない、オブジェクトでない、`id` / `op` がない、1 MiB 超過 |
| `unknown_op` | 未知の `op` |
| `invalid_args` | 引数の不足・型不一致・長さ上限超過、予約値の負数・非有限値 |
| `not_found` | 指定した `id` / `monitor` / `submap` が存在しない |
| `unavailable` | 現在の状態では利用できない操作またはセレクタ |
| `unsupported_protocol` | `hello` の `protocol` が一致しない |
| `starting` | 起動処理中 |
| `rate_limited` | レート上限超過 |
| `timeout` | コアまたは設定スレッドが 250ms 以内に応答しない |
| `shutting_down` | 終了処理中 |

### イベントバッチ

サーバーから配信される `id` のない行である。コアの 1 バッチで発生したイベントを 1 行にまとめる（1 MiB を超える場合は複数行に分割する）。

```json
{"seq_from": 1042, "seq_to": 1043, "events": [
  {"seq": 1042, "event": "workspace.active", "data": {"workspace": "2", "monitor": "37D8832A-..."}},
  {"seq": 1043, "event": "window.active", "data": {"window": { ... }, "reason": 0}}
]}
```

`ok` を持つ行はレスポンス、`seq_from` と `events` を持つ行はイベントバッチである。

## 3. オペレーション（v1）

| `op` | 引数 | `data` |
|---|---|---|
| `hello` | `protocol`（必須、`1`）, `client?`, `version?` | `{ protocol, instance, meguriwm_version, pid, ready, capabilities }` |
| `query.state` | なし | `{ ready, seq, monitors, workspaces, windows, focused_window, focused_monitor, frontmost_app, submap }` |
| `query.monitors` | なし | `{ ready, seq, monitors }` |
| `query.workspaces` | なし | `{ ready, seq, workspaces }` |
| `query.windows` | なし | `{ ready, seq, windows }` |
| `query.focused` | なし | `{ ready, seq, window, monitor, workspace, frontmost_app, submap }` |
| `query.reserves` | なし | `{ reserves: [{ client_id, pid, client, key, entries }] }` |
| `dispatch` | `name`, `args?`（既定 `{}`）, `wait?`（既定 `false`） | `{ queued: true }` または `{ effect, seq }` |
| `subscribe` | `events`, `initial_state?` | `{ ready, seq, state? }` |
| `unsubscribe` | `events?`（省略で全解除） | `{}` |
| `reserve.set` | `key`, `linger_ms?`（0〜3000）, `entries` | `{}` |
| `reserve.clear` | `key?`（省略で接続の全予約） | `{}` |

- `hello`: `instance` は起動ごとに生成されるランダム識別子である。値が変わったら `seq` の基準をリセットし、予約を再送する。`ready` は初回同期と初回配置が完了しているかを表す。`capabilities` は `["query", "dispatch", "subscribe", "reserve"]`。
- `seq` は起動中に単調増加する 64 ビット連番である。`query.*` の `seq` は、その状態に反映済みの最後のイベント番号を表す。
- コアを経由する `dispatch` の直後に同一接続で送った `query.*` には、その結果が反映される。

### データ型

座標はグローバル左上原点のポイント単位（`f64`）である。`Rect` は `{x, y, w, h}`、`Insets` は `{top, right, bottom, left}`。ワークスペース識別子は文字列（`"1"`〜`"10"`、`"special:<name>"`）、モニタは UUID 文字列で表す。

| 型 | フィールド |
|---|---|
| Monitor | `uuid`, `display_id`, `index`, `name`, `primary`, `bounds`, `visible`, `effective_visible`, `os_reserved`, `ipc_reserved`, `clamped`, `scale`, `current_space`, `fullscreen_space`, `focused`, `shown`, `special`, `numbers` |
| Workspace | `id`, `kind`（`number` / `special`）, `number`, `name`, `monitor`, `shown`, `focused`, `window_count`, `last_window`, `tiled_layout`（`dwindle` / `scrolling`）, `group_count` |
| Window | `id`, `pid`, `class`, `title`, `frame`, `workspace`, `monitor`, `floating`, `pinned`, `mapped`, `offscreen`, `fullscreen`, `focused`, `layout?`, `group?` |
| Window.layout | `name`, `column?`（`{ index, width, windows }`）, `index_in_column?`。タイルのみ。`column` / `index_in_column` は Scrolling のみ |
| Window.group | `id`, `locked`, `denied`, `current`, `members` |
| FrontmostApp | `pid`, `bundle_id`, `name`, `managed` |

- `os_reserved` は `bounds` と `visible` の差、`ipc_reserved` は予約反映後の `bounds` 端からの距離である。`clamped` は配置時に予約が切り詰められたことを示す。
- `offscreen` は表示中の Scrolling ワークスペースで画面外の列にあることを示す（`mapped` とは独立）。そのウィンドウの `frame` はテープ上の論理位置である。
- 古いサーバーが省略するフィールドは既定値として解釈する（`tiled_layout` は `"dwindle"`、`offscreen` は `false`、`group_count` は `0`）。

### `dispatch`

`wait: true` ではコアがバッチ処理を完了してから `{ effect, seq }` を返す。`effect` は `none` / `focus` / `relayout` / `switched` / `focus_and_relayout` のいずれかである。`reload_config` と `notify` は `wait: true` でも待機せず `{ effect: "none", seq }` を返す。`submap` は設定スレッドが適用した時点で返る。

| `name` | `args` | 動作 |
|---|---|---|
| `focus` | `{ direction }` / `{ workspace, on_current_monitor? }` / `{ monitor }`（いずれか 1 つ） | フォーカス移動・ワークスペース切替 |
| `window.focus_id` | `{ id }` | 指定ウィンドウへフォーカス。非表示ワークスペースなら切り替える |
| `window.move` | `{ direction, group_aware? }` / `{ workspace, follow? }` / `{ monitor, follow? }` / `{ into_group }` / `{ into_or_create_group }` / `{ out_of_group: true\|direction }` | ウィンドウ移動、グループへの出し入れ |
| `window.swap` | `{ direction }` | 隣接タイルと入れ替え |
| `window.float` / `window.pin` | `{ action?: "toggle"\|"on"\|"off" }` | 浮動・ピン留め |
| `window.resize` | `{ x, y, relative: true }` | リサイズ |
| `window.deny_from_group` | `{ action?: "toggle"\|"on"\|"off"\|"set"\|"unset" }` | グループへの新規参加を拒否 |
| `group.toggle` / `group.next` / `group.prev` | `{}` | グループ化・解除、表示メンバー切替 |
| `group.active` | `{ index }`（整数、1 始まり、0 以下は末尾） | `index` 番目を表示 |
| `group.move_window` | `{ forward?: bool }`（既定 `true`） | 表示中メンバーのタブ位置を移動 |
| `group.lock` / `group.lock_active` | `{ all?, action?: "toggle"\|"lock"\|"unlock"\|"on"\|"off" }`（`all` は `group.lock` のみ） | グループのロック |
| `layout` | `{ msg }`（256 バイトまで） | Dwindle / Scrolling のレイアウトメッセージ（詳細は [architecture.md](architecture.md) と `skills/meguriwm/`）。対象外のレイアウトでは `effect: "none"`、master / monocle は `unavailable` |
| `set_scrolling_offset` | `{ offset }`（有限値） | フォーカス中モニタの前面 Scrolling ワークスペースのカメラ位置を設定 |
| `workspace.move` | `{ workspace?, monitor }` | ワークスペースを別モニタへ移動 |
| `workspace.swap_monitors` | `{ monitor1, monitor2 }` | モニタ間でワークスペースを入れ替え |
| `workspace.toggle_special` | `{ name? }` | スペシャルワークスペースの開閉 |
| `submap` | `{ name }`（`""` / `"reset"` で解除） | サブマップ切替。存在しない名前は `not_found` |
| `reload_config` | `{}` | 設定リロード。結果は `config.reloaded` で通知される |
| `notify` | `{ text, color?, duration_ms?, icon? }`（`text` 4096 バイト、`duration_ms` 60000 まで） | HUD 通知 |

`window.*` / `group.*` / `layout` は任意の `id`（ウィンドウ ID）を受け取り、省略時はフォーカス中のウィンドウを対象とする。

### `reserve.set` / `reserve.clear`

```json
{"id": 20, "op": "reserve.set", "key": "top-bar", "linger_ms": 500, "entries": [
  {"monitor": "37D8832A-...", "anchor": "visible", "insets": {"top": 36.0, "right": 0, "bottom": 0, "left": 0}}
]}
```

- 予約は接続と `key` の組に属する。同一接続・同一 `key` の `reserve.set` は既存分を全置換し、`entries: []` は解除と同義である。
- `monitor`: UUID または `"*"`（全モニタ）。未接続の UUID も保持され、接続時に適用される。
- `anchor`（既定 `visible`）: `visible` は OS の `visible` 端から、`bounds` はディスプレイ端から `insets` を取る。
- 辺ごとに全予約の `bounds` 端からの距離の最大値を取り、OS 由来の余白より小さければ OS 側を採用する。残る領域が幅 200pt・高さ 120pt を下回る場合は配置時に切り詰め、`clamped: true` とする。
- 接続が切断されると予約は解除される。ただし `linger_ms > 0` なら、猶予時間内に同一 `key` で再登録されれば解除しない。

## 4. イベントと購読

### 購読

```json
{"id": 10, "op": "subscribe", "events": ["workspace.*", "window.active", "monitor.*"], "initial_state": true}
{"id": 11, "op": "unsubscribe"}
```

- パターンは `*`、`<prefix>.*`、イベント名のいずれかで、接続あたり最大 64 件。`subscribe` を重ねると追加され、`unsubscribe` の `events` で個別に解除する。
- システムイベント（`state.reset`, `ipc.resync`, `wm.shutdown`）はフィルタに関係なく配信される。
- `initial_state: true` 指定時、応答の `state` は `query.state` と同形式になる。応答以降は `seq` がそれより大きいコアイベントのみ届く。
- `ready: false` の状態で購読した場合、初回同期の完了時に `state.reset` が届く。
- 送信キュー（256 件または 1 MiB）が溢れると、未送信イベントを破棄して `ipc.resync` 1 件に置き換える。書き込みが 5 秒間進まない接続は切断する。`window.title` は同一ウィンドウの未送信分を最新値で上書きする。

### `seq`

- コアイベントの `seq` は狭義単調増加する。フィルタで除外されるイベントがあるため、`seq` の飛び自体は欠落を意味しない。欠落時は `ipc.resync` が届く。
- コア外のイベント（`keybinds.submap`, `config.reloaded`, `ipc.resync`, `wm.shutdown`）には直前のコア `seq` が付くため、直前のイベントと同じ値になりうる。

### イベント一覧

イベントは差分ではなく最新の状態値を運ぶ。

| `event` | `data` | 発生条件 |
|---|---|---|
| `monitor.added` | `{ monitor: Monitor }` | ディスプレイ接続 |
| `monitor.removed` | `{ monitor: Monitor }` | ディスプレイ切断 |
| `monitor.focused` | `{ monitor: UUID }` | フォーカス中モニタの変化 |
| `monitor.changed` | `{ monitor: Monitor }` | `bounds` / `visible` / `effective_visible` / `scale` / `current_space` / `fullscreen_space` の変化 |
| `workspace.active` | `{ workspace, monitor }` | モニタの表示ワークスペースの変化 |
| `workspace.special_active` | `{ workspace \| null, monitor }` | スペシャルワークスペースの開閉（閉じると `null`） |
| `workspace.changed` | `{ workspaces: [Workspace] }` | ワークスペース集合または `window_count` の変化 |
| `window.open` | `{ window: Window }` | 管理開始 |
| `window.close` | `{ window: Window }` | 管理終了 |
| `window.active` | `{ window: Window \| null, reason }` | フォーカス中ウィンドウの変化 |
| `window.title` | `{ id, title }` | タイトル変化 |
| `window.move_to_workspace` | `{ id, workspace, monitor }` | ワークスペース間の移動 |
| `window.minimize` | `{ id, minimized }` | 最小化・復帰 |
| `window.float` | `{ id, floating }` | 浮動切替 |
| `window.pin` | `{ id, pinned }` | ピン留め切替 |
| `window.fullscreen` | `{ id, fullscreen, monitor }` | フルスクリーン切替 |
| `app.active` | `{ app: FrontmostApp \| null }` | 前面アプリの変化（管理外アプリを含む） |
| `keybinds.submap` | `{ name }` | サブマップ切替（通常時は `""`） |
| `config.reloaded` | `{ ok, errors }` | 設定リロード完了。`ok` は成功し、組み込み設定へのフォールバックがなく、`errors` が空のときのみ `true` |
| `state.reset` | `query.state` と同形式 | 初回同期完了 |
| `ipc.resync` | `{ reason, seq }` | イベント欠落。`query.state` で再取得する |
| `wm.shutdown` | `{}` | 終了（ベストエフォート。切断はソケット EOF で判定する） |

### バッチ内の順序

1 バッチ内のイベントは次の順に並ぶ。

1. `monitor.changed` → `monitor.removed` → `monitor.added` → `monitor.focused`
2. `workspace.active` / `workspace.special_active`
3. `window.title`, `window.move_to_workspace`, `window.minimize`, `window.float`, `window.pin`, `window.fullscreen`
4. `window.close` → `window.open`
5. `workspace.changed` → `app.active` → `window.active`
