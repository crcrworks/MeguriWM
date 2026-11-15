# 状態の問い合わせ、オブジェクト、カスタムレイアウト、通知

親の文書: [Hyprland の Lua 設定（調査）](../hyprland-lua-config.md)。対象の版はそちらに書いた。

対象は Hyprland `0767f6347`（2026-11-13）と wiki `3d598ab`（2026-11-13）である。パスは Hyprland リポジトリからの相対パスである。Lua は 5.5 を使う（`CMakeLists.txt:294`）。

## 共通の前提

### エラーの 2 種類

Lua バインディングのエラーには 2 種類ある。区別しないと「見つからないときの返り値」を正しく再現できない。

| 種類 | 発生源 | 挙動 | 根拠 |
| --- | --- | --- | --- |
| 報告のみのエラー（以下「報告エラー」） | `Internal::configError` | Lua エラーを投げない。呼び出し位置 `file:line:` を前に付けて報告し、C 関数は 0 個の値を返す。代入先は `nil` になる | `src/config/lua/bindings/LuaBindingsInternal.cpp:493-498` |
| Lua エラー | `luaL_checkudata`、`luaL_checktype`、`luaL_checkstring`、`luaL_checknumber` | 通常の Lua エラーを投げる。`pcall` で捕まえられる | 各所 |

報告エラーの出先は状況で変わる。

| 状況 | 出先 | 根拠 |
| --- | --- | --- |
| 設定の読み込み中 | `m_errors` に溜め、読み込み後にエラー表示へ出す | `src/config/lua/ConfigManager.cpp:829-833` |
| `hyprctl eval` などの評価中 | 評価結果のエラーとして返す | `src/config/lua/ConfigManager.cpp:835-838` |
| 実行時（キーバインド、イベント、タイマー、レイアウト） | 組み込み通知 `"Runtime error in lua:\n<msg>"` を 5000 ms、`ICON_WARNING` で出す | `src/config/lua/ConfigManager.cpp:840-841` |

関数が途中で報告エラーを出しても、そのまま処理を続けるものがある（例: `hl.notification.create` の `text` 欠落）。以下の表では個別に書く。

### セレクタとオブジェクトの受け付け

問い合わせ関数は 3 つの共通関数で引数を解決する。セレクタの文法は [binds.md](binds.md) にある。ここでは型ごとの受け付けだけを書く。

| 共通関数 | `nil` | オブジェクト | 文字列・数値 | その他の型 | 根拠 |
| --- | --- | --- | --- | --- | --- |
| `windowFromLuaSelectorOrObject` | `nullptr` | `HL.Window` を `lock()`。期限切れなら `nullptr` | `Desktop::viewState()->query().selector(str).runWindow()`。最初に一致した mapped ウィンドウ | 報告エラー「expected a window object or selector」、`nullptr` | `src/config/lua/bindings/LuaBindingsInternal.cpp:112-126` |
| `workspaceFromLuaSelectorOrObject` | `nullptr` | `HL.Workspace` を `lock()`。期限切れなら `nullptr` | `resolver()->getWorkspaceTargetFromString(str)` で解決し、既存のワークスペースを `find` する。作らない | 報告エラー、`nullptr` | `src/config/lua/bindings/LuaBindingsInternal.cpp:82-110` |
| `monitorFromLuaSelectorOrObject` | `nullptr` | `HL.Monitor` を `lock()` | `monitorState()->query().relativeTo(focused).configString(str)` | 報告エラー、`nullptr` | `src/config/lua/bindings/LuaBindingsInternal.cpp:66-80` |

- 数値は `argStr` で整数の文字列にする。小数は切り捨てる（`(long long)lua_tonumber`）（`src/config/lua/bindings/LuaBindingsInternal.cpp:21-28`）。
- 引数そのものを省略した場合（`LUA_TNONE`）は `lua_isnil` が偽になる。よって `hl.get_window()` は報告エラーを出して `nil` を返す（`src/config/lua/bindings/LuaBindingsInternal.cpp:115-125`）。
- ウィンドウの文字列セレクタは mapped のウィンドウだけを対象にする。`active` は焦点ウィンドウを返す。`floating` / `tiled` は焦点ウィンドウと同じワークスペースの最初の該当ウィンドウを返す（`src/desktop/state/ViewQuery.cpp:96-228`）。
- モニタの文字列セレクタは `current`、方向（`l`/`r`/`u`/`d`）、`+N`/`-N`、数値 ID、名前や `desc:` を受け付ける（`src/state/MonitorQueryCore.cpp:196-262`）。数値 ID は「ID < 有効モニタ数」のときだけ効く（`src/state/MonitorQueryCore.cpp:239-249`）。探索対象は有効でミラーでないモニタだけである（`src/state/MonitorQuery.cpp:109-111`、`src/state/MonitorState.cpp:35-43`）。

## 問い合わせ関数

### 一覧

「見つからない」は対象が存在しない場合である。型違いの引数は別に書く。

| 関数 | 引数 | 返り値 | 見つからないとき | 並び順・選び方 | 根拠 |
| --- | --- | --- | --- | --- | --- |
| `hl.get_active_window()` | なし | `HL.Window` | `nil` | 焦点ウィンドウ（`focusState()->window()`） | `src/config/lua/bindings/LuaBindingsQuery.cpp:132-141` |
| `hl.get_window(sel)` | ウィンドウのセレクタ文字列・数値・`HL.Window` | `HL.Window` | `nil`。型違いは報告エラーと `nil` | `windows()` 順で最初に一致したもの | `src/config/lua/bindings/LuaBindingsQuery.cpp:143-152` |
| `hl.get_windows(filter?)` | なし、`nil`、またはフィルタ表 | `HL.Window[]` | 空テーブル。表でない引数は報告エラーと `nil` | `windows()` 順 | `src/config/lua/bindings/LuaBindingsQuery.cpp:117-130` |
| `hl.get_last_window()` | なし | `HL.Window` | `nil` | 焦点履歴を新しい方から走査し、焦点ウィンドウでない最初の mapped ウィンドウ | `src/config/lua/bindings/LuaBindingsQuery.cpp:359-377` |
| `hl.get_urgent_window()` | なし | `HL.Window` | `nil` | `windows()` 順で最初の、mapped かつ urgent ヒントを持つウィンドウ | `src/config/lua/bindings/LuaBindingsQuery.cpp:154-163`、`src/desktop/state/ViewQuery.cpp:230-239` |
| `hl.get_workspace(sel)` | ワークスペースのセレクタ文字列・数値・`HL.Workspace` | `HL.Workspace` | `nil`。作成はしない | なし | `src/config/lua/bindings/LuaBindingsQuery.cpp:178-187` |
| `hl.get_workspaces()` | なし（引数は無視） | `HL.Workspace[]` | 空テーブル | 作成順。特殊ワークスペースを含む。全モニタ分 | `src/config/lua/bindings/LuaBindingsQuery.cpp:165-176`、`src/state/workspace/State.cpp:59` |
| `hl.get_workspace_windows(sel)` | ワークスペースのセレクタ・`HL.Workspace` | `HL.Window[]`（mapped のみ） | 空テーブル（下記の注） | `windows()` 順 | `src/config/lua/bindings/LuaBindingsQuery.cpp:437-446` |
| `hl.get_active_workspace(mon?)` | 省略・`nil` で焦点モニタ。モニタのセレクタ・`HL.Monitor` | `HL.Workspace` | `nil` | モニタの `m_activeWorkspace` | `src/config/lua/bindings/LuaBindingsQuery.cpp:189-198`、`110-115` |
| `hl.get_active_special_workspace(mon?)` | 同上 | `HL.Workspace` | `nil`（特殊ワークスペースが開いていない） | モニタの `m_activeSpecialWorkspace` | `src/config/lua/bindings/LuaBindingsQuery.cpp:200-209` |
| `hl.get_last_workspace(mon?)` | 同上 | `HL.Workspace` | `nil` | 引数なし: 全体の履歴で現ワークスペースの 1 つ前。引数あり: その 1 つ前以降で、そのモニタにあったもの | `src/config/lua/bindings/LuaBindingsQuery.cpp:379-402`、`src/desktop/history/WorkspaceHistoryTracker.cpp:69-105` |
| `hl.get_monitor(sel)` | モニタのセレクタ文字列・数値・`HL.Monitor` | `HL.Monitor` | `nil`。型違いは報告エラーと `nil` | なし | `src/config/lua/bindings/LuaBindingsQuery.cpp:275-284` |
| `hl.get_monitors(opts?)` | なし、`nil`、または `{ all = boolean }` | `HL.Monitor[]` | 空テーブル。表でない引数や `all` が真偽値でないと報告エラーと `nil` | 接続順。`all = true` で無効・ミラーのモニタも含む | `src/config/lua/bindings/LuaBindingsQuery.cpp:211-240`、`src/state/MonitorState.cpp:46-52` |
| `hl.get_active_monitor()` | なし | `HL.Monitor` | `nil` | 焦点モニタ | `src/config/lua/bindings/LuaBindingsQuery.cpp:286-295` |
| `hl.get_monitor_at(x, y)` / `hl.get_monitor_at({x=, y=})` | 数値 2 つ、または `x`・`y` を持つ表 | `HL.Monitor` | 点を含むモニタが無ければ最も近いモニタを返す。モニタが 1 つも無いときだけ `nil` | 有効モニタを順に見て、最初に点を含むもの | `src/config/lua/bindings/LuaBindingsQuery.cpp:297-330`、`src/state/MonitorQueryCore.cpp:99-131` |
| `hl.get_monitor_at_cursor()` | なし | `HL.Monitor` | 同上（最も近いモニタ） | カーソル位置で `get_monitor_at` と同じ | `src/config/lua/bindings/LuaBindingsQuery.cpp:332-341` |
| `hl.get_layers(filter?)` | なし、`nil`、または `{ monitor?, namespace? }` | `HL.LayerSurface[]` | 空テーブル。表でない引数は報告エラーと `nil` | モニタ順 → 層 0〜3（background → overlay）→ 層内の順。unmapped も含む。**Linux 固有** | `src/config/lua/bindings/LuaBindingsQuery.cpp:404-435` |
| `hl.get_devices()` | なし | `HL.Device[]` | 空テーブル | pointer → keyboard → tablet pad → tablet → tablet tool → touch → switch の順。**Linux 固有**（libinput・xkb） | `src/config/lua/bindings/LuaBindingsQuery.cpp:242-273` |
| `hl.get_cursor_pos()` | なし | `{ x = number, y = number }` | 入力マネージャが無いときだけ `nil` | グローバル論理座標の小数 | `src/config/lua/bindings/LuaBindingsQuery.cpp:343-357` |
| `hl.is_key_down(key)` | 整数（xkb キーコード）または文字列（keysym 名） | `boolean` | 無効なキーコード・未知の keysym は報告エラーと `nil`。それ以外の型も報告エラーと `nil` | 下記 | `src/config/lua/bindings/LuaBindingsToplevel.cpp:384-410` |
| `hl.get_current_submap()` | なし | `string` | サブマップ外は `""`（`"reset"` ではない） | なし | `src/config/lua/bindings/LuaBindingsQuery.cpp:448-451`、`src/config/shared/actions/ConfigActions.cpp:1748-1752` |
| `hl.get_loaded_plugins()` | なし | `{ name, author, version, description }[]`（すべて文字列） | 空テーブル | 読み込み順 | `src/config/lua/bindings/LuaBindingsToplevel.cpp:270-295`、`src/plugins/PluginSystem.cpp:256-261` |
| `hl.get_scrolling_offset()` | なし | `number` | 焦点モニタ・ワークスペース・scrolling レイアウトのいずれかが無いと `nil` | 下記 | `src/config/lua/bindings/LuaBindingsQuery.cpp:455-478` |
| `hl.set_scrolling_offset(n)` | 数値（数値文字列も可） | `boolean` | 対象が無いと `false`。数値でない・負・非有限は報告エラーと `false` | 下記 | `src/config/lua/bindings/LuaBindingsQuery.cpp:480-521` |

