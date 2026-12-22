# meguribar リファレンス

`meguribar` は MeguriWM と連携する独立バイナリのステータスバーであり、Lua 5.5 で設定する。対象環境は macOS 26 / Apple Silicon である。

- WM 連携プロトコル: [ipc.md](ipc.md)

## 構成

| 層 | 実装 | ソース |
|---|---|---|
| ウィンドウ | ディスプレイごとに 1 枚の `NSPanel`（`Borderless \| NonactivatingPanel`、key / main にならない） | `window/` |
| レイアウト | `taffy` 0.15（Flexbox）。テキスト計測は CoreText | `layout/` |
| 描画 | `NSGlassEffectView` / `NSVisualEffectView` を背面、`CALayer` ツリーを前面に配置する | `render/` |
| 設定 | `mlua`（Lua 5.5）。専用スレッド `meguribar-lua` | `lua/` |
| WM 連携 | `meguri-ipc` クライアント | `wm/` |
| システム情報 | ネイティブプロバイダと `bar.exec` | `providers/` |

- 使用する API は公開の AppKit / CoreText / CoreGraphics / IOKit / CoreAudio と MeguriWM IPC のみである。SIP の無効化、アクセシビリティ権限、画面収録権限は不要である。
- メインスレッドはパネル、レイアウト、描画、マウス入力のみを扱う。Lua の評価は `meguribar-lua` スレッドで実行し、関数を含まないスナップショット（`BarSnapshot`）をメインスレッドへ渡す。
- MeguriWM が未起動でもバーは単体で起動する。切断時は再接続を試み続け、`meguriwm` の起動時に接続する。

### 配置と予約領域

| キー | 値（既定は太字） | 意味 |
|---|---|---|
| `position` | **`"top"`** / `"bottom"` | 配置する画面端 |
| `anchor` | **`"visible"`** / `"screen"` | `visible` は `NSScreen.visibleFrame`（メニューバーの下、Dock の上）、`screen` は `NSScreen.frame` の端を基準にする |
| `level` | **`"below_menubar"`**（23）/ `"status"`（25） | ウィンドウレベル。`status` は標準メニューバーの上に重なる |
| `reserve` | **`true`** | MeguriWM へ `reserve.set` を送り、タイル領域からバーの領域を除外させる |
| `linger_ms` | **`500`** | バーが切断されてから予約を解除するまでの猶予（ms） |
| `hide_in_fullscreen` | **`true`** | `false` のときのみ `FullScreenAuxiliary` を付与し、フルスクリーンでも表示する |
| `fade_on_menubar_hover` | **`false`** | カーソルが画面最上端に入った際、バーを一時的に非表示にする |

予約値は画面構成が変わるたびに再計算し、前回送信値と異なるときだけ全モニタ分を一括送信する。パネルはディスプレイ UUID で照合し、取り外されたディスプレイのパネルは破棄する。

### ノッチ

ノッチの位置は `NSScreen.auxiliaryTopLeftArea` / `auxiliaryTopRightArea` と `safeAreaInsets.top` から算出する。`position = "top"` かつパネルがノッチと縦方向に重なるときだけ `notch_mode` が適用される。

| `notch_mode` | 動作 |
|---|---|
| **`"split"`** | 全幅パネルにノッチ幅のスペーサーを入れ、`left` / `right` スロットを左右に振り分ける。`center` の配置先は `notch_center`（**`"hide"`** / `"left"` / `"right"`）で決める |
| `"below"` | ノッチの下に全幅のバーを配置する |
| `"ignore"` | ノッチを無視して全幅で配置する |

自由配置のレイアウトでは、`bar.notch()` をノッチの位置に置くか、`monitor.notch`（`{ x, width, height }`）を参照する。

## Lua 設定モデル

### 設定ファイル

次の順に探索し、最初に見つかったものを使用する。

1. `--config <file>`（ファイルがなければ起動エラー）
2. 環境変数 `MEGURIBAR_CONFIG`（ファイルがなければ起動エラー）
3. `$XDG_CONFIG_HOME/meguribar/meguribar.lua`（`XDG_CONFIG_HOME` が絶対パスのとき）
4. `~/.config/meguribar/meguribar.lua`
5. 組み込みの既定設定（`crates/meguribar/src/lua/default.lua`）

- 設定ファイルおよび `require` したファイルを監視し、保存時にリロードする。新しい Lua ステートでの読み込みと初回評価がすべて成功したときのみ現ステートと差し替え、失敗時は現ステートを維持してエラーを出力する。
- ステート差し替え時は、旧ステートのタイマー、実行中の `bar.exec`、購読されなくなったプロバイダを停止する。
- `meguribar config check` は副作用を起こさずに設定を読み込み、全ウィジェットを 1 回ずつ評価する。
- `meguribar service install|uninstall|start|stop|restart|status` で launchd エージェント（`~/Library/LaunchAgents/com.heisannn.meguribar.plist`）を管理する。ログは `~/Library/Logs/meguribar/meguribar.log` に出力される。