`windows()` 順の意味は次のとおりである。ウィンドウは作成時に末尾へ追加される（`src/desktop/state/WindowState.cpp:14-20`）。前面へ上げると末尾へ、背面へ下げると先頭へ回す（`src/desktop/state/WindowState.cpp:99-123`）。よって「先頭が最背面、末尾が最前面」の z 順に近い。hyprctl `clients` も同じ順である（`src/ipc/s1/Commands.cpp:569-590`）。

個別の注は次のとおりである。

- `hl.get_workspace_windows`: セレクタが解決できないと、ワークスペースが `nullptr` のウィンドウだけに一致する。mapped のウィンドウは通常ワークスペースを持つので、結果は空になる（`src/config/lua/bindings/LuaBindingsQuery.cpp:437-446`、`54-55`）。`HL.Workspace:get_windows()` は unmapped も含むので結果が異なる（`src/config/lua/objects/LuaWorkspace.cpp:50-67`）。
- `hl.get_last_window`: 履歴は「開いたウィンドウを先頭へ、焦点を得たウィンドウを末尾へ」積む（`src/desktop/history/WindowHistoryTracker.cpp:15-31`）。そのため一度も焦点を得ていないウィンドウも最後には候補になる。焦点ウィンドウ以外に mapped のウィンドウが無いときだけ `nil` になる。
- `hl.get_last_workspace`: 前のワークスペースが消えていれば、同じ識別子で作り直されたものを探す。無ければ `nil` である（`src/config/lua/bindings/LuaBindingsQuery.cpp:391-398`）。引数に焦点モニタを明示すると、モニタ限定の履歴に切り替わる。引数なしと結果が異なりうる（`src/config/lua/bindings/LuaBindingsQuery.cpp:389`）。
- `hl.get_monitor_at`: 表で渡すとき `x` と `y` の両方が数値でなければ報告エラーと `nil` である（`src/config/lua/bindings/LuaBindingsQuery.cpp:301-308`）。`{1, 2}` のような配列は受け付けない。`hl.get_cursor_pos()` の返り値はそのまま渡せる。
- `hl.get_monitors({ all = true })` は id が `-1` のモニタも返しうる。hyprctl `monitors all` はそれを出力しない（`src/ipc/s1/Commands.cpp:214`）。実際に差が出る場面は未確認である。
- `hl.get_layers` は unmapped のレイヤーも返す。hyprctl `layers` は unmapped を除く（`src/ipc/s1/Commands.cpp:787`）。
- `hl.is_key_down`:
  - 整数は xkb キーコード（evdev コード + 8）である。`xkb_keycode_is_legal_x11` か `_ext` に通らなければ報告エラーである（`src/config/lua/bindings/LuaBindingsToplevel.cpp:385-393`）。**Linux 固有**の番号体系である。
  - 文字列は `xkb_keysym_from_name(name, XKB_KEYSYM_NO_FLAGS)` で解決する。大文字小文字を区別する。`"Enter"` には「did you mean "Return"?」を添える（`src/config/lua/bindings/LuaBindingsToplevel.cpp:394-407`）。名前の体系は xkb（**Linux 固有**）である。
  - 判定はキーバインドマネージャが押下中として記録したキーで行う（`src/keybinds/InputState.cpp:89-95`）。記録する keysym は修飾キーなしの変換用 xkb 状態で引いた値である（`src/keybinds/Manager.cpp:207-232`、`851-891`）。よって Shift+a の押下中も `"a"` が真で、`"A"` は偽になる（ソースからの推定）。マウスボタンは keysym・キーコードが 0 なので問い合わせられない。
- `hl.get_scrolling_offset` / `hl.set_scrolling_offset`:
  - 対象は焦点モニタの `getCurrentWorkspace()` である。特殊ワークスペースが開いていればそちらを優先する（`src/output/Monitor.cpp:1614-1621`）。
  - タイル側アルゴリズムが `CScrollingAlgorithm` でなければ `nil` / `false` を返す（`src/config/lua/bindings/LuaBindingsQuery.cpp:470-474`）。
  - 値はテープの主軸方向のずれ（論理ピクセル）である（`src/layout/algorithm/tiled/scrolling/ScrollingAlgorithm.cpp:1714-1720`、`1869-1871`）。`set` は `moveTape(current - new)` で差分を動かす（`src/config/lua/bindings/LuaBindingsQuery.cpp:515-517`）。スクロール抑止中は動かない（`src/layout/algorithm/tiled/scrolling/ScrollTapeController.cpp:41-47`）が、それでも `true` を返す。上限のクランプの有無は未確認である。

### `hl.get_windows` のフィルタ

フィルタの各キーは AND で結ぶ。未知のキーは黙って無視する。`mapped` は既定で `true` である（`src/config/lua/bindings/LuaBindingsQuery.cpp:117-130`）。

| キー | 受け付ける値 | 照合方法 | 値が不正なとき | 根拠 |
| --- | --- | --- | --- | --- |
| `monitor` | モニタのセレクタ・`HL.Monitor` | `w->m_monitor` との同一性 | 解決できないと `nullptr` との比較になり、結果はほぼ空。表など型違いは報告エラー | `src/config/lua/bindings/LuaBindingsQuery.cpp:48-52`、`91` |
| `workspace` | ワークスペースのセレクタ・`HL.Workspace` | `w->m_workspace` との同一性 | 同上 | `src/config/lua/bindings/LuaBindingsQuery.cpp:54-55`、`92` |
| `floating` | 任意（`lua_toboolean` で判定） | `isFloating()` と一致 | `0` や `""` も真になる | `src/config/lua/bindings/LuaBindingsQuery.cpp:57-58`、`94-95`、`src/config/lua/bindings/LuaBindingsInternal.cpp:54-64` |
| `mapped` | 同上 | `mapped()` と一致。`false` で unmapped だけを返す。両方を一度に得る方法は無い | 同上 | `src/config/lua/bindings/LuaBindingsQuery.cpp:60-61`、`97-98` |
| `class` | 文字列（数値は文字列化） | 現在の app ID と**完全一致**。正規表現ではない | 真偽値や表は `lua_tostring` が `NULL` になり、条件なしとして無視 | `src/config/lua/bindings/LuaBindingsQuery.cpp:63-64`、`100`、`src/config/lua/bindings/LuaBindingsInternal.cpp:30-40` |
| `title` | 同上 | 現在のタイトルと完全一致 | 同上 | `src/config/lua/bindings/LuaBindingsQuery.cpp:66-67`、`101` |
| `tag` | 同上 | `isTagged(tag, strict=true)`。名前の完全一致。`negative:` 前置で否定 | 同上 | `src/config/lua/bindings/LuaBindingsQuery.cpp:69-72`、`src/helpers/TagKeeper.cpp:5-10` |

`tag` は厳密一致なので、動的タグ（保存時に末尾 `*` が付く。`src/helpers/TagKeeper.cpp:12-17`）は `"name*"` と書かないと一致しない。セレクタ（`hl.get_window("class:...")`）は RE2 の完全一致正規表現である（`src/desktop/state/ViewQuery.cpp:167-171`）。照合方法が `get_windows` と異なる。

```lua
-- 現在のワークスペースのタイル窓
local tiled = hl.get_windows({ workspace = hl.get_active_workspace(), floating = false })
for _, w in ipairs(tiled) do
    print(w.class, w.at.x, w.at.y, w.size.x, w.size.y)
end

-- 見つからなければ nil
local term = hl.get_window("class:^(kitty|foot)$")
if term then hl.dispatch(hl.dsp.focus({ window = term })) end

-- カーソル下のモニタ（点がどのモニタにも入らなければ最寄りのモニタ）
local mon = hl.get_monitor_at(hl.get_cursor_pos())
```

## オブジェクト

### 共通の性質

`HL.Window`、`HL.Workspace`、`HL.Monitor`、`HL.Group`、`HL.LayerSurface`、`HL.Device` はフル userdata である。中身は対象への弱参照である（`HL.Device` は弱参照と削除フラグ）。

| 性質 | 内容 | 根拠 |
| --- | --- | --- |
| 参照かスナップショットか | 参照である。`__index` はアクセスのたびに対象の現在値を読む | `src/config/lua/objects/LuaWindow.cpp:63-269` ほか |
| 表を返すフィールド | `at`、`size`、`position`、`reserved`、`members` などはアクセスのたびに新しい表を作る。表自体はその時点のスナップショットである | `src/config/lua/objects/LuaWindow.cpp:84-95` ほか |
| 問い合わせ関数が返す配列 | 呼んだ時点の顔ぶれのスナップショットである。要素は参照である | `src/config/lua/bindings/LuaBindingsQuery.cpp:77-88` |
| 書き込み | `__newindex` は報告エラー「attempt to modify read-only hl object」を出して無視する。Lua エラーにはならない | `src/config/lua/objects/LuaObjectHelpers.hpp:19-21`、`hyprtester/src/tests/main/lua_config.cpp:154-161` |
| 未知のキー | `nil` | 各 `__index` の末尾 |
| キーの型 | `luaL_checkstring` なので数値キーは文字列として扱い `nil`。表などのキーは Lua エラー | `src/config/lua/objects/LuaWindow.cpp:72` ほか |
| 列挙 | `__pairs` は無い。`pairs(obj)` は Lua エラーになる | `src/config/lua/objects/LuaObjectHelpers.hpp:23-43` |
| メソッド | `__index` が C 関数を返す。`obj:method()` で呼ぶ。第 1 引数を `luaL_checkudata` で検査するので `obj.method()` は Lua エラー | `src/config/lua/objects/LuaMonitor.cpp:43`、`227-230` ほか |

### 対象が消えた後のアクセス

| クラス | 期限切れの判定 | フィールド | メソッド | 根拠 |
| --- | --- | --- | --- | --- |
| `HL.Window` | `PHLWINDOWREF::valid()` が偽 | すべて `nil`（デバッグログのみ） | 該当なし | `src/config/lua/objects/LuaWindow.cpp:64-70` |
| `HL.Window`（破棄処理中） | `valid()` は真、`expired()` は真 | 通常どおり読める。ただし `fullscreen`、`fullscreen_client`、`fullscreen_handler`、`inhibiting_idle`、`layout` は `nil` | 該当なし | `src/config/lua/objects/LuaWindow.cpp:125-141`、`165-169`、`186-190`、コミット `f389f0082` |
| `HL.Workspace`、`HL.Monitor`、`HL.Group`、`HL.LayerSurface` | `lock()` が `nullptr` | すべて `nil` | メソッドも `__index` 経由なので `nil` になる。`ws:get_windows()` は「attempt to call a nil value」の Lua エラーになる | `src/config/lua/objects/LuaWorkspace.cpp:100-106` ほか |
| `HL.Device` | 削除シグナルで立てたフラグ、または `lock()` が `nullptr` | すべて `nil`（`address` も `nil`） | 該当なし | `src/config/lua/objects/LuaDevice.cpp:38-40`、`110-115`、`182` |

`hl.on("window.destroy", fn)` に渡るウィンドウは「破棄処理中」の状態である（`src/config/lua/LuaEventHandler.cpp:60`）。コミット `f389f0082` 以前は `lock()` した値を渡していたため、この時点で期限切れだった。現在は弱参照のまま渡すので、`class`、`title`、`address`、`stable_id` などが読める（`hyprtester/src/tests/main/lua_config.cpp:235-287`）。破棄後は同じ userdata のフィールドがすべて `nil` になり、`tostring` は `HL.Window(expired)` になる。

`src/config/lua/LuaRef.cpp` はこの話と別物である。`CLuaRef` は C++ 側が Lua 値（コールバック関数やレイアウトの provider 表）を保持するレジストリ参照である。Lua 状態が閉じたら `push()` が失敗し、解放は何もしない（`src/config/lua/LuaRef.cpp:32-58`、`src/config/lua/LuaRef.hpp:12-14`）。

### `==` と `tostring`

Lua の `__eq` は両辺が userdata のときだけ呼ばれる。`nil` や数値との比較は常に偽である。

| クラス | `__eq` の比較 | 期限切れどうし | `tostring` | 期限切れの `tostring` | 根拠 |
| --- | --- | --- | --- | --- | --- |
| `HL.Window` | 弱参照の制御ブロックの同一性 | 同じウィンドウだったものだけ等しい | `HL.Window(<ポインタ>)`。ポインタは `address` と同じ値 | `HL.Window(expired)` | `src/config/lua/objects/LuaWindow.cpp:43-61` |
| `HL.Workspace` | `lock()` の結果 | 任意の 2 つが等しくなる | `HL.Workspace(<addressable_name>:<name>)` | `HL.Workspace(expired)` | `src/config/lua/objects/LuaWorkspace.cpp:30-48` |
| `HL.Monitor` | `lock()` の結果 | 任意の 2 つが等しくなる | `HL.Monitor(<id>:<name>)` | `HL.Monitor(expired)` | `src/config/lua/objects/LuaMonitor.cpp:22-40` |
| `HL.Group` | `lock()` の結果 | 任意の 2 つが等しくなる | `HL.Group(<ポインタ>)` | `HL.Group(expired)` | `src/config/lua/objects/LuaGroup.cpp:58-76` |
| `HL.LayerSurface` | `lock()` の結果 | 任意の 2 つが等しくなる | `HL.LayerSurface(<ポインタ>)` | `HL.LayerSurface(expired)` | `src/config/lua/objects/LuaLayerSurface.cpp:15-33` |
| `HL.Device` | 弱参照の同一性 | 同じデバイスだったものだけ等しい | `HL.Device(0x<hex>)` | `HL.Device(expired)` | `src/config/lua/objects/LuaDevice.cpp:154-165` |
| `HL.LayoutTarget` | `__eq` なし（userdata の同一性） | — | `HL.LayoutTarget(<index>)` | `HL.LayoutTarget(expired)` | `src/config/lua/layout/LuaLayoutTarget.cpp:75-96` |
| `HL.Notification` | `lock()` の結果 | 任意の 2 つが等しくなる | `HL.Notification(<ポインタ>)` | `HL.Notification(expired)` | `src/config/lua/objects/LuaNotification.cpp:72-90` |

- 問い合わせのたびに新しい userdata を作るので、Lua の生の同一性（`rawequal`）は成り立たない。`==` は上の `__eq` で判定する（`src/config/lua/objects/LuaWindow.cpp:275-284`）。
- 種類の違う userdata を `==` で比べると、左辺の `__eq` が `luaL_checkudata` で右辺を検査して Lua エラーを投げる（例: `win == ws`）。Lua 5.4 以降の `__eq` の規則からの推定である。

### オブジェクトを dispatcher やセレクタとして渡す

| オブジェクト | 問い合わせ関数・フィルタ | dispatcher の引数 | 期限切れのとき | 根拠 |
| --- | --- | --- | --- | --- |
| `HL.Window` | そのまま使う | `address:0x<hex>` に変換して渡す | 問い合わせは `nil`。dispatcher は報告エラー「window object is expired」 | `src/config/lua/bindings/LuaBindingsInternal.cpp:118-119`、`213-234` |
| `HL.Workspace` | そのまま使う | `Workspace::selector(ws)` に変換する。番号付きは `"1"`、名前付きは `"name:<addr>"`、特殊は `"special:<name>"` | 問い合わせは `nil`。dispatcher は報告エラー | `src/config/lua/bindings/LuaBindingsInternal.cpp:88-94`、`190-211`、`src/workspace/query/Query.cpp:11-16` |
| `HL.Monitor` | そのまま使う | モニタ名に変換する | 問い合わせは `nil`。dispatcher は報告エラー | `src/config/lua/bindings/LuaBindingsInternal.cpp:72-73`、`167-188` |
| `HL.Group`、`HL.LayerSurface`、`HL.Device` | 受け付けない | 受け付けない | — | 上の共通関数に分岐が無い |

### `HL.Window`

座標はすべてグローバルな論理座標（スケール後の座標）である。原点はモニタ配置の座標系の原点で、y は下向きである。hyprctl の対応は `hyprctl clients -j`（`src/ipc/s1/Commands.cpp:441-505`）である。

| フィールド | 型 | 意味 | `hyprctl clients -j` | 根拠（`src/config/lua/objects/LuaWindow.cpp`） |
| --- | --- | --- | --- | --- |
| `address` | `string` | `"0x"` + オブジェクトのアドレスの 16 進 | `address` | `74-75` |
| `mapped` | `boolean` | mapped か | `mapped` | `76-77` |
| `hidden` | `boolean` | `isHidden()`（グループの非表示タブなど） | `hidden` | `78-79` |
| `visible` | `boolean` | `mapped && acceptsInput && alphaNonZero` | `visible` | `80-81` |
| `accepts_input` | `boolean` | 入力を受けるか | `acceptsInput` | `82-83` |
| `at` | `{ x = integer, y = integer }` | 位置のアニメーション目標値。小数は切り捨て | `at`（`[x, y]` の配列） | `84-89` |
| `size` | `{ x = integer, y = integer }` | 大きさのアニメーション目標値。キーは `w`/`h` ではなく `x`/`y` | `size`（`[w, h]`） | `90-95` |
| `workspace` | `HL.Workspace` か `nil` | 所属ワークスペース | `workspace`（`{address, id?, type, name}`） | `96-100` |
| `floating` | `boolean` | 浮動か | `floating` | `101-102` |
| `monitor` | `HL.Monitor` か `nil` | 所属モニタ | `monitor`（モニタ ID の整数） | `103-108` |
| `class` | `string` | 現在の app ID | `class` | `109-110` |
| `title` | `string` | 現在のタイトル | `title` | `111-112` |
| `initial_class` | `string` | 最初の app ID | `initialClass` | `113-114` |
| `initial_title` | `string` | 最初のタイトル | `initialTitle` | `115-116` |
| `pid` | `integer` | プロセス ID | `pid` | `117-118` |
| `xwayland` | `boolean` | X11 クライアントか。**Linux 固有** | `xwayland` | `119-120` |
| `pinned` | `boolean` | ピン留めか | `pinned` | `121-122` |
| `pin_fullscreened` | `boolean` | ピン留めのままフルスクリーンか | `pinFullscreened` | `123-124` |
| `fullscreen` | `integer`（破棄処理中は `nil`） | 内部のフルスクリーン状態。0 なし、1 最大化、2 フルスクリーン | `fullscreen` | `125-129`、`src/managers/fullscreen/FullscreenTypes.hpp:6-10` |
| `fullscreen_client` | `integer`（同上） | クライアントに伝える状態。値は同上 | `fullscreenClient` | `130-134` |
| `fullscreen_handler` | `string`（同上） | `"default"`、`"scrolling"`、`"unknown"` | `fullscreenHandler` | `137-141`、`src/managers/fullscreen/FullscreenController.cpp:355-366` |
| `allowed_over_fullscreen` | `boolean` | フルスクリーン窓の上に出せるか | `allowedOverFullscreen` | `135-136` |
| `group` | `HL.Group` か `nil` | 所属グループ | `grouped`（メンバーのアドレスの配列） | `142-148` |
| `tags` | `string[]` | タグの一覧。辞書順（`std::set`） | `tags` | `149-156`、`src/helpers/TagKeeper.hpp:18` |
| `swallowing` | `HL.Window` か `nil` | このウィンドウが飲み込んでいるウィンドウ | `swallowing`（無ければ `"0x0"`） | `157-162` |
| `focus_history_id` | `integer` | 焦点履歴の新しい方からの番号。0 が最新。履歴に無ければ -1 | `focusHistoryID` | `33-41`、`163-164` |
| `inhibiting_idle` | `boolean`（破棄処理中は `nil`） | アイドル抑止中か。**Linux 固有**（idle-inhibit） | `inhibitingIdle` | `165-169` |
| `xdg_tag` | `string` か `nil` | xdg-toplevel-tag。**Linux 固有** | `xdgTag`（無ければ `""`） | `170-175` |
| `xdg_description` | `string` か `nil` | 同上の説明。**Linux 固有** | `xdgDescription`（無ければ `""`） | `176-181` |
| `content_type` | `string` | content-type の名前。**Linux 固有** | `contentType` | `182-183` |
| `stable_id` | `string` | 安定 ID の 16 進（`0x` なし） | `stableId` | `184-185` |
| `layout` | 表か `nil` | 下記 | なし | `186-260` |
| `active` | `boolean` | 焦点ウィンドウか | なし | `261-262` |
| `tearing_hint` | `boolean` | tearing ヒント。**Linux 固有** | `tearingHint` | `263-264` |