### 実行制限

- `render`、イベントハンドラ、タイマー、`bar.exec` コールバック、`bar.layout` の 1 回あたりの実行上限は 50ms、設定ファイル本体の読み込み上限は 1 秒である。いずれも 10,000 命令ごとに経過時刻を判定する。
- ウィジェットがエラーまたはタイムアウトを起こした場合、そのウィジェットのみ直前の表示を維持する。5 回連続で失敗したウィジェットは次回リロードまで停止する。
- C 関数の実行中は制限が効かないため、`io.popen` などのブロッキング処理は使わず `bar.exec` を使用する。

### API

| API | 説明 |
|---|---|
| `bar.config(t)` | バー全体を設定する。指定可能なキーは配置表および次表のとおり。未知のキーは警告する |
| `bar.widget(spec)` | ウィジェットを定義する。`subscribe`（イベントパターンの配列）、`per_monitor`（既定 `true`）、`init`（テーブルまたは関数）、`render(ctx)` を持つ。設定の読み込み中のみ呼び出せる |
| `bar.layout(fn)` | `fn(monitor)` が `{ left, center, right }` または単一ノードを返す。設定の読み込み時とディスプレイ構成の変化時のみ呼ばれる |
| `bar.row` / `bar.col`（`bar.column`）/ `bar.box` / `bar.spacer` / `bar.notch` | コンテナと配置用のノード |
| `bar.text(s, opts)` / `bar.icon(src, opts)` | テキストとアイコン。アイコンは `sf:<name>`、`app:<bundle-id>`、`app:<pid>`、`file:<path>` |
| `bar.timer(ms, fn)` | `ms` ごとに `fn` を呼ぶ（最短 10ms）。戻り値の `:cancel()` で停止する |
| `bar.emit(name, data)` | イベントをキューに積み、現在のバッチ完了後に配信する |
| `bar.exec(cmd, opts, fn)` | シェルコマンドを非同期実行する（後述） |
| `bar.format_time(unix, pattern)` | `NSDateFormatter` の書式に従い、現在のロケールとタイムゾーンで整形する |
| `wm.dispatch(name, args)` / `wm.notify(title, body)` / `wm.connected()` | MeguriWM の操作、通知、接続状態 |
| `wm.on(pattern, fn)` | WM イベントのリスナーを登録する。戻り値の `:off()` で解除する |
| `sys.audio.toggle_mute()` / `sys.audio.step(delta)` / `sys.audio.set(percent)` | 既定の出力デバイスの音量を操作する |

`render(ctx)` の `ctx` は `monitor`、`wm`（`focused_window`、`workspaces_on(uuid)` など）、`sys`、`state`、`set(key, val)`、`refresh()` を持つ。`bar.widget` が返すハンドルにも `:set(key, val)` と `:refresh()` がある。

ノードのオプションは、Flexbox（`direction`、`gap`、`padding`、`margin`、`width`、`min_width`、`max_width`、`flex_grow`、`flex_shrink`、`align_items`、`justify_content`、`overflow`、`priority`）、外観（`bg`、`gradient`、`border_color`、`border_width`、`radius`、`opacity`、`color`、`hover_style`、`transition`、`backdrop = "glass" | "blur"`）、テキスト（`font`、`weight`、`size`、`tabular`、`ellipsis`）、入力（`on_click`、`on_right_click`、`on_middle_click`、`on_hover`、`on_scroll`）からなる。ハンドラの照合キーには `id` を使う。

### `bar.config` のキー

「配置と予約領域」のキーに加え、次を指定できる。

| キー | 既定 | 意味 |
|---|---|---|
| `height` | `32` | バーの高さ（pt） |
| `margin` | `{ top = 4, left = 8, right = 8, bottom = 0 }` | 画面端からの余白 |
| `glass_spacing` | `8` | `NSGlassEffectContainerView` で隣接する Glass が融合する距離（pt） |
| `font` | `SF Pro Text` | 既定のフォント（`family`、`size`、`weight`、`italic`、`tabular`、`letter_spacing`） |
| `env` | `{}` | `bar.exec` の子プロセスに追加する環境変数 |
| `scroll_threshold` | `20` | スクロール 1 ステップに必要な移動量（pt） |
| `scroll_momentum` | `false` | 慣性スクロールもステップとして数えるか |
| `intervals` | `{ cpu = 2000, memory = 2000, gpu = 2000, disk = 10000, network = 2000 }` | ポーリング系プロバイダの取得間隔（ms、250〜3,600,000 に丸める） |

### 最小例