`layout` フィールドの中身は次のとおりである。

| 条件 | 値 | 根拠（`src/config/lua/objects/LuaWindow.cpp`） |
| --- | --- | --- |
| 破棄処理中・レイアウト対象なし・浮動・ワークスペースなし・アルゴリズムなし | `nil` | `187-202` |
| 共通 | `name`: タイル側アルゴリズムの名前（`"dwindle"`、`"master"`、`"scrolling"`、`"monocle"`、`"lua:<name>"`） | `204-209` |
| master | `is_master`（`boolean`）、`perc_master`（`number`、マスター領域の割合。既定 0.5）、`perc_size`（`number`、スタック内の相対サイズ。既定 1.0） | `211-222`、`src/layout/algorithm/tiled/master/MasterAlgorithm.hpp:12-17` |
| scrolling | `column = { index, width, windows }` と `index_in_column` | `223-259` |
| dwindle、monocle、Lua レイアウト | `name` のみ | `204-209` |

scrolling の各値は次のとおりである。`column.index` は列の 0 始まりの番号である（`src/layout/algorithm/tiled/scrolling/ScrollingAlgorithm.cpp:341-348`）。`column.width` は列幅で、ビューポートに対する割合である（同 `44-56`）。`column.windows` は列内のウィンドウの配列である。`index_in_column` は列内の 0 始まりの番号である（同 `197-203`）。Lua の他の番号（`current_index`、`index`）は 1 始まりなので注意が要る。

### `HL.Workspace`

hyprctl の対応は `hyprctl workspaces -j`（`src/ipc/s1/Commands.cpp:599-637`）である。

| フィールド | 型 | 意味 | `hyprctl workspaces -j` | 根拠（`src/config/lua/objects/LuaWorkspace.cpp`） |
| --- | --- | --- | --- | --- |
| `name` | `string` | 表示名（`rename` で変わる） | `name` | `110-111` |
| `addressable_name` | `string` | 番号付きは `"1"`、名前付きは `"foo"`（`name:` は付かない）、特殊は `"special:foo"` | `address` | `112-113`、`src/workspace/RegularWorkspace.cpp:12-34`、`src/workspace/SpecialWorkspace.cpp:11-22` |
| `id` | `integer` か `nil` | 番号付きワークスペースの番号。名前付き・特殊は `nil`（負の ID は無い） | `id`（番号付きのときだけ出力） | `114-121` |
| `monitor` | `HL.Monitor` か `nil` | 所属モニタ | `monitor`（名前）、`monitorID` | `122-127` |
| `windows` | `integer` | レイアウト空間のターゲット数。グループは 1 と数える（ソースからの推定） | `windows` | `128-129`、`src/workspace/HLWorkspace.cpp:180-203` |
| `visible` | `boolean` | 表示中か | なし | `130-131` |
| `special` | `boolean` | 特殊ワークスペースか | `type`（`"normal"` / `"special"`） | `132-133` |
| `active` | `boolean` | モニタの通常または特殊のアクティブワークスペースか | なし | `134-136` |
| `has_urgent` | `boolean` | urgent なウィンドウを含むか | なし | `137-138` |
| `fullscreen_mode` | `integer` | 0 なし、1 最大化、2 フルスクリーン | なし | `139-140` |
| `has_fullscreen` | `boolean` | フルスクリーン窓を含むか | `hasfullscreen` | `141-142` |
| `is_persistent` | `boolean` | 通常ワークスペースかつ永続か | `ispersistent` | `143-145` |
| `is_empty` | `boolean` | `windows == 0` | なし | `146-147` |
| `tiled_layout` | `string` | タイル側アルゴリズムの名前。無ければ `"unknown"` | `tiledLayout` | `148-155` |
| `last_window` | `HL.Window` か `nil` | このワークスペースで最後に焦点を得た mapped ウィンドウ | `lastwindow`、`lastwindowtitle` | `156-161`、`src/workspace/HLWorkspace.cpp:131-137` |
| `fullscreen_window` | `HL.Window` か `nil` | フルスクリーン窓 | なし | `162-167` |
| `groups` | `integer` | 先頭窓がこのワークスペースにある mapped グループの数 | なし | `172-173`、`src/workspace/HLWorkspace.cpp:205-226` |

| メソッド | 引数 | 返り値 | 動作 | 根拠 |
| --- | --- | --- | --- | --- |
| `ws:get_windows()` | なし | `HL.Window[]` | `windows()` 順で `m_workspace == ws` のウィンドウ。**unmapped も含む** | `src/config/lua/objects/LuaWorkspace.cpp:50-67` |
| `ws:get_groups()` | なし | `HL.Group[]` | `windows()` 順に走査し、各グループを 1 回だけ返す | `src/config/lua/objects/LuaWorkspace.cpp:69-97` |

Lua レイアウトでは `tiled_layout` と hyprctl の `tiledLayout` が食い違う。Lua 側はアルゴリズムの `layoutName()` を使い、正しく `"lua:<name>"` を返す（`src/layout/supplementary/WorkspaceAlgoMatcher.cpp:147-155`）。hyprctl は型情報で名前を引く（`src/ipc/s1/Commands.cpp:609`）。名前表は型情報をキーにした `std::map` で、`emplace` は上書きしない（`src/layout/supplementary/WorkspaceAlgoMatcher.cpp:55`、`.hpp:43`）。よって hyprctl はどの Lua レイアウトにも最初に登録した Lua レイアウトの名前を出す。

### `HL.Monitor`

`width`・`height`・`size` は物理ピクセル（モードの解像度、回転前）である。`x`・`y`・`position` と `reserved` は論理座標である。`mode` の幅と高さは名前に反して論理サイズ（回転後にスケールで割った値）である。hyprctl の対応は `hyprctl monitors -j`（`src/ipc/s1/Commands.cpp:212-326`）である。

| フィールド | 型 | 意味 | `hyprctl monitors -j` | 根拠（`src/config/lua/objects/LuaMonitor.cpp`） |
| --- | --- | --- | --- | --- |
| `id` | `integer` | モニタ ID | `id` | `102-103` |
| `name` | `string` | コネクタ名 | `name` | `104-105` |
| `description` | `string` | 短い説明 | `description` | `106-107` |
| `serial` | `string` | シリアル | `serial` | `108-109` |
| `width`、`height` | `integer` | `m_pixelSize`（物理ピクセル） | `width`、`height` | `110-113`、`src/output/Monitor.cpp:646-655` |
| `physical_width`、`physical_height` | `integer` | 物理寸法（mm） | `physicalWidth`、`physicalHeight` | `114-117` |
| `refresh_rate` | `number` | リフレッシュレート（Hz） | `refreshRate` | `118-119` |
| `x`、`y` | `integer` | 配置位置（論理座標） | `x`、`y` | `120-123` |
| `active_workspace` | `HL.Workspace` か `nil` | 通常のアクティブワークスペース | `activeWorkspace`（`{address, id?, type, name}`） | `124-128` |
| `active_special_workspace` | `HL.Workspace` か `nil` | 開いている特殊ワークスペース | `specialWorkspace` | `129-133` |
| `position` | `{ x, y }`（`integer`） | `x`、`y` と同じ | `x`、`y` | `134-139` |
| `size` | `{ width, height }`（`integer`） | `width`、`height` と同じ（物理ピクセル） | `width`、`height` | `140-145` |
| `mode` | `{ width, height, refresh_rate }` | `m_size`（論理サイズ）と単精度にしたリフレッシュレート | なし | `146-153`、`src/output/Monitor.cpp:647` |
| `scale` | `number` | スケール | `scale` | `154-155` |
| `transform` | `integer` | `wl_output_transform`（0〜7） | `transform` | `156-157` |
| `dpms_status` | `boolean` | DPMS。**Linux 固有** | `dpmsStatus` | `158-159` |
| `enabled` | `boolean` | 有効か | `disabled`（反転） | `160-161` |
| `vrr_active` | `boolean` | VRR が動作中か（`m_vrrActive`）。**Linux 固有** | `vrr`（出力の `adaptiveSync` 状態で、出所が異なる） | `162-163`、`src/ipc/s1/Commands.cpp:307` |
| `is_mirror` | `boolean` | 他のモニタのミラーか | `mirrorOf`（`"none"` 以外） | `164-165` |
| `mirrors` | `HL.Monitor[]` | **このモニタをミラーしている**モニタ。hyprctl の `mirrorOf` とは向きが逆 | `mirrorOf`（ミラー元の ID） | `166-177` |
| `available_modes` | `{ width, height, refresh_rate, preferred }[]` | 出力のモード。`refresh_rate` は mHz を 1000 で割った Hz | `availableModes`（`"1920x1080@60.00Hz"` 形式の文字列） | `178-196` |
| `focused` | `boolean` | 焦点モニタか | `focused` | `197-198` |
| `cm` | `string` | 色管理プリセット名。**Linux 固有** | `colorManagementPreset` | `199-200` |
| `reserved` | `{ top, right, bottom, left }`（`number`） | 予約領域（バーなど、論理座標） | `reserved`（`[left, top, right, bottom]` の整数配列） | `201-210`、`src/ipc/s1/Commands.cpp:299-302` |
| `hardware_details` | `{ backend, hdr, chroma, bt2020, vrr_capable }` | `backend` は文字列、他は真偽値（EDID 由来）。**Linux 固有** | `hardwareDetails` | `211-223` |

hyprctl にあって Lua に無いもの: `make`、`model`、`solitary`、`solitaryBlockedBy`、`activelyTearing`、`tearingBlockedBy`、`directScanoutTo`、`directScanoutBlockedBy`、`currentFormat`、`sdrBrightness` などの SDR 値、`hardwareCursorsInUse`（`src/ipc/s1/Commands.cpp:221-272`）。

| メソッド | 引数 | 動作 | 失敗時 | 根拠 |
| --- | --- | --- | --- | --- |
| `mon:set_workspace(ws)` | ワークスペースのセレクタ文字列・数値・`HL.Workspace` | このモニタを基準にセレクタを解決する。無ければ作る。ワークスペースをこのモニタへ移し（カーソルは動かさず、焦点も運ばない）、表示を切り替える。焦点モニタでなければ焦点を移さない | 解決できない・特殊ワークスペースを指すときは黙って何もしない。型違い・期限切れの `HL.Workspace` は報告エラー | `src/config/lua/objects/LuaMonitor.cpp:42-62`、`src/output/Monitor.hpp:276`、`src/state/workspace/PlacementController.hpp:19` |
| `mon:set_special_workspace(x)` | 文字列・数値は特殊ワークスペースの**名前**、`HL.Workspace`、`nil` | 文字列・数値は `"special:" .. x` にする（`""` は `"special:special"`）。無ければ作り、`setSpecialWorkspace(ws, noFocus=true)` で開く。`nil` で閉じる | 解決結果が特殊でなければ何もしない。型違い・期限切れの `HL.Workspace` は報告エラーのうえ**閉じる** | `src/config/lua/objects/LuaMonitor.cpp:64-89`、`src/workspace/WorkspaceUtils.hpp:8-10` |

- `set_special_workspace("special:foo")` は `"special:special:foo"` という別の特殊ワークスペースになる。名前だけを渡す（`src/config/lua/objects/LuaMonitor.cpp:67-68`）。
- どちらのメソッドもモニタ自身の生存を確かめない。期限切れのモニタでは `__index` が `nil` を返すので通常は呼べない。事前に取り出した関数で呼んだ場合の挙動は未定義である（`src/config/lua/objects/LuaMonitor.cpp:58`、`73`、`85`）。

```lua
local m = hl.get_monitor("DP-1")
if m then m:set_workspace(3) end                       -- DP-1 に 3 番を出す
hl.get_active_monitor():set_special_workspace("scratch") -- special:scratch を開く
hl.get_active_monitor():set_special_workspace(nil)       -- 閉じる
```

### `HL.Group`

| フィールド | 型 | 意味 | 根拠（`src/config/lua/objects/LuaGroup.cpp`） |
| --- | --- | --- | --- |
| `locked` | `boolean` | グループがロックされているか | `153-154` |
| `denied` | `boolean` | グループへの追加が拒否されているか | `155-156` |
| `size` | `integer` | メンバー数 | `157-158` |
| `current_index` | `integer` | 表示中のメンバーの番号（1 始まり） | `159-160` |
| `current` | `HL.Window` か `nil` | 表示中のメンバー | `161-166` |
| `members` | `HL.Window[]` | メンバー（グループ内の順） | `167-177` |

hyprctl に単独の対応は無い。各ウィンドウの `grouped`（アドレスの配列）が `members` に当たる（`src/ipc/s1/Commands.cpp:421-439`）。

| メソッド | 引数 | 動作 | 失敗時（すべて報告エラー） | 根拠 |
| --- | --- | --- | --- | --- |
| `g:add(win, index?)` | `HL.Window`（セレクタ文字列は不可）、`index` は 1〜`size + 1` の整数か `nil` | `index` の位置へ追加する。`nil` なら `group:insert_after_current` などの既定位置。`win` が別グループの一員なら、そのグループ全体を `index` から順に移す。既に同じグループなら何もしない（並べ替えもしない） | ウィンドウでない・期限切れ、`index` が整数でない・範囲外、グループが `denied`、`canBeGroupedInto` が偽 | `src/config/lua/objects/LuaGroup.cpp:78-108`、`src/desktop/view/Group.cpp:97-117`、`hyprtester/src/tests/main/groups.cpp:400-463` |
| `g:remove(x)` | `HL.Window` か 1〜`size` の整数 | 指定メンバーをグループから外す | 範囲外、ウィンドウでない、メンバーでない | `src/config/lua/objects/LuaGroup.cpp:110-136` |

```lua
local a = hl.get_active_window()
local b = hl.get_window("class:^kitty$")
if a and a.group and b then
    a.group:add(b, 1)        -- 先頭に入れる
    a.group:remove(a.group.size) -- 末尾を外す
end
```

### `HL.LayerSurface`（**Linux 固有**）

layer-shell のサーフェスである。座標は論理座標で、整数に切り捨てる。

| フィールド | 型 | 意味 | `hyprctl layers -j` | 根拠（`src/config/lua/objects/LuaLayerSurface.cpp`） |
| --- | --- | --- | --- | --- |
| `address` | `string` | `"0x"` + アドレス | `address` | `46-47` |
| `x`、`y`、`w`、`h` | `integer` | ジオメトリ | `x`、`y`、`w`、`h` | `48-55` |
| `namespace` | `string` | 名前空間 | `namespace` | `56-57` |
| `pid` | `integer` | プロセス ID | `pid` | `58-59` |
| `monitor` | `HL.Monitor` か `nil` | 所属モニタ | 外側のキー（モニタ名） | `60-65` |
| `mapped` | `boolean` | mapped か | なし（unmapped は出力しない） | `66-67` |
| `layer` | `integer` | 0 background、1 bottom、2 top、3 overlay | `levels` のキー | `68-69` |
| `keyboard_interactivity` | `integer` | 0 none、1 exclusive、2 on_demand | なし | `70-71` |
| `above_fullscreen` | `boolean` | フルスクリーンより上に出すか | なし | `72-73` |

hyprctl にある `alpha` は Lua に無い（`src/ipc/s1/Commands.cpp:796`）。

### `HL.Device`（**Linux 固有**）

参照である。キーボード配列の切り替えも同じ userdata に反映される（`hyprtester/src/tests/main/lua_config.cpp:164-215`）。

| フィールド | 対象の種類 | 型 | 意味 | `hyprctl devices -j` | 根拠（`src/config/lua/objects/LuaDevice.cpp`） |
| --- | --- | --- | --- | --- | --- |
| `address` | すべて | `string` | `"0x"` + アドレス | `address` | `118-121` |
| `type` | すべて | `string` | `"pointer"`、`"keyboard"`、`"touch"`、`"tablet"`、`"tablet_pad"`、`"tablet_tool"`、`"switch"` | 外側のキー（`mice` など）、`type` | `26-36`、`125-126`、`136-137` |
| `name` | pad・tool 以外 | `string` | 名前 | `name` | `127-128`、`140-141` |
| `sysname` | switch・tool 以外 | `string` | udev のシステム名 | `sysname` | `101-108` |
| `default_speed` | pointer | `number` | libinput の既定加速度。取れなければ 0 | `defaultSpeed` | `47-50` |
| `scroll_factor` | pointer | `number` | スクロール倍率。未設定は -1 | `scrollFactor` | `51-52` |
| `rules`、`model`、`layout`、`variant`、`options` | keyboard | `string` | xkb の規則名 | 同名 | `58-67` |
| `main` | keyboard | `boolean` | 主キーボードか | `main` | `68-69` |
| `active_layout_index` | keyboard | `integer` か `nil` | 現在の配列の番号（0 始まり） | `active_layout_index`（無ければ `"none"`） | `72-77` |
| `active_keymap` | keyboard | `string` | 現在の配列名 | `active_keymap` | `78-79` |
| `caps_lock`、`num_lock` | keyboard | `boolean` | ロック状態 | `capsLock`、`numLock` | `80-82` |
| `belongs_to` | tablet_pad | `{ address, name }` か `nil` | 親タブレット | `belongsTo` | `87-99` |

キーボードの xkb 状態が無いとき、`active_layout_index` 以降のキーは `nil` になる（`src/config/lua/objects/LuaDevice.cpp:70-71`）。

## カスタムレイアウト

### 枠組み

Lua レイアウトは組み込みのレイアウトと同じ枠組みの上にある。

- C++ のクラス `CLuaTiledAlgorithm` が `Layout::ITiledAlgorithm` を実装する（`src/config/lua/layout/LuaLayoutProvider.hpp:27-51`）。dwindle・master・scrolling・monocle も同じインターフェースを実装する。
- 登録先は組み込みと同じ `CWorkspaceAlgoMatcher` の `m_tiledAlgos` である（`src/layout/supplementary/WorkspaceAlgoMatcher.cpp:29-60`）。
- ワークスペースごとに `CAlgorithm` が 1 つあり、タイル側 1 つと浮動側 1 つを持つ。浮動側は常に `"default"` である（`src/layout/supplementary/WorkspaceAlgoMatcher.cpp:111-113`）。Lua が差し替えるのはタイル側だけである。
- **浮動ウィンドウは渡されない。** `CAlgorithm` が浮動とタイルに振り分ける（`src/layout/algorithm/Algorithm.cpp:30-40`）。
- インターフェースのうち Lua が書けるのは `recalculate` と `layout_msg` だけである。他のフックは C++ の固定実装である（下表）。