```lua
bar.config({ height = 32, notch_mode = "split" })

local clock = bar.widget({
  per_monitor = false,
  subscribe = { "sys.clock.minute" },
  render = function(ctx)
    return bar.text(bar.format_time(ctx.sys.clock.unix, "E M/d HH:mm"), { tabular = true })
  end,
})

local volume = bar.widget({
  per_monitor = false,
  subscribe = { "sys.audio" },
  render = function(ctx)
    local a = ctx.sys.audio
    return bar.row({
      gap = 4,
      on_click = function() sys.audio.toggle_mute() end,
      on_scroll = function(ev) if a.settable then sys.audio.step(ev.steps * 5) end end,
      bar.icon(a.muted and "sf:speaker.slash.fill" or "sf:speaker.wave.2.fill", { size = 13 }),
      bar.text(a.percent and string.format("%d%%", a.percent) or "--"),
    })
  end,
})

bar.layout(function(monitor)
  return { right = bar.row({ gap = 8, backdrop = "glass", radius = 12, volume, clock }) }
end)
```

## ネイティブプロバイダと `bar.exec`

各プロバイダは、いずれかのウィジェットの `subscribe` に一致している間だけ稼働し、購読者がなくなると停止する。パターンの `*` は任意の文字列、`?` は任意の 1 文字に一致する。ワイルドカードのないパターンは配下のイベントにも一致する（`sys.clock` は `sys.clock.minute` を含む）。`sys` や `sys.*` を購読すると、ポーリング系を含め全プロバイダが稼働する。

| イベント | `ctx.sys` の値 | 取得方法 | 更新 |
|---|---|---|---|
| `sys.clock.second` / `sys.clock.minute` | `clock = { unix, year, month, day, hour, minute, second, weekday }` | `DispatchWallTime` で秒・分の境界に発火する。スリープ復帰、時刻やタイムゾーンの変更時に再発火する | 境界タイマー |
| `sys.battery` | `battery = { percent, charging, plugged_in, time_remaining_min, low_power_mode }`、`low_power_mode` | IOKit の電源通知。バッテリー非搭載の Mac では `battery = nil` | イベント |
| `sys.audio` | `audio = { percent, muted, settable, device_name }` | CoreAudio。既定の出力デバイス変化に追従する。音量変更非対応のデバイスでは `percent = nil`、`settable = false` | イベント |
| `sys.frontmost_app` | `frontmost_app = { pid, bundle_id, name }` | `NSWorkspace` の通知センター | イベント |
| `sys.cpu` | `cpu = { percent, user, system, idle, cores }` | `host_statistics(HOST_CPU_LOAD_INFO)` のティック差分。`percent = user + system`。初回算出まで `nil` | 既定 2 秒 |
| `sys.memory` | `memory = { total, used, app, wired, compressed, cached, free, percent, swap_total, swap_used, pressure }` | `host_statistics64(HOST_VM_INFO64)` と sysctl。`used = app + wired + compressed`、`pressure` は `"normal"` / `"warn"` / `"critical"` | 既定 2 秒 |
| `sys.disk` | `disk = { total, used, free, percent }` | `/` の `statfs`。`df` と同じ値 | 既定 10 秒 |
| `sys.gpu` | `gpu = { percent, renderer, tiler, memory_used, memory_allocated }` | `IOAccelerator` の `PerformanceStatistics`。統計を公開する GPU がなければ `nil` | 既定 2 秒 |
| `sys.network` | `network = { interface, up, down, sent, received }` | 既定経路のインターフェースのみを ifmib の 64 ビットカウンタで計測する。`up` / `down` は前回からの秒間バイト数、`sent` / `received` は累計バイト数。初回算出まで、および既定経路がない間は `nil` | 既定 2 秒 |

- 容量・通信量の単位はバイト、`percent` は 0〜100 である。
- ポーリング系プロバイダは、前回値から変化があったときのみイベントを発火する。`intervals` を変更すると、稼働中のスレッドを止めずに新しい間隔へ即時切り替わる。
- `wm.*` イベントは MeguriWM の IPC から届く。切断中は `wm.connected()` が `false` を返し、直前の状態を維持する。

### `bar.exec`

```lua
bar.exec("git status --short", {
  key = "git",
  timeout_ms = 3000,
  dedupe = "coalesce",
}, function(res)
  -- res = { ok, code, stdout, stderr, timed_out }
  widget:set("status", res.stdout)
end)
```

| 項目 | 値 |
|---|---|
| `timeout_ms` | 既定 30,000 |
| `dedupe` | 同一 `key` の実行中に再度呼ばれたとき: `"drop"`（新規要求を破棄）、`"restart"`（実行中のプロセスを停止）、`"coalesce"`（既定。待機要求を最新の 1 件に集約し、実行中の完了後に起動） |
| 出力上限 | 標準出力・標準エラーそれぞれ 64 KiB |
| 同時実行数 | 16 |
| 環境変数 | `bar.config({ env = ... })` の値を追加する |

- `posix_spawn` で起動し、`kqueue` で終了と出力を待機する。親プロセスの FD は子プロセスへ継承させない。
- 子プロセスは独立したプロセスグループで動作する。タイムアウトや設定リロード時は、グループ全体へ `SIGTERM` を送り、200ms 後に `SIGKILL` を送る。