| `ITiledAlgorithm` のフック | `CLuaTiledAlgorithm` の実装 | 根拠（`src/config/lua/layout/LuaLayoutProvider.cpp`） |
| --- | --- | --- |
| `newTarget` | ターゲット列の**末尾**に追加して再計算 | `33-36` |
| `movedTarget` | `newTarget` と同じ。焦点位置（focal point）は無視 | `38-40` |
| `removeTarget` | 列から除いて再計算 | `42-45` |
| `resizeTarget` | 変化量を**無視**して再計算するだけ。マウスやキーでのリサイズは効かない | `47-49` |
| `recalculate` | 生きているターゲットが 0 なら何もしない。Lua を呼び、失敗したら既定のグリッド | `51-58` |
| `swapTargets` | 列内で 2 つを入れ替えて再計算 | `60-74` |
| `moveTargetInDirection` | 左・上なら前と、右・下なら後ろと入れ替えて再計算。端なら何もしない | `76-89` |
| `layoutMsg` | Lua の `layout_msg` を呼ぶ | `91-130` |
| `predictSizeForNewTarget` | 作業領域の大きさ全体 | `132-138` |
| `getNextCandidate` | 列で次（末尾の次は先頭）。見つからなければ末尾 | `140-157` |
| `layoutName` | `"lua:<name>"` | `159-163` |
| フルスクリーンの処理 | 既定のハンドラ（上書きしない） | `src/layout/algorithm/ModeAlgorithm.hpp:52-55` |

### `hl.layout.register(name, provider)`

| 項目 | 仕様 | 根拠 |
| --- | --- | --- |
| `name` | 文字列（数値も可）。`"lua:"` で始まらなければ前に付ける。`""` と `"lua:"` は不可 | `src/config/lua/layout/LuaLayoutProvider.cpp:23-27`、`219-225`、`272-276` |
| `provider` | 表でなければ Lua エラー（`luaL_checktype`）。関数 `recalculate` が必須。`layout_msg` は任意。他のキーは自由 | `src/config/lua/layout/LuaLayoutProvider.cpp:227-236`、`278` |
| 保持の仕方 | 表をレジストリ参照（`CLuaRef`）で持つ。呼ぶたびに `provider.recalculate` を名前で引くので、登録後に表の関数を差し替えると反映される | `src/config/lua/layout/LuaLayoutProvider.cpp:188-190`、`243` |
| 同名の再登録 | 報告エラー「layout 'lua:x' is already registered」。先の登録が残る。Lua から登録を消す API は無い | `src/config/lua/layout/LuaLayoutProvider.cpp:245-248`、`src/layout/supplementary/WorkspaceAlgoMatcher.cpp:50-52` |
| 返り値 | なし | `src/config/lua/layout/LuaLayoutProvider.cpp:284` |
| 登録直後 | 全ワークスペースのレイアウトを設定に合わせて更新する | `src/layout/supplementary/WorkspaceAlgoMatcher.cpp:57` |

### 選び方

| 方法 | 書き方 | 根拠 |
| --- | --- | --- |
| 全体の既定 | `hl.config({ general = { layout = "lua:columns" } })` | `src/layout/supplementary/WorkspaceAlgoMatcher.cpp:104-109`、`hyprtester/src/tests/main/layout_custom.cpp:7` |
| ワークスペースごと | ワークスペースルールの `layout = "lua:columns"`。`general.layout` より優先 | `src/config/lua/bindings/LuaBindingsConfigRules.cpp:229-230`、`src/layout/supplementary/WorkspaceAlgoMatcher.cpp:107-108` |

- 名前は `"lua:"` 付きで書く。`"columns"` と書くと未登録名として扱い、`dwindle` になる（`src/layout/supplementary/WorkspaceAlgoMatcher.cpp:92-96`）。wiki もこの書き方を示す（wiki: `content/configuring/layouts/custom-layouts.md`）。
- 設定変更は prop refresh の `REFRESH_LAYOUTS` で全ワークスペースへ反映する（`src/config/supplementary/propRefresher/PropRefresher.cpp:138-145`）。
- アルゴリズムを切り替えるとき、既存のタイルターゲットを 1 つずつ `newTarget` で渡す。よって `recalculate` はターゲット数ぶん、列が 1 つずつ伸びる形で呼ばれる（`src/layout/algorithm/Algorithm.cpp:196-220`）。

### `recalculate(ctx)` が呼ばれるとき

| 契機 | 根拠 |
| --- | --- |
| タイルのウィンドウが加わる（開く、浮動からタイルへ、他ワークスペースから移る、レイアウトの切り替え） | `src/config/lua/layout/LuaLayoutProvider.cpp:33-40`、`src/layout/algorithm/Algorithm.cpp:30-90` |
| タイルのウィンドウが抜ける（閉じる、タイルから浮動へ、他へ移る） | `src/config/lua/layout/LuaLayoutProvider.cpp:42-45` |
| リサイズ要求、入れ替え、方向移動 | `src/config/lua/layout/LuaLayoutProvider.cpp:47-89` |
| `layout_msg` の後（Lua 側でエラーが起きた場合を除く） | `src/config/lua/layout/LuaLayoutProvider.cpp:125-128` |
| ワークスペースの再計算。ワークスペース切り替え、特殊ワークスペースの開閉、フルスクリーン切り替え、モニタのジオメトリ変更、描画時に予約された再計算、prop refresh | `src/layout/space/Space.hpp:16-24`、`src/layout/LayoutManager.cpp:350-365`、`src/render/Renderer.cpp:2323-2327` |

ターゲットが 0 のときは呼ばない（`src/config/lua/layout/LuaLayoutProvider.cpp:52-54`）。よって `ctx.targets` は常に 1 つ以上ある。例の `if n == 0 then return end` は実際には通らない。`recalculate` の返り値は使わない（`src/config/lua/layout/LuaLayoutProvider.cpp:199`）。

### `HL.LayoutContext`

`ctx` は普通の Lua の表である。呼ぶたびに新しく作る（`src/config/lua/layout/LuaLayoutContext.cpp:154-176`）。

| フィールド | 型 | 意味 | 根拠（`src/config/lua/layout/LuaLayoutContext.cpp`） |
| --- | --- | --- | --- |
| `area` | `{ x, y, w, h }`（`number`） | ワークスペースの作業領域。グローバル論理座標 | `157-158` |
| `targets` | `HL.LayoutTarget[]` | タイルのターゲット列。順序は下記 | `160-166` |
| `grid_cell(ctx, i, cols, rows?)` | `HL.Box` を返す関数 | 格子の i 番目のセル | `64-90` |
| `column(ctx, i, n)` | 同上 | 横に n 等分した i 番目の列 | `92-107` |
| `row(ctx, i, n)` | 同上 | 縦に n 等分した i 番目の行 | `109-124` |
| `split(ctx, box, side, ratio)` | 同上 | `box` の `side` 側から `ratio` の割合を切り出す | `126-152` |

- `ctx.area` は「モニタの論理矩形 − 予約領域（バーなど） − `gaps_out`」である。`gaps_out` はワークスペースルールの値が `general.gaps_out` より優先する（`src/layout/space/Space.cpp:83-106`）。モニタの位置を含むグローバル座標で、モニタ内の相対座標ではない。
- 補助関数は呼んだ時点の `ctx.area` と `#ctx.targets` を読む（`src/config/lua/layout/LuaLayoutContext.cpp:45-62`）。`ctx.area` を書き換えると補助関数の結果も変わる。
- `grid_cell`、`column`、`row` の `i` と `cols` / `n` は Lua の整数型でなければならない（`lua_isinteger`）。`2.0` のような浮動小数は報告エラーになる（`src/config/lua/bindings/Check.cpp:33-38`）。`i` と `cols` / `n` は 1 未満なら 1 にする。`rows` は省略時 `ceil(#targets / cols)` である（`src/config/lua/layout/LuaLayoutContext.cpp:74-83`）。
- 割り算は浮動小数で行う。結果の幅・高さは負にならない（`noNegativeSize`）。
- `split` の `side` は `"left"`、`"right"`、`"top"` / `"up"`、`"bottom"` / `"down"` である。`ratio` は 0〜1 にクランプする（`src/config/lua/layout/LuaLayoutContext.cpp:138-149`）。
- 補助関数の引数エラーは報告エラーで、`nil` を返す。続く `target:place(nil)` も報告エラーで何もしない。

### `HL.LayoutTarget`

| フィールド | 型 | 意味 | 根拠（`src/config/lua/layout/LuaLayoutTarget.cpp`） |
| --- | --- | --- | --- |
| `index` | `integer` | `ctx.targets` 内の 1 始まりの位置 | `52-53`、`src/config/lua/layout/LuaLayoutContext.cpp:161-165` |
| `window` | `HL.Window` か `nil` | ターゲットのウィンドウ。グループは表示中のメンバー | `54-59`、`src/layout/target/WindowGroupTarget.cpp:59-61` |
| `box` | `{ x, y, w, h }` | 現在割り当てられている矩形（gaps を引く前の論理矩形） | `60-61`、`src/layout/target/Target.cpp:64-66` |
| `place(t, box)` | 関数 | 矩形を割り当てる | `25-37`、`62-63` |
| `set_box(t, box)` | 関数 | `place` と**同じ関数** | `62-63` |

- `place` の `box` は `x`、`y`、`w`、`h` がすべて数値の表でなければ報告エラーで何もしない（`src/config/lua/layout/LuaLayoutTarget.cpp:31-33`、`src/config/lua/layout/LuaLayoutContext.cpp:26-43`）。
- `place` はその場で反映する。同じターゲットに何度呼んでも最後の値が残る。値は整数に丸める（`src/layout/target/Target.cpp:10-14`）。
- ターゲットが消えていればフィールドは `nil`、`place` は何もしない（`src/config/lua/layout/LuaLayoutTarget.cpp:27-29`、`46-50`）。
- `__eq` は無い。再計算ごとに新しい userdata を作るので、前回のターゲットと `==` では比べられない。同一性は `t.window`（`HL.Window` の `__eq`）か `t.window.stable_id` で取る。
- `__newindex` は読み取り専用（報告エラー）である（`src/config/lua/layout/LuaLayoutTarget.cpp:89-90`）。

ターゲット列の順序は次のとおりである。新しいターゲットは末尾に付く。入れ替えと方向移動で並びが変わる。焦点ウィンドウの位置への挿入はしない（`src/config/lua/layout/LuaLayoutProvider.cpp:33-89`）。

### 座標系と gaps

| 項目 | 仕様 | 根拠 |
| --- | --- | --- |
| 座標 | グローバル論理座標。`HL.Window.at` と同じ系 | `src/layout/space/Space.cpp:85` |
| `gaps_out` | `ctx.area` から既に引いてある | `src/layout/space/Space.cpp:94-106` |
| `gaps_in` | Lua は隙間なく敷き詰めてよい。矩形の辺が作業領域の辺に接していなければ、合成側がその辺に `gaps_in` を入れる | `src/layout/target/WindowTarget.cpp:145-203` |
| 枠線・予約領域 | 合成側がウィンドウの予約領域（枠線、グループバーなど）を引く | `src/layout/target/WindowTarget.cpp:88-95` |
| 疑似タイル | 合成側が箱の中で縮める | `src/layout/target/WindowTarget.cpp:205-225` |
| 単一窓の縦横比 | `layout:single_window_aspect_ratio` を合成側が適用 | `src/layout/target/WindowTarget.cpp:172-194` |
| フルスクリーン窓 | 列には残るが、合成側が既定のフルスクリーン処理で位置を決めるので `place` は効かない | `src/layout/target/WindowTarget.cpp:97-143` |

実測の例として、1920 幅の作業領域を `column` で 2 等分すると各窓は幅 931 になる（`hyprtester/src/tests/main/layout_custom.cpp:32-41`）。

### 配置しなかったターゲット

`recalculate` が正常に返れば、配置しなかったターゲットは前回の矩形のままである。合成側が補うことはしない（`src/config/lua/layout/LuaLayoutProvider.cpp:56-57`、`src/layout/algorithm/Algorithm.cpp:104-107`）。新しく加わったターゲットの初期の矩形は未確認である。

### `layout_msg(ctx, msg)`

`hl.dsp.layout(msg)` で送ったメッセージを受ける（`src/config/lua/bindings/LuaBindingsDispatchers.cpp:326-334`）。`CAlgorithm` は浮動側に先に渡し、成功ならタイル側に渡す（`src/layout/algorithm/Algorithm.cpp:114-118`）。`ctx` は `recalculate` と同じ形である。

| 返り値 | 意味 | 根拠（`src/config/lua/layout/LuaLayoutProvider.cpp`） |
| --- | --- | --- |
| `false` | 失敗。エラー「lua layout lua:x rejected layoutmsg」 | `118-120` |
| 文字列 | 失敗。その文字列をエラー文にする。**数値も文字列とみなして失敗になる**（`lua_isstring`） | `121-122` |
| `true`、`nil`、その他 | 成功 | `116`、`117-123` |
| Lua エラー | 失敗（`LUA_ERROR`）。その後の再計算はしない | `125-126` |

- 成功でも失敗の返り値でも、その後に必ず `recalculate` を呼ぶ（`src/config/lua/layout/LuaLayoutProvider.cpp:128`）。
- `layout_msg` が無ければ何もせず成功を返す。再計算もしない（`src/config/lua/layout/LuaLayoutProvider.cpp:105-111`）。

### エラー、タイムアウト、フォールバック

| 状況 | 挙動 | 根拠 |
| --- | --- | --- |
| `recalculate` が Lua エラー | エラーを報告し、既定のグリッドで配置し直す。エラー前に `place` した位置も上書きされる | `src/config/lua/layout/LuaLayoutProvider.cpp:56-57`、`202-217` |
| 実行が 50 ms を超えた | 監視フックが「[Lua] execution timed out in hl.layout "lua:x" recalculate」の Lua エラーを投げる。以後は上と同じ | `src/config/lua/LuaCaller.hpp:40`、`src/config/lua/LuaCaller.cpp:47-66` |
| `recalculate` が表から消えた、provider が登録解除済み | 既定のグリッド | `src/config/lua/layout/LuaLayoutProvider.cpp:176-195` |
| 同じ関数の再入、呼び出しの入れ子が 32 段を超えた | 警告ログだけで呼び出しを飛ばす。成功扱いなのでグリッドにしない | `src/config/lua/LuaCaller.cpp:125-137`、`src/config/lua/LuaCaller.hpp:44` |

- 既定のグリッドは `cols = ceil(sqrt(n))`、`rows = ceil(n / cols)` で、0 始まりの i 番目を `(i % cols, i / cols)` のセルに置く（`src/config/lua/layout/LuaLayoutProvider.cpp:202-217`）。`example/layouts/grid.lua` と同じ配置である。
- 監視フックは 10000 命令ごとに時刻を見る。C 関数の中で止まっている間は打ち切れない（`src/config/lua/LuaCaller.hpp:35`、`src/config/lua/LuaCaller.cpp:104`）。
- 同じ関数から同じ文面のエラーは 1 回だけ報告する（`src/config/lua/LuaCaller.cpp:166-193`）。実行時なので組み込み通知として出る。

### リロード

| 段階 | 挙動 | 根拠 |
| --- | --- | --- |
| 読み込み前 | すべての provider の参照を空にしてから登録を解除する。解除のたびに全ワークスペースを再割り当てするので、Lua レイアウトだったワークスペースは一旦 `dwindle` になる | `src/config/lua/ConfigManager.cpp:681`、`src/config/lua/layout/LuaLayoutProvider.cpp:254-270`、`src/layout/supplementary/WorkspaceAlgoMatcher.cpp:74-96` |
| Lua 状態 | 作り直す。Lua 側の状態（upvalue など）は残らない | `src/config/lua/ConfigManager.cpp:474-505`、`694` |
| 新しい設定の `hl.layout.register` | 再登録で Lua レイアウトへ戻る。新しいインスタンスのターゲット列は `CAlgorithm` 側の列の順で作り直す | `src/layout/supplementary/WorkspaceAlgoMatcher.cpp:50-60`、`src/layout/algorithm/Algorithm.cpp:196-220` |
| `hyprctl eval` などで登録したレイアウト | リロードで消える。使っていたワークスペースは既定に戻る | `hyprtester/src/tests/main/lua_config.cpp:385-401` |

### 状態の共有

provider の表は 1 つで、ワークスペースごとにアルゴリズムのインスタンスがある（`src/config/lua/layout/LuaLayoutProvider.cpp:245`）。よって provider の upvalue や表に置いた状態は、そのレイアウトを使う全ワークスペースで共有される。`ctx` にはワークスペースの情報が無い。必要なら `ctx.targets[1].window.workspace` から取る。`example/layouts/manual.lua` の `state` もワークスペース間で共有される。

### 例（`example/layouts/`）

| ファイル | 要点 |
| --- | --- |
| `columns.lua` | `ctx:column(i, n)` で横に等分する。`layout_msg` なし |
| `grid.lua` | `cols = math.ceil(math.sqrt(n))` で `ctx:grid_cell(i, cols)` に置く。`math.ceil` は整数型を返すので `grid_cell` に渡せる |
| `spiral.lua` | 残り領域を `ctx:split` で左・上・右・下の順に切り出す。`layout_msg` で `ratio <0.1..0.9>`、`grow`、`shrink`、`rotate` を受け、未知の命令には説明文字列を返す |
| `manual.lua` | `window.stable_id` でターゲットを識別して Lua 側に順序を持つ。新しい窓は `window.active` の窓の直後に入れる。分割方向を窓ごとに持つ。`layout_msg` で `splith`、`splitv`、`splittoggle`、`promote`、`swapnext`、`swapprev`、`rotate` を受ける |

```lua
-- columns.lua と同じ
hl.layout.register("columns", {
    recalculate = function(ctx)
        for i, t in ipairs(ctx.targets) do
            t:place(ctx:column(i, #ctx.targets))
        end
    end,
})

-- 主窓 + 縦積み。比率を layout_msg で変える
local ratio = 0.6
hl.layout.register("tall", {
    recalculate = function(ctx)
        local n = #ctx.targets
        if n == 1 then ctx.targets[1]:place(ctx.area) return end
        ctx.targets[1]:place(ctx:split(ctx.area, "left", ratio))
        local rest = ctx:split(ctx.area, "right", 1 - ratio)
        for i = 2, n do
            local h = rest.h / (n - 1)
            ctx.targets[i]:place({ x = rest.x, y = rest.y + h * (i - 2), w = rest.w, h = h })
        end
    end,
    layout_msg = function(ctx, msg)
        local v = tonumber(msg:match("^ratio%s+(%S+)$"))
        if not v then return "tall: expected 'ratio <0.1..0.9>'" end
        ratio = math.max(0.1, math.min(0.9, v))
        return true
    end,
})

hl.config({ general = { layout = "lua:tall" } })
hl.bind("SUPER + equal", hl.dsp.layout("ratio 0.7"))
```

## 通知

### `hl.notification.create(opts)`

`opts` が表でなければ報告エラーで `nil` を返す（`src/config/lua/bindings/LuaBindingsNotification.cpp:67-68`）。

| キー | 型 | 既定 | 仕様 | 根拠（`src/config/lua/bindings/LuaBindingsNotification.cpp`） |
| --- | --- | --- | --- | --- |
| `text` | 文字列（数値も可） | 必須 | 無ければ報告エラーを出すが、処理は続けて空文字の通知を作る | `70`、`src/config/lua/bindings/LuaBindingsInternal.cpp:457-465` |
| `duration` / `timeout` / `time` | 数値（ms、小数可） | 必須 | この優先順で最初にある数値を使う。無いか負なら報告エラーで `nil`。0 は 1 ms に繰り上げる | `72-81`、`src/notification/Notification.cpp:8` |
| `icon` | 整数 0〜6 か名前の文字列 | `none`（6） | 下表。不正なら報告エラーで `nil` | `83-92`、`19-49` |
| `color` | 整数 `0xAARRGGBB` か色の文字列 | 0 | 0 はアイコンの既定色。不正なら報告エラーで `nil` | `94-103`、`51-64`、`src/notification/Notification.cpp:7` |
| `font_size` | 数値 | 13 | 0 以下なら報告エラーで `nil` | `105-111` |

返り値は `HL.Notification` である（`src/config/lua/bindings/LuaBindingsNotification.cpp:113-115`）。

アイコンは次のとおりである（`src/SharedDefs.hpp:9-17`、`src/notification/SharedDefines.hpp:19-25`）。名前は大文字小文字を区別しない（`src/config/lua/bindings/LuaBindingsNotification.cpp:20`）。

| 番号 | 名前 | 既定色 |
| --- | --- | --- |
| 0 | `warning`、`warn` | `#FFCC66` |
| 1 | `info` | `#80FFFF` |
| 2 | `hint` | `#B3FFCC` |
| 3 | `error`、`err` | `#FF4D4D` |
| 4 | `confused`、`question` | `#FFCC99` |
| 5 | `ok` | `#80FF80` |
| 6 | `none` | `#000000` |

色の文字列は `ParserUtils::parseColor` で解釈する（`src/config/shared/parserUtils/ParserUtils.cpp:23-130`）。

| 書き方 | 意味 |
| --- | --- |
| `#RGB`、`#RRGGBB`、`#RRGGBBAA` | CSS の順（アルファは末尾） |
| `0xAARRGGBB` | アルファが先頭 |
| `rgb(r, g, b)`、`rgb(RRGGBB)` | 不透明 |
| `rgba(r, g, b, a)`（a は 0〜1）、`rgba(RRGGBBAA)` | アルファ付き |
| 10 進の整数文字列 | `0xAARRGGBB` と同じ値として読む |

数値で渡すと `0xAARRGGBB` として読む（`src/helpers/Color.cpp:3-16`）。

表示は焦点モニタの右上（予約領域の下）だけに出す（`src/render/Renderer.cpp:2456-2459`、`src/notification/NotificationOverlay.cpp:201-205`）。新しい通知ほど下に並ぶ。期限切れの通知は焦点モニタの描画時に取り除く（`src/notification/NotificationOverlay.cpp:291`）。

### `hl.notification.get()`

いま並んでいる通知を `HL.Notification[]` で返す。古い順（画面の上から）である（`src/config/lua/bindings/LuaBindingsNotification.cpp:118-129`、`src/notification/NotificationOverlay.cpp:155-158`、`197-199`）。Lua で作ったものに限らず、`hyprctl notify` や内部の通知（Lua の実行時エラーなど）も含む（`src/config/lua/ConfigManager.cpp:841`）。

### `HL.Notification`

弱参照の userdata である。`__index` は期限切れを確かめずにメソッドを返す。よって期限切れでもメソッドは呼べる（`src/config/lua/objects/LuaNotification.cpp:326-370`）。

| メソッド | 引数 | 返り値 | 動作 | 期限切れのとき | 根拠（`src/config/lua/objects/LuaNotification.cpp`） |
| --- | --- | --- | --- | --- | --- |
| `pause()` | なし | なし | 一時停止の鍵を 1 つ取る。この userdata が既に取っていれば何もしない | 何もしない | `104-117` |
| `resume()` | なし | なし | この userdata が取った鍵を返す | 何もしない | `119-132` |
| `set_paused(b)` | 真偽値（他の型は Lua エラー） | なし | `pause` / `resume` | 何もしない | `134-142` |
| `is_paused()` | なし | `boolean` | 誰かが鍵を持っているか（他の userdata の鍵も含む） | `nil` | `144-155` |
| `set_text(s)` | 文字列（他は Lua エラー） | なし | 本文を替える | 何もしない | `157-165` |
| `set_timeout(ms)` | 数値（他は Lua エラー） | なし | 表示時間を替え、経過時間を今から数え直す。負は報告エラー。0 も受け付ける | 何もしない | `167-178`、`src/notification/Notification.cpp:31-34` |
| `set_color(c)` | 整数か色の文字列 | なし | 色を替える。**0 は既定色にならず透明の黒になる** | 何もしない | `180-191`、`src/notification/Notification.cpp:17-19` |
| `set_icon(i)` | 0〜6 か名前 | なし | アイコンを替える。色は変えない | 何もしない | `193-204` |
| `set_font_size(n)` | 数値（他は Lua エラー） | なし | 0 以下は報告エラー | 何もしない | `206-217` |
| `dismiss()` | なし | なし | すぐに消す | 何もしない | `219-226` |
| `get_text()` | なし | `string` | 本文 | `nil` | `228-239` |
| `get_timeout()` | なし | `number`（ms） | 表示時間 | `nil` | `241-252` |
| `get_color()` | なし | `integer`（`0xAARRGGBB`） | 色。作成時に 0 を既定色へ解決した後の値 | `nil` | `254-265` |
| `get_icon()` | なし | `integer`（0〜6） | アイコンの番号 | `nil` | `267-278` |
| `get_font_size()` | なし | `number` | 文字の大きさ | `nil` | `280-291` |
| `get_elapsed()` | なし | `number`（ms） | 表示時間の経過。一時停止中は停止した時点の値 | `nil` | `293-304`、`src/notification/Notification.cpp:60-64` |
| `get_elapsed_since_creation()` | なし | `number`（ms） | 作成からの経過 | `nil` | `306-317` |
| `is_alive()` | なし | `boolean` | まだ並んでいるか | `false` | `319-324` |

- 鍵は数で管理する。全部返したとき、停止していた時間ぶん開始時刻をずらす（`src/notification/Notification.cpp:70-86`）。鍵がある間は期限が来ても消えない（`src/notification/Notification.cpp:88-90`）。
- 一時停止中の userdata が GC で回収されると、その鍵を返す（`src/config/lua/objects/LuaNotification.cpp:92-102`）。参照を捨てると停止が解ける。リロード後にも GC を走らせて鍵を返す（`src/config/lua/ConfigManager.cpp:726-728`）。
- 通知はリロードで消えない。期限切れか `dismiss` で消える。

```lua
local n = hl.notification.create({ text = "Building…", timeout = 60000, icon = "info" })
n:pause()                 -- 終わるまで消さない
-- …
n:set_text("Build done")
n:set_icon("ok")
n:set_color("rgb(80ff80)")
n:set_timeout(3000)       -- 今から 3 秒
n:resume()
```

### `hyprctl notify` との関係

どちらも同じ `Notification::overlay()->addNotification` に積む（`src/ipc/s1/Commands.cpp:2007`）。

| 項目 | `hyprctl notify` | `hl.notification.create` |
| --- | --- | --- |
| 書式 | `hyprctl notify <icon> <time_ms> <color> [fontsize:<n>] <message>` | 表 |
| アイコン | 整数。範囲外（`-1` を含む）は `none`（6） | 0〜6 の整数か名前。範囲外は報告エラー |
| 時間 | 整数（`stoi`） | 数値 |
| 色 | `parseColor` の文字列。`0` で既定色 | 整数か `parseColor` の文字列 |
| 文字の大きさ | `fontsize:<n>`（整数） | `font_size`（数値） |
| 返り値 | `"ok"` | `HL.Notification` |
| 根拠 | `src/ipc/s1/Commands.cpp:1957-2010` | `src/config/lua/bindings/LuaBindingsNotification.cpp:66-116` |

`hyprctl dismissnotify [n]` は古い方から n 件、省略か `-1` で全件を消す（`src/ipc/s1/Commands.cpp:2012-2030`、`src/notification/NotificationOverlay.cpp:175-187`）。Lua で作った通知も対象になる。Lua に件数指定の一括消去は無い。

## wiki・スタブとソースの食い違い

| 項目 | wiki・スタブ | ソース（こちらに従う） |
| --- | --- | --- |
| `place` と `set_box` | `:place()` は gaps・疑似タイル・予約領域を計算し、`:set_box()` は完全な手動配置用（wiki: `content/configuring/layouts/custom-layouts.md`） | 両者は同じ C 関数である（`src/config/lua/layout/LuaLayoutTarget.cpp:62-63`）。gaps などは配置後に合成側が常に適用する |
| 通知の `text` | 既定値は空（wiki: `content/configuring/core/advanced-configuration/notifications.md`） | 必須。無ければ報告エラーを出し、空文字で作る |
| 通知の時間のキー | `timeout`（int、必須） | `duration` → `timeout` → `time` の順で探す。小数も可 |
| アイコン `none` の番号 | hyprctl ID は `-1`（同上） | hyprctl では範囲外が `none` になるので `-1` も通る。Lua の数値は 0〜6 だけで、`none` は 6。`-1` は報告エラー |
| `font_size` | int | 数値（小数可） |
| hyprctl の文字サイズ指定 | `fonstsize:<SIZE>`（wiki: `content/configuring/core/advanced-configuration/using-hyprctl.md`） | `fontsize:`（`src/ipc/s1/Commands.cpp:1989`） |
| `hl.get_monitor_at` | `{ x = int, y = int }` だけを示す（wiki: `content/configuring/core/advanced-configuration/lua-utilities.md`） | 数値 2 つも受け付ける。どのモニタにも入らない点では最寄りのモニタを返す |
| 例の構文 | lua-utilities の例は `if … do` と書いている | Lua の構文としては `then` が正しい |
| 一覧の漏れ | lua-utilities は `hl.get_devices`、`hl.get_scrolling_offset`、`hl.set_scrolling_offset` を挙げない | いずれも `hl` にある（`src/config/lua/bindings/LuaBindingsQuery.cpp:523-550`）。scrolling の 2 つは wiki: `content/configuring/layouts/scrolling-layout.md` にある |
| hyprctl `tiledLayout` | — | Lua レイアウトでは最初に登録した Lua レイアウトの名前を出す。`HL.Workspace.tiled_layout` は正しい |

## 未確認の点

- `hl.get_monitors({ all = true })` が id `-1` のモニタを返す場面があるか。
- `HL.Workspace.windows` がグループを 1 と数えること（ターゲット数からの推定）。
- 新しく加わったターゲットの初期の矩形（`recalculate` で配置しなかった場合の見え方）。
- `hl.set_scrolling_offset` の上限クランプの有無。
- 種類の違うオブジェクトを `==` で比べたときの Lua エラー（Lua の `__eq` 規則からの推定で、実行して確かめていない）。
- `hl.is_key_down` が修飾キーなしの keysym で判定すること（xkb 状態の作り方からの推定）。
