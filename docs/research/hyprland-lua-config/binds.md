# キーバインド、submap、ジェスチャー、dispatcher、セレクタ

親の文書: [Hyprland の Lua 設定（調査）](../hyprland-lua-config.md)。対象の版はそちらに書いた。

調査対象は Hyprland `0767f6347`（2026-11-13）と wiki `3d598ab`。パスはリポジトリ相対。hyprlang 設定は `a9902ea65` で削除済み。旧 bind フラグの文字は削除直前の `src/config/legacy/ConfigManager.cpp`（`git show a9902ea65^:...`）から取った。キーバインド処理は `d10194c63`（#15568、2026-08-05）で `src/keybinds/` に作り直されている。

## 共通: エラーの出方

| 種類 | 実装 | Lua 側の結果 | 表示先 |
| --- | --- | --- | --- |
| 設定エラー（引数不正など） | `Internal::configError` | Lua エラーを投げず、戻り値 0 個（つまり `nil`） | 設定読み込み中は設定エラー一覧。実行時、level が `error` なら通知 `Runtime error in lua:\n...`（5000ms）。`warning`/`info` はログだけ |
| dispatcher 実行時エラー | `Internal::dispatcherError` / `checkResult` | `{ ok=false, error=..., level=..., code=... }` | 同上 |
| 成功 | `pushSuccessResult` | `{ ok=true, pass_event=<bool> }` | なし |

- メッセージの先頭に `<ソース>:<行>: ` が付く。根拠 `src/config/lua/bindings/LuaBindingsInternal.cpp:356-387`、`:493-506`、`src/config/lua/ConfigManager.cpp:829-850`。
- `level` は `silent`/`info`/`warning`/`error`。`code` は `unknown`/`invalid_argument`/`not_found`/`no_target`/`invalid_state`/`unavailable`/`execution_failed`/`lua_error`/`internal`。根拠 `src/config/shared/ConfigErrors.hpp`。
- `hyprctl eval`/`dispatch` の実行中は、`error` が出力の `error:` 行に入り、`warning`/`info` が `warning:`/`info:` 行に入る（`src/config/lua/ConfigManager.cpp:829-850`、`:901-917`）。
- Lua コールバックには watchdog が付く。keybind 100ms、dispatch 100ms、event/gesture/timer/layout 50ms、eval 250ms、reload 1500ms。同じ関数の再帰呼び出しと、深さ 32 を超える入れ子は、エラーにせず呼び出しを飛ばす。同じ関数の同じエラーは 1 回だけ報告する。根拠 `src/config/lua/LuaCaller.hpp:36-44`、`src/config/lua/LuaCaller.cpp:124-160`。

## キーバインド `hl.bind`

### 呼び出し形

```lua
local kb = hl.bind(keys, action, opts) -- HL.Keybind か nil
```

| 引数 | 型 | 説明 |
| --- | --- | --- |
| `keys` | string（数値も可） | キー文字列。違う型なら `bind: bad argument 1: expected string, got <type>` |
| `action` | `HL.Dispatcher` か Lua 関数 | 下の「第 2 引数」を参照 |
| `opts` | table（省略可） | table でなければ黙って無視する |

- 成功すると `HL.Keybind` を返す。失敗すると設定エラーを報告して何も返さない。根拠 `src/config/lua/bindings/LuaBindingsToplevel.cpp:64-232`。
- 呼んだ時点の submap 名と、その submap の reset 先をバインドに記録する（`:96-97`）。
- 処理の順序は、キー文字列の解析（`:72`）、第 2 引数の検査（`:79`）、catchall の検査（`:82`）、opts の解析（`:103-205`）、`CBind::make`（`:210`）、登録（`:229`）。

### キー文字列の文法

- `+` で区切り、各要素の前後の空白を取る。空白は区切りではない。`CVarList2(value, 0, '+', true)` を使う。根拠 `LuaBindingsToplevel.cpp:34-62`、`hyprutils: src/string/VarList2.cpp`。
- 空の要素は黙って捨てる（`removeEmpty=true`）。`"SUPER + + Q"` は `SUPER + Q` と同じになる。このため `Empty key in key list` には普通は到達しない。
- `\+` と書くと `+` そのものになる。ただし `+` は keysym 名ではないので `Unknown key: +` になる。`+` キーは `plus` と書く（実行時の確認は未確認）。
- 要素が 1 つもなければ `A bind requires a key`。
- 大文字小文字を無視して同じ要素が 2 つあれば `Repeated key in the key string`（`:51-59`）。
- `"SUPER Q"` は 1 要素として扱われ、`Unknown key: SUPER Q` になる。
- 解析エラーは `hl.bind: failed to parse key string: <理由>`。`CBind::make` のエラーは `hl.bind: failed to create bind: <理由>` になる。

要素は前から順に、次の順序で判定する。根拠 `src/keybinds/Bind.cpp:102-160`。

1. 大文字にして修飾キー名と完全に一致すれば、修飾ビットになる。
2. 左右付き修飾キー名と大文字小文字を無視して一致すれば、修飾ビットとキーの両方になる。
3. どちらでもなければ通常キーになる。これ以降に修飾キーが来ると `Modifiers cannot appear after keys`。

| 修飾キー名（大文字小文字無視） | ビット | 値 |
| --- | --- | --- |
| `SHIFT` | SHIFT | 1 |
| `CAPS` | CAPS | 2 |
| `CTRL`, `CONTROL` | CTRL | 4 |
| `ALT`, `MOD1` | ALT | 8 |
| `MOD2` | MOD2（NumLock） | 16 |
| `MOD3` | MOD3 | 32 |
| `SUPER`, `WIN`, `LOGO`, `MOD4`, `META` | META | 64 |
| `MOD5` | MOD5 | 128 |

根拠 `src/keybinds/Resolver.cpp:17-30`、`src/input/Keys.hpp:10-17`。

| 左右付き修飾キー名（大文字小文字無視） | ビット |
| --- | --- |
| `SHIFT_L`, `SHIFT_R` | SHIFT |
| `CONTROL_L`, `CTRL_L`, `CONTROL_R`, `CTRL_R` | CTRL |
| `ALT_L`, `ALT_R` | ALT |
| `SUPER_L`, `SUPER_R` | META |

- 左右付き修飾キーは、その側のキーが押されていることも条件になる。根拠 `src/keybinds/Bind.cpp:20-31`、`:128-135`。
- `Meta_L` や `Hyper_L` はこの表にないので、xkb の keysym（通常キー）として扱われる。

通常キーの解決。根拠 `src/keybinds/Key.cpp:9-42`。

| 書き方 | 意味 | 備考 |
| --- | --- | --- |
| `catchall` | どのキーにも当たる | `keys` が `"catchall"` と完全一致するときだけ有効。下の「catchall」を参照 |
| `mouse:<N>` | マウスボタン | 数値は Linux evdev のボタン番号（左 272、右 273、中 274）。解析時は `mouse:` で始まれば何でも通り、該当しなければ発火しないだけ。Linux 固有 |
| `mouse_up`, `mouse_down` | 縦ホイール | `delta>0` が `mouse_down`。`WL_POINTER_AXIS_SOURCE_WHEEL` のときだけ。タッチパッドのスクロールは対象外 |
| `mouse_left`, `mouse_right` | 横ホイール | `delta<0` が `mouse_left` |
| `switch:<名前>`, `switch:on:<名前>`, `switch:off:<名前>` | スイッチ（蓋など） | 名前は `hyprctl devices` で確認する。Linux 固有 |
| `code:<N>` | xkb keycode（evdev+8） | 例えば `code:28` は T。Linux 固有 |
| その他 | xkb keysym 名 | `xkb_keysym_from_name(..., XKB_KEYSYM_CASE_INSENSITIVE)`。`Return` と `return` は同じ |

- 外部イベント（`mouse:*`、`mouse_*`、`switch:*`）は 1 バインドに 1 つだけ書ける。通常キーとは混ぜられない（`External events cannot be combined with other keys`）。修飾キーとは組み合わせられる。根拠 `Bind.cpp:156-157`。
- 修飾キーしかないと `A bind requires a trigger`（`Bind.cpp:153-154`）。
- 押されたキーの keysym は、入力設定の keymap から作った「修飾なし・第 1 レイアウト」の xkb state で引く。このため `SUPER + SHIFT + 1` の keysym は `1` であり、`exclam` ではない。デバイスに `resolve_binds_by_sym` が設定されていれば、そのデバイス自身の state で引く。根拠 `src/keybinds/Manager.cpp:206-208`、`:851-892`。
- keysym と keycode のどちらかが一致すればよい（`Key.cpp:95-106`）。

### 照合の規則

- 修飾ビットは完全一致で比べる。`ignore_mods` を付けたときだけ比べない。押下時は現在の修飾を使い、離したときは押下時の修飾を使う。トリガー自身が修飾キーなら、そのビットを足してから比べる。根拠 `Bind.cpp:224-237`。
- 修飾の状態は depressed と latched だけを使う。CapsLock や NumLock のロック状態は含まない。根拠 `src/devices/IKeyboard.cpp:361`。
- 通常キーが複数ある chord は、書いた順に押す必要があり、最後に書いたキーがトリガーになる。指定外のキーまで押していると完全一致にならない。根拠 `Bind.cpp:45-99`、`:170-222`。wiki の「修飾キーを keysym で書くと押す順番が効く」という記述（wiki: content/configuring/core/binds/_index.md）と一致する。
- 長い chord と、その一部である短い chord が両方あるとき。
  - 長い方が完全一致すれば、短い方は抑止される。
  - 長い方へ伸びる可能性がある間は、短い方を「保留」にする。保留したバインドは、そのキーを離したときに押下として発火する。
  - 根拠 `src/keybinds/MatchResolver.cpp:7-33`、`Manager.cpp:540-549`、`:666-706`。
- 同じキーに複数のバインドがあれば、登録順にすべて発火する。根拠 `Manager.cpp:493-597`、`src/keybinds/Registry.cpp:8-12`。
- バインドが発火して入力を消費すると、まだ押されたキーだけで完全一致する他のバインドは「shadow」状態になり、キーを離すまで発火しなくなる。`transparent` を付けたバインドは shadow されない。根拠 `Manager.cpp:780-825`、`:924-934`。
  - このため `"SUPER_L"` + `release` のバインドは、押している間に他のバインドが入力を消費すると発火しない。アプリに渡った入力だけなら発火する。これはソースから導いた挙動で、実機では未確認。
- 一致するバインドが 1 つもないとき（部分一致もないとき）だけ catchall が発火する（`Manager.cpp:565-568`）。
- 入力の消費は次のとおり。根拠 `Manager.cpp:589`、`:599-605`。
  - 消費する条件は、`non_consuming` でないこと、`auto_consuming` なら成功したこと、結果の `pass_event` が false であること。
  - shortcuts-inhibit が有効で、どのバインドも消費しなければ、結果は `Keybind handling is disabled due to an inhibitor` になる。
- 発火できない条件は次のとおり。根拠 `Manager.cpp:924-934`。
  - 無効化されている。
  - shadow されている。
  - 入力キャプチャ中で `allow_input_capture` がない。
  - セッションロック中で `locked` がない。
  - shortcuts-inhibit 中で、`dont_inhibit` も `binds.disable_keybind_grabbing` もない。
- VT 切替キー（`XF86Switch_VT_1..12`）はバインドより先に処理される。Linux 固有。根拠 `Manager.cpp:895-922`。
- スクロールは `binds.scroll_event_delay` ms 以内の連続イベントを、バインド照合なしでアプリに渡す（`Manager.cpp:312-346`）。スクロールには離す動作がないので、`release` を付けたスクロールバインドは発火しない（ソースから導いた挙動）。
- マウスボタンのバインドが入力を消費したとき、`binds.pass_mouse_when_bound=false` ならクリックはアプリにも移動処理にも渡らない（`src/managers/input/InputManager.cpp:845-860`）。

### 第 2 引数

| 渡すもの | 結果 |
| --- | --- |
| `hl.dsp.*(...)` の戻り値（`HL.Dispatcher`） | 受け付ける |
| Lua 関数 | 受け付ける。発火時に引数なしで呼ぶ |
| 呼んでいないファクトリ（例 `hl.dsp.window.close`） | `hl.bind: dispatcher factory supplied instead of a dispatcher; call the factory first (missing parentheses?)` |
| その他（`nil` など） | `hl.bind: expected a dispatcher (e.g. hl.dsp.window.close()) or a lua function` |

根拠 `src/config/lua/bindings/LuaBindingsDispatcherUtils.cpp:109-128`。ファクトリの拒否は `fd1344bcc` で入った。

- コールバックは watchdog 100ms 付きで呼ぶ。戻り値が table なら次のように読む。根拠 `LuaBindingsToplevel.cpp:212-223`、`LuaBindingsInternal.cpp:389-424`。

| フィールド | 意味 |
| --- | --- |
| `pass_event` | 真なら入力を消費せずアプリへ渡す |
| `ok` | boolean のときだけ成否として読む。省略時は成功 |
| `request_release` | 真なら、キーを離したときに同じバインドを「離した」として再度呼ぶ |
| `error` | `ok=false` のときのエラー文字列 |

- table 以外を返すか何も返さなければ、成功かつ消費になる（`src/keybinds/Bind.hpp:59-64`）。
- Lua 関数から `return hl.dispatch(...)` と書けば、dispatcher の結果（`pass_event` など）をそのまま返せる。
- コールバックの中で `pass`、`send_shortcut`、`global`、`window.drag`、`window.resize`（対話）を実行すると、離したときの呼び出しを自動で要求する。押下時は press を、離したときは release を送る。根拠 `src/config/lua/bindings/LuaBindingsDispatchers.cpp:36-46`、`Manager.cpp:611-646`。
- Lua エラーで落ちるとバインドは失敗扱いになり、エラーを通知する（`src/config/lua/LuaCaller.cpp:147-158`）。
- バインドが属する Lua state が再読み込みで消えていれば `Lua keybind belongs to an expired config state`。

```lua
hl.bind("SUPER + Q", hl.dsp.window.close())
hl.bind("SUPER + SHIFT + X", function()
    hl.dispatch(hl.dsp.window.float())
    return hl.dispatch(hl.dsp.window.alter_zorder({ mode = "top" }))
end, { description = "float and raise" })
```

### `opts` のフィールド

bool 値は `lua_toboolean` で読む。`nil` と `false` 以外はすべて真になる（`0` や `"false"` も真）。根拠 `LuaBindingsToplevel.cpp:104-109`。

| フィールド | 型 | 既定 | 意味 | 旧 hyprlang フラグ | 根拠 |
| --- | --- | --- | --- | --- | --- |
| `repeating` | bool | false | 押し続けると、キーボードの repeat delay の後、1000/repeat rate ms ごとに再発火する | `e`（`binde`） | `Manager.cpp:592-597`、`:762-778`、`:87-122` |
| `locked` | bool | false | セッションロック中も発火する | `l` | `Manager.cpp:930-931` |
| `release` | bool | false | 離したときに発火する。押下時は部分一致として入力を消費する | `r` | `Bind.cpp:216-219` |
| `non_consuming` | bool | false | 発火しても入力をアプリへ渡す | `n` | `Manager.cpp:589` |
| `auto_consuming` | bool | false | dispatcher が失敗したときだけ入力をアプリへ渡す。stub にはない | `a` | `Manager.cpp:589` |
| `transparent` | bool | false | 他のバインドに shadow されない | `t` | `Manager.cpp:787` |
| `ignore_mods` | bool | false | 修飾キーを比べない | `i` | `Bind.cpp:236` |
| `dont_inhibit` | bool | false | shortcuts-inhibit（アプリによるキー奪取）中も発火する。Linux 固有（Wayland プロトコル） | `p` | `Manager.cpp:933` |
| `long_press` | bool | false | 押下から keyboard repeat delay ms 経ってまだ押していれば発火する | `o` | `Manager.cpp:746-760`、`:54-85` |
| `submap_universal` | bool | false | どの submap でも有効になる | `u` | `Bind.cpp:228` |
| `click` | bool | false | `release` を立てる。押下位置からの移動が `binds.drag_threshold` 以下のときだけ離したときに発火する | `c` | `LuaBindingsToplevel.cpp:163-166`、`Manager.cpp:515-521` |
| `drag` | bool | false | `release` を立てる。移動が閾値を超えたときだけ離したときに発火する | `g` | 同上 |
| `mouse` | bool | false | 下の注を参照 | `m`（`bindm`） | `LuaBindingsToplevel.cpp:140`、`Registry.cpp:59` |
| `description` | string | なし | 説明。`hyprctl binds` と `HL.Keybind.description` に出る | `d`（`bindd`） | `:154-158` |
| `desc` | string | なし | `description` の別名。`description` が非 nil ならそちらを優先する | — | 同上 |
| `device` | `{ inclusive?: bool, list?: string[] }` | なし | デバイス名かデバイスタグで絞る。`inclusive` の既定は true（list のデバイスだけ）。false なら list 以外。list の中の文字列以外は無視する | `k` | `:185-202`、`Bind.cpp:162-168` |
| `allow_input_capture` | bool | false | 入力キャプチャ中も発火する。Linux 固有（input-capture portal） | `x` | `:203`、`Manager.cpp:928-929` |

- 旧フラグの `s`（`&` で区切る multikey）は Lua にない。Lua では `+` の chord がこれに当たる。
- `description`/`desc` が文字列でなければ、`hl.bind: opts.<name> must be a string` を報告して無視する。バインドは作られる（`:118-124`）。
- 同時に指定できない組み合わせは次のとおり。
  - `click` と `drag` → `hl.bind: click and drag are exclusive`
  - `long_press` か release 系（`release`/`click`/`drag`）と `repeating` → `hl.bind: long_press / release is incompatible with repeat`
  - `mouse` と `repeating`/release 系/`locked` → `hl.bind: mouse is exclusive`
  - 根拠 `:173-181`。旧 hyprlang の規則（`flags e is mutually exclusive with r and o`、`flag m is exclusive`、`flags c and g are mutually exclusive`）と同じ。
- `mouse` 注: ソース上の効果は、上の排他チェックと、クライアントの hotkey 登録との衝突判定から外れること（`Registry.cpp:59`、`src/hotkeys/Manager.cpp:76`）だけ。`window.drag()`/`window.resize()` は自分で release を要求するので、`mouse` がなくてもドラッグとして動く（`LuaBindingsDispatchers.cpp:665-675`）。wiki は `mouse = true` を必須のように書いている（wiki: content/configuring/core/binds/devices/mouse.md）。
- `long_press` と通常のバインドを同じキーに置くと、ソース上は通常のバインドも押下時にすぐ発火する。wiki の「短押しのときだけ通常側が動く」例（wiki: content/configuring/core/binds/flags.md）とは合わない可能性がある（実機では未確認）。
- `drag_threshold=0` のときは、少しでも動けば drag、まったく動かなければ click になる（`Manager.cpp:515-521` から導いた挙動）。

### catchall

- `keys` が `"catchall"` と完全に一致したときだけ catchall 扱いになる。空白付きや大文字は外部イベント名として登録されるが、発火しない（ソースから導いた挙動）。
- submap の外で書くと `hl.bind: catchall keybinds are only allowed in submaps.`（`LuaBindingsToplevel.cpp:82-83`）。
- 修飾ビットは 0 なので、`ignore_mods` を付けないと修飾キーを押していないときしか当たらない（`Bind.cpp:224-237` から導いた挙動）。
- 押下時だけ当たる。キー、マウスボタン、スクロール、スイッチのすべてに当たる（`Manager.cpp:504-507`）。

```lua
hl.define_submap("passthru", function()
    hl.bind("catchall", hl.dsp.submap("reset"))
end)
```

### `HL.Keybind`

根拠 `src/config/lua/objects/LuaKeybind.cpp:23-178`。

| メソッド | 動作 |
| --- | --- |
| `kb:set_enabled(bool)` | 有効と無効を切り替える。bool でなければ Lua エラーを投げる（`luaL_checktype`） |
| `kb:is_enabled()` | bool を返す。バインドが消えていれば `nil` |
| `kb:remove()`、`kb:unbind()` | 削除する。押下中で release 待ちなら、先に release 側を呼ぶ（`Manager.cpp:149-154`） |

| フィールド | 型 | 内容 |
| --- | --- | --- |
| `enabled` | bool | |
| `has_description` | bool | |
| `description` | string か nil | |
| `display_key` | string | `hl.bind` に渡した文字列そのまま |
| `submap` | string | 既定の submap は `""` |
| `handler` | string | 第 2 引数の `tostring`。例 `HL.Dispatcher(close)`、`function: 0x...` |
| `arg` | string | 内部の Lua 参照 ID |
| `modmask` | integer | 修飾ビットの和 |
| `key` | string | 最後のキー名。keycode 指定と catchall では `""` |
| `keycode` | integer | `code:` 指定のときだけ非 0 |
| `catchall`, `repeating`, `locked`, `release`, `non_consuming`, `auto_consuming`, `transparent`, `ignore_mods`, `long_press`, `dont_inhibit`, `click`, `drag`, `submap_universal`, `mouse`, `device_inclusive`, `allow_input_capture` | bool | 各フラグ |
| `devices` | string[] | `device.list` |

- 消えたバインドでは、メソッド以外のフィールドが `nil` になる。`==` は同じバインドかどうかを比べる。`tostring` は `HL.Keybind(0x...)` か `HL.Keybind(expired)`。
- `HL.Dispatcher(<名前>)` の名前は、名前空間を除いた関数名になる。このため `window.move` も `workspace.move` も `cursor.move` も `move` と表示される（`LuaBindingsDispatcherUtils.cpp:61-75`、`:85-91`）。

### `hl.unbind`

```lua
hl.unbind("SUPER + Q")
hl.unbind("all")
```

- 引数がちょうど 1 個で `"all"` なら、全 submap の全バインドを消す（`LuaBindingsToplevel.cpp:370-382`、`Manager.cpp:165-170`）。
- それ以外は、空白をすべて除いて小文字にした `display_key` が一致するバインドを、全 submap からすべて消す。戻り値はない。根拠 `Registry.cpp:18-21`、`:88-100`、テスト `tests/keybinds/Registry.cpp:31-40`。
  - 比べるのは文字列だけ。`"WIN + Q"` と `"SUPER + Q"`、`"SUPER + SHIFT + Q"` と `"SHIFT + SUPER + Q"` は別物として扱う。
  - wiki は「大文字小文字を区別し、正確に一致させる必要がある」と書いている（wiki: content/configuring/core/binds/_index.md）。ソースは区別しない。
- 消すバインドに押下中の release 待ちがあれば、先に release 側を呼ぶ（`Manager.cpp:156-163`）。
- 文字列でなければ `unbind: bad argument 1: ...`。

### `binds.*` 設定キー

根拠 `src/config/values/ConfigValues.cpp:628-647`。

| キー | 型 | 既定 | 意味 |
| --- | --- | --- | --- |
| `pass_mouse_when_bound` | bool | false | バインドが消費したマウスボタンも、アプリと移動処理へ渡す |
| `scroll_event_delay` | int [0,2000] | 300 | スクロールバインドの最小間隔（ms）。間隔内のスクロールは照合せずに渡す |
| `workspace_back_and_forth` | int [0,2] | 0 | 今のワークスペースへ切り替えると直前のワークスペースへ戻る。`disabled`=0、`all_monitors`=1、`per_monitor`=2（`src/config/shared/actions/ConfigActions.cpp:170-198`） |
| `hide_special_on_workspace_change` | bool | false | ワークスペースを切り替えると special を隠す |
| `allow_workspace_cycles` | bool | false | ワークスペースが直前のワークスペースを忘れない |
| `workspace_center_on` | int [0,1] | 1 | 別モニタのワークスペースへ移ったときのカーソル位置。0 はモニタ中央、1 は最後のウィンドウ |
| `focus_preferred_method` | int [0,1] | 0 | 方向でウィンドウを探す方法。0 は最近アクティブだったもの優先、1 は共有辺が長いもの優先 |
| `ignore_group_lock` | bool | false | group の lock を無視する（`move{into_group}` など） |
| `movefocus_cycles_fullscreen` | bool | false | fullscreen 中の `focus{direction}` がウィンドウを巡回する |
| `movefocus_cycles_groupfirst` | bool | false | group 内では `focus{direction}` が先に group の中を巡回する |
| `disable_keybind_grabbing` | bool | false | shortcuts-inhibit を無視する（バインドとジェスチャーの両方） |
| `window_direction_monitor_fallback` | bool | true | 方向移動が端を越えたら隣のモニタへ |
| `allow_pin_fullscreen` | bool | false | pin したウィンドウの fullscreen を許す |
| `client_requested_fs_uses_layout_handler` | bool | true | クライアントが要求した fullscreen に layout のハンドラを使う |
| `drag_threshold` | int [0,∞) | 0 | ドラッグと `click`/`drag` フラグの移動閾値（px） |
| `drag_center_window` | bool | true | タイルや fullscreen のウィンドウをドラッグして浮かせたとき、カーソルの位置に中央を合わせる |

### 関連

- `hl.is_key_down(keycode|keysym)` は、整数なら xkb keycode、文字列なら keysym 名（大文字小文字を区別する）で押下状態を返す。`"Enter"` を渡すと `did you mean "Return"?` を返す。根拠 `LuaBindingsToplevel.cpp:384-410`。
- `hyprctl binds` は全バインドを出力する。出力されるフラグ名は `locked, release, repeat, long_press, non_consuming, auto_consuming, transparent, ignore_mods, dont_inhibit, click, drag, submap_universal, allow_input_capture, device_inclusive, catch_all, mouse`。根拠 `src/ipc/s1/Commands.cpp:1176-1259`。

## submap

### `hl.define_submap`

```lua
hl.define_submap(name, fn)
hl.define_submap(name, reset, fn)
```

| 引数 | 型 | 説明 |
| --- | --- | --- |
| `name` | string | submap 名 |
| `reset` | string（任意） | このブロックで定義したバインドが発火した後に移る submap。`"reset"` なら既定の submap。引数が 3 個以上で、第 2 引数が文字列のときだけ reset とみなす |
| `fn` | function | 中で `hl.bind` を呼ぶ。function でなければ Lua エラー（`luaL_checktype`）を投げる |

- `fn` は watchdog 100ms 付きの pcall で、その場で 1 回だけ実行する。中で起きたエラーは `hl.define_submap: error in submap "<name>": ...` として報告し、Lua エラーとしては投げない。根拠 `src/config/lua/bindings/LuaBindingsToplevel.cpp:234-263`。
- 入れ子にできる。内側を抜けると外側の submap 名と reset を戻す（`:249-262`）。
- `define_submap` 自体は submap を登録しない。その submap に属するバインドが 1 つでもあるときだけ、submap が存在するとみなす（`src/keybinds/Registry.cpp:53-55`）。バインドのない submap へは切り替えられない。
- reset の働き。根拠 `src/keybinds/Manager.cpp:640-643`。
  - バインドごとに reset 先を記録する。
  - そのバインドの実行中に submap が変わらなかったときだけ、`setSubmap(reset)` を呼ぶ。
  - reset には `"reset"` 以外の submap 名も書ける（wiki の `submapA` から `submapB` へ移る例と同じ）。
  - release で再度呼ばれたときも同じ判定をする。

### 切り替えと取得

| API | 動作 | 根拠 |
| --- | --- | --- |
| `hl.dsp.submap(name)` | dispatch 時に `setSubmap`。`"reset"` か `""` なら既定の submap へ。存在しなければ `Cannot set submap <name>, submap doesn't exist (wasn't registered!)`（level error） | `src/config/shared/actions/ConfigActions.cpp:1748-1764` |
| `hl.get_current_submap()` | 現在の submap 名。既定の submap は `""` | `src/config/lua/bindings/LuaBindingsQuery.cpp:448-451` |
| `hyprctl submap` | 既定の submap を `default` と表示する | `src/ipc/s1/Commands.cpp:2048-2053` |
| イベント `keybinds.submap` | 切り替えるたびに、新しい submap 名（既定は `""`）を引数に呼ぶ。同時に socket2 の `submap>>name` も出る | `ConfigActions.cpp:1750-1760`、`src/config/lua/LuaEventHandler.cpp:148` |

- 同じ submap へ再度切り替えてもイベントは出る。submap の存在は切り替えた時点で調べる。
- `submap_universal` を付けたバインドは、どの submap でも当たる。そのバインドを submap の中で定義していれば、その reset も効く（ソースから導いた挙動）。
- バインドは、押下時の submap で離したときも照合する（`Manager.cpp:296-306`、`:407-416`）。

```lua
hl.bind("ALT + R", hl.dsp.submap("resize"))
hl.define_submap("resize", function()
    hl.bind("right", hl.dsp.window.resize({ x = 10, y = 0, relative = true }), { repeating = true })
    hl.bind("escape", hl.dsp.submap("reset"))
end)
hl.define_submap("oneshot", "reset", function()
    hl.bind("a", hl.dsp.exec_cmd("thing.sh"))
end)
```

- wiki の誤り。
  - 自動 reset の例で `hl.dsp.submap("submapB", "reset", function() ... end)` と書いている。正しくは `hl.define_submap`。`hl.dsp.submap` は引数 1 個までなので、`expected at most 1 argument, got 3` になる。
  - 入れ子の例で `hl.define_submap(main_submap, ...)` と、引用符なしの未定義変数を渡している。
  - 出典 wiki: content/configuring/core/binds/submaps.md。

## ジェスチャー `hl.gesture`

### フィールド

```lua
hl.gesture({ fingers = 3, direction = "horizontal", action = "workspace" })
```

根拠 `src/config/lua/bindings/LuaBindingsConfigRules.cpp:743-941`。戻り値はない。エラーはすべて `hl.gesture: ...` の設定エラーになる。

| フィールド | 型 | 必須 | 既定 | 検証 |
| --- | --- | --- | --- | --- |
| `fingers` | int | 必須 | — | [2,9]。ないと `missing required field "fingers"`（`:747-751`） |
| `direction` | string | 必須 | — | 下の表。不正なら `invalid direction "<x>"`（`:753-761`） |
| `action` | string、function、table | 必須 | — | 下の表 |
| `mods` | string | 任意 | なし | `modMaskFromString`。大文字にして修飾キー名を部分文字列で探す。`"ALT SHIFT"` も `"SUPERSHIFT"` も通る（`:852-862`、`src/keybinds/Resolver.cpp:32-42`） |
| `scale` | float | 任意 | 1.0 | [-10,-0.1] か [0.1,10]（`:864-880`） |
| `disable_inhibit` | bool | 任意 | false | shortcuts-inhibit 中も動く（`:882-894`） |
| `zoom_level` | string か数値 | 任意 | なし | `cursor_zoom` が使う |
| `mode` | string か数値 | 任意 | なし | `cursor_zoom`、`float`、`fullscreen` が使う |
| `workspace_name` | string | 任意 | なし | `special` が使う |

- wiki は `scale` の範囲を [0.1-10] と書いている。ソースは負の値も許す（wiki: content/configuring/core/binds/gestures.md）。負の値の効果は未確認。
- stub の `HL.GestureSpec.action` は `string|function` だけで、table（ライブジェスチャー）がない（stub: `hl.meta.lua:529-539`）。

### `direction`

大文字小文字は無視する。根拠 `src/managers/input/trackpad/TrackpadGestures.cpp:13-39`。

| 値 | 意味 |
| --- | --- |
| `swipe` | 任意のスワイプ |
| `horizontal`, `horiz` | 横スワイプ |
| `vertical`, `vert` | 縦スワイプ |
| `left`, `l` / `right`, `r` | 左右 |
| `up`, `u`, `top`, `t` / `down`, `d`, `bottom`, `b` | 上下 |
| `pinch` | 任意のピンチ |
| `pinchin`, `zoomin` | scale が 1 より大きいピンチ（指を広げる） |
| `pinchout`, `zoomout` | scale が 1 より小さいピンチ（指を寄せる） |

### `action`

根拠 `LuaBindingsConfigRules.cpp:905-934`。

| 値 | 動作 | 追加フィールド |
| --- | --- | --- |
| `workspace` | ワークスペースのスワイプ | なし（`gestures.*` を使う） |
| `resize` | アクティブウィンドウのサイズ変更 | なし |
| `move` | アクティブウィンドウの移動 | なし |
| `special` | special ワークスペースの開閉 | `workspace_name`（`special:` は付けない） |
| `close` | アクティブウィンドウを閉じる | なし（`gestures.close_max_timeout`） |
| `float` | 浮動状態の切り替え | `mode` が `float...` なら浮かせるだけ、`tile...` ならタイルにするだけ、それ以外は toggle（`gestures/FloatGesture.cpp:20-30`） |
| `fullscreen` | fullscreen | `mode` が `maximize...` なら最大化、それ以外は fullscreen（`gestures/FullscreenGesture.cpp:20-30`） |
| `cursor_zoom`, `cursorZoom` | カーソル位置で拡大 | `zoom_level`（数値として読めなければ 1.0）、`mode` は `mult` か `live`。それ以外は toggle（`gestures/CursorZoomGesture.cpp:9-17`） |
| `scroll_move` | scrolling レイアウトのテープを動かす | なし（`gestures.scrolling.*`） |
| `unset` | 一致するジェスチャーを外す。fingers、direction（軸ではなく値そのもの）、mods、scale、disable_inhibit がすべて一致する必要がある。なければ `Can't remove a non-existent gesture` | なし |
| Lua function | ジェスチャーの終了時に引数なしで 1 回呼ぶ（watchdog 100ms） | なし |
| table `{start?, update?, finish?}` | ライブジェスチャー。各要素は関数でなければならない。違えば `action.<name> must be a function`。1 つもなければ `action callback table must define at least one of start, update, end, or finish` | なし |
| その他 | `unknown action "<x>"` | |

- ライブジェスチャーは `1eebdac35`（#15393、2026-07-13）で入った。table が読むのは `start`/`update`/`finish` だけ。エラー文にある `end` というキーは読まない（`:801-826`）。
- コールバックは watchdog 50ms で呼ぶ。引数のイベント table は次のとおり。根拠 `src/managers/input/trackpad/gestures/LuaFunctionGesture.cpp:35-123`。

| フィールド | start / update | finish | 内容 |
| --- | --- | --- | --- |
| `phase` | `"start"` / `"update"` | `"end"` | wiki にない |
| `direction` | 大文字の方向名 | 大文字の方向名 | `LEFT`、`HORIZONTAL`、`PINCH_IN` など。wiki にない |
| `type` | `"swipe"` か `"pinch"` | 同左 | |
| `time_ms` | int | int | |
| `fingers` | int | なし | |
| `delta` | `{x, y}` | なし | |
| `scale` | pinch のときだけ | なし | libinput のピンチ倍率をそのまま渡す（開始時が 1.0）。wiki の「広げると正、寄せると負」とは合わない可能性がある（未確認） |
| `rotation` | pinch のときだけ | なし | |
| `cancelled` | なし | bool | |

- `direction` の値は場面によって違う。start は実際に検出した方向。update は、方向を区別するジェスチャー（`workspace` だけ）なら設定した方向、そうでなければ検出した方向。finish は設定した方向。根拠 `TrackpadGestures.cpp:145-177`、`gestures/WorkspaceSwipeGesture.cpp:68`。

### 登録と照合

- 指の本数と mods が同じ既存のジェスチャーと衝突すると `Gesture will be overshadowed by a previous gesture. Previous <A> shadows new <B>` になる。衝突するのは次の場合。根拠 `TrackpadGestures.cpp:58-92`。
  - 既存の direction が、新しいものの方向そのものか、その軸と一致する。
  - 既存が `swipe` で、新しいものが縦か横。
- この判定は順序に依存する。`left` の後に `horizontal` は通るが、逆の順序は失敗する。
- 照合。根拠 `TrackpadGestures.cpp:120-249`。
  - スワイプは累積移動量がどちらかの軸で 5 を超えた時点で、ピンチは `|scale-1| >= 0.1` になった時点で照合する。
  - 登録順に見て、最初に当たったものを使う。
  - mods は完全一致で比べる。
  - shortcuts-inhibit 中は、`disable_inhibit` か `binds.disable_keybind_grabbing` がなければ飛ばす。
- 指の本数やジェスチャーの種類は libinput の swipe/pinch イベントに依存する。Linux 固有。

### `gestures.*` 設定キー（一覧のみ）

`workspace_swipe_distance`、`workspace_swipe_touch`、`workspace_swipe_invert`、`workspace_swipe_touch_invert`、`workspace_swipe_min_speed_to_force`、`workspace_swipe_cancel_ratio`、`workspace_swipe_create_new`、`workspace_swipe_direction_lock`、`workspace_swipe_direction_lock_threshold`、`workspace_swipe_forever`、`workspace_swipe_use_r`、`close_max_timeout`、`scrolling.move_snap_to_grid`、`scrolling.move_snap_cursor`。根拠 `src/config/values/ConfigValues.cpp:487-500`。

## dispatcher

### 仕組み

- `hl.dsp.*` はどれもファクトリで、呼ぶと `HL.Dispatcher` を返す。ファクトリは引数を検査して C closure の upvalue に詰めるだけで、何も実行しない。根拠 `src/config/lua/bindings/LuaBindingsDispatcherUtils.cpp:61-107`。
  - wiki は「dispatcher は table を返す」と書いている（wiki: content/configuring/core/dispatchers.md）。ソースでは userdata。
- `HL.Dispatcher` のメタテーブル。根拠 `LuaBindingsDispatcherUtils.cpp:14-59`。

| 項目 | 内容 |
| --- | --- |
| `__call` | 設定エラー `dispatcher objects cannot be called directly; use hl.dispatch(dispatcher)` を報告し、何もしない |
| `__tostring` | `HL.Dispatcher(<関数名>)` |
| `__metatable` | `"HL.Dispatcher"` で固定 |

- 引数の数が上限を超えると `<name>: expected at most N argument(s), got M` になり、`nil` を返す（`59ab177fb`）。上限は登録表 `src/config/lua/bindings/LuaBindingsDispatchers.cpp:1340-1412` のとおり。
- ファクトリが設定エラーを出したときは 2 通りある。
  - 「table でない」「不正な列挙値」などは `nil` を返す。それを `hl.bind`/`hl.dispatch` に渡すと、さらに「expected a dispatcher」エラーになる。
  - `'<field>' is required` は、エラーを報告したうえで、空文字列か 0 を詰めた dispatcher を返す。例えば `hl.dsp.window.tag({})` は、タグ `""` の dispatcher になる。根拠 `src/config/lua/bindings/LuaBindingsInternal.cpp:275-303`、`:457-475`。
- 引数の型の扱い。根拠 `LuaBindingsInternal.cpp:21-64`、`:305-325`。

| 種類 | 規則 |
| --- | --- |
| 文字列フィールド | 数値は文字列に変える。bool は「なし」扱いになる。例えば `set_prop{value=true}` は `'value' is required` になる |
| 数値フィールド | 数値か数値文字列だけ。それ以外は「なし」 |
| bool フィールド | `nil` 以外で `false` でなければ真。`follow = 0` も真 |
| セレクタ | 文字列、数値（整数に切り捨てて文字列にする）、Lua オブジェクト。それ以外は `<fn>: expected a <kind> object or selector`。消えたオブジェクトは `<fn>: <kind> object is expired` |
| `direction` | `left`/`l`、`right`/`r`、`up`/`u`/`t`、`down`/`d`/`b`。`top`/`bottom` は不可 |
| `action`（toggle） | `toggle`/`""`、`enable`/`on`、`disable`/`off`。それ以外は黙って `toggle` になる |
| 位置引数 | table を期待する関数（`float`、`dpms` など）に文字列を渡すと黙って無視し、既定値で動く。例えば `hl.dsp.dpms("off")` は toggle になる |

- `window` を省略するとフォーカス中のウィンドウが対象になる。一致しないセレクタを渡すと、多くの window 系関数は対象なしとして何もせずに成功を返す。`pass`/`send_*`/`swap{target}`/`focus{window}` だけは `not found` を返す。根拠 `LuaBindingsInternal.cpp:327-343`、`src/config/shared/actions/ConfigActions.cpp:57-59`。

### `hl.dispatch`

```lua
local r = hl.dispatch(hl.dsp.focus({ workspace = "3" }))
if not r.ok then print(r.error, r.level, r.code) end
```

- 引数は `HL.Dispatcher` か Lua 関数。それを引数なしで、watchdog 100ms 付きで呼ぶ。根拠 `src/config/lua/bindings/LuaBindingsToplevel.cpp:328-345`。
- 戻り値は次のとおり。
  - 呼び出しの結果（最初の 1 個）が nil でなければ、型を問わずそのまま返す。
  - nil なら `{ ok=true, pass_event=false }`。`no_op` もこれになる。
  - Lua エラーなら `{ ok=false, error="hl.dispatch: ...", level="error", code="lua_error" }`。
- 不正な引数は `hl.dispatch: dispatcher factory supplied instead of a dispatcher; ...` か `hl.dispatch: expected a dispatcher ...`。設定エラーなので何も返さない。

### ルート `hl.dsp.*`

| 関数 | 引数（既定） | 動作とエラー | 旧名 | 根拠（ファクトリ / 実装） |
| --- | --- | --- | --- | --- |
| `exec_cmd(cmd, rules?)` | `cmd` string、`rules` ウィンドウルールの効果 table（任意）。最大 2 個 | `sh -c` で起動する。`rules` は起動したプロセスの PID に当てる。`cmd` が空なら dispatch 時に `Invalid process string`（error/invalid_argument）、失敗なら `Failed to start process`（error/execution_failed） | `exec` | `LuaBindingsDispatchers.cpp:267-284` / `:181-201` |
| `exec_raw(cmd)` | string | シェルを通さずに起動する。失敗は同上 | `execr` | `:286-294` / `:203-208` |
| `exit()` | なし | 終了イベントを出してコンポジタを止める | `exit` | `:296` / `ConfigActions.cpp:1249` |
| `reload_config()` | なし | 次のループで再読み込みする。読み込み中なら `Cannot trigger a reload while the config is already loading!` | なし | `:301` / `ConfigActions.cpp:1259-1265` |
| `submap(name)` | string | submap の節を参照 | `submap` | `:306-314` / `ConfigActions.cpp:1748` |
| `pass({ window })` | `window` 必須 | 今のバインドを発火させたキーかボタンを、そのウィンドウへ送る。押下と離しはバインドの状態に従う（バインド外では両方を送る）。release も要求する。見つからなければ `hl.pass: window not found`（warning） | `pass` | `:316-324` / `:222-228`、`ConfigActions.cpp:1524-1589` |
| `send_shortcut({ mods, key, window? })` | `mods`、`key` 必須 | 指定したショートカットを送る。`window` がなければ今のフォーカスへ。release も要求する | `sendshortcut` | `:429-441` / `:392-408`、`ConfigActions.cpp:1591-1663` |
| `send_key_state({ mods, key, state, window? })` | `state` は `"down"`、`"up"`、`"repeat"` | `down`/`up` で押下か離しを 1 回送る。`repeat` は押下を 2 回送る。不正な `state` は `send_key_state: 'state' must be "down", "up", or "repeat"` | `sendkeystate` | `:443-467` / `:410-427`、`ConfigActions.cpp:1665-1682` |
| `layout(msg)` | string | フォーカス中のモニタの、表示中ワークスペース（special を開いていれば special）のレイアウトへ送る。下の表を参照 | `layoutmsg` | `:326-334` / `src/layout/LayoutManager.cpp:91-104` |
| `dpms({ action?, monitor? })` | `action` toggle | 有効なモニタの DPMS を切り替える。`monitor` が見つからないと全モニタが対象になる | `dpms` | `:336-350` / `:234-245`、`ConfigActions.cpp:1295-1320` |
| `event(data)` | string | socket2 に `custom>>data` を出す | `event` | `:352-360` / `ConfigActions.cpp:1327` |
| `global(name)` | `"appid:name"` | GlobalShortcuts portal へ press と release を送る。`:` がない、名前が空、未登録のときは黙って成功する。Linux 固有 | `global` | `:362-370` / `ConfigActions.cpp:1684-1701` |
| `force_renderer_reload()` | なし | 全モニタにモニタルールを適用し直す | `forcerendererreload` | `:372` / `ConfigActions.cpp:1267` |
| `force_idle(seconds)` | number | ext-idle-notify のタイマーを経過済みにする。Linux 固有 | `forceidle` | `:377-385` / `ConfigActions.cpp:1322` |
| `release_input_capture()` | なし | 入力キャプチャを解除する。Linux 固有 | `releaseinputcapture` | `:387` / `ConfigActions.cpp:1851` |
| `focus({...})` | 下の表 | | 下の表 | `:1116-1171` |
| `no_op()` | なし | 何もしない | なし | `:1173-1180` |

- `send_shortcut`/`send_key_state` の `key` に書けるもの。根拠 `src/keybinds/Resolver.cpp:44-87`。
  - 9 より大きい数値は keycode として扱う。
  - `code:N` も keycode。
  - `mouse:N` は 272 以上のボタン番号。未満なら `invalid mouse button`。
  - それ以外は keysym 名。今の keymap で keycode を探し、見つからなければ `key not found`、キーボードがなければ `no keyboard`。
  - エラーは `send_shortcut: <理由>`（error/invalid_argument）。
- `mods` も `modMaskFromString`（部分文字列検索）で読む。keycode が 272 以上 352 未満ならマウスボタンとして送る（`ConfigActions.cpp:1593`）。
- wiki は `pass({ window? })` と書き、`window` を任意としている。ソースでは必須で、省略すると `hl.pass: 'window' is required` を報告し、空セレクタの dispatcher になる。
- `hl.exec_cmd(cmd, rules?)`（`hl.dsp` ではない）は即時に起動し、何も返さない（`LuaBindingsToplevel.cpp:297-311`）。

### `hl.dsp.focus`

キーは上から順に見て、最初に見つかったものを使う。根拠 `LuaBindingsDispatchers.cpp:1116-1171`。

| キー | 追加キー | 動作 | エラー | 旧名 |
| --- | --- | --- | --- | --- |
| `direction` | なし | 方向へフォーカスを移す。端を越えれば `binds.window_direction_monitor_fallback` に従って隣のモニタへ。`general:no_focus_fallback` があり、移る先がなければ `Nothing to focus to in direction X`（info）。`binds.movefocus_cycles_*` が効く | 不正な方向は設定エラー `hl.focus: invalid direction` | `movefocus` |
| `monitor` | なし | そのモニタへフォーカスを移す | `hl.focus.monitor: monitor not found`（warning） | `focusmonitor` |
| `workspace` | `on_current_monitor`（false） | ワークスペースへ切り替える。なければ作る。`binds.workspace_back_and_forth` が効く。special なら開く。`on_current_monitor` が真なら、今のモニタへ持ってくる（別モニタで表示中ならモニタ同士で入れ替える） | `Invalid workspace`（warning/no_target） | `workspace`、`focusworkspaceoncurrentmonitor` |
| `window` | なし | そのウィンドウへ移る。必要ならワークスペースも切り替え、カーソルを移す | `hl.focus: window not found`（warning） | `focuswindow`、`focuswindowbyclass` |
| `urgent_or_last` | 真 | urgent なウィンドウ、なければ直前のウィンドウへ | `Window not found`（info） | `focusurgentorlast` |
| `last` | 真 | 履歴で 1 つ前のウィンドウへ | `History too short`（info） | `focuscurrentorlast` |

- どれもなければ `hl.focus: unrecognized arguments. Expected one of: direction, monitor, window, urgent_or_last, last`。この文には `workspace` が載っていない。
- 実装は `ConfigActions.cpp:449-536`、`:538-558`、`:617-644`、`:1027-1106`、`:1140-1170`、`:1215-1222`。

### `hl.dsp.window.*`

すべて `window?` を取る。省略するとフォーカス中のウィンドウ。行番号は `LuaBindingsDispatchers.cpp` のもの。

| 関数 | 引数（既定） | 動作とエラー | 旧名 | 根拠 |
| --- | --- | --- | --- | --- |
| `close({window?})` | | 閉じるよう要求する。`no_close_for` 中なら `can't close window, it's not closeable yet (noclosefor)`（warning） | `killactive`、`closewindow` | `:677` / `ConfigActions.cpp:201-212` |
| `kill({window?})` | | プロセスへ SIGKILL を送る | `forcekillactive`、`killwindow` | `:683` / `:214-222` |
| `signal({signal, window?})` | `signal` 必須 | 1〜31 でなければ `Invalid signal number N` | `signal`、`signalwindow` | `:689-697` / `:224-235` |
| `float({window?, action?})` | toggle | 浮動とタイルを切り替える。浮かせたら前面へ出す | `togglefloating`、`setfloating`、`settiled` | `:699-706` / `:237-268` |
| `fullscreen({window?, mode?, action?, layout_aware?})` | `mode` `"fullscreen"`（`"0"` も可）か `"maximized"`（`"1"` も可）。`action` toggle、set、unset。`layout_aware` true | その mode で切り替える。set と unset は今の状態を見て、必要なときだけ変える。不正な mode や action は設定エラーで `nil` | `fullscreen` | `:708-758` / `:498-531`、`ConfigActions.cpp:341-352` |
| `fullscreen_state({internal, client, action?, layout_aware?, window?})` | `internal`/`client` は -1〜2 で必須。`action` の既定は **set** | 内部状態とクライアントへ伝える状態を別々に設定する。-1 は今の値を保つ。ない値は `'internal' and 'client' are required` で `nil` | `fullscreenstate` | `:760-791` / `:533-565`、`ConfigActions.cpp:354-381` |
| `pseudo({window?, action?})` | toggle | 疑似タイル | `pseudo` | `:793-800` / `:270-285` |
| `move({...})` | 下の表 | | 下の表 | `:802-900` |
| `swap({...})` | 下の表 | | 下の表 | `:902-947` |
| `center({window?})` | | 浮動ウィンドウをモニタ中央へ。浮動でないか fullscreen なら `No floating window found`（info） | `centerwindow` | `:949` / `:646-658` |
| `cycle_next({next?, tiled?, floating?, window?})` | `next` true | ワークスペース内で次か前へフォーカスを移す。`tiled` か `floating` の片方だけ真ならそちらに絞る。`tiled=true` でレイアウトが master か monocle なら、レイアウトメッセージ `cyclenext`/`cycleprev` に置き換える | `cyclenext` | `:955-976` / `:1766-1811` |
| `tag({tag, window?})` | `tag` 必須 | `+t` で付ける、`-t` で外す、印がなければ toggle | `tagwindow` | `:978-987` / `:717-728`、`src/helpers/TagKeeper.cpp:12-40` |
| `clear_tags({window?})` | | 全タグを外す | なし | `:989` / `:730-741` |
| `toggle_swallow()` | 引数 0 | フォーカス中のウィンドウの swallow を切り替える | `toggleswallow` | `:995` / `:1287` |
| `pin({window?, action?})` | toggle | 浮動で fullscreen でないウィンドウだけ。そうでなければ `Window does not qualify to be pinned`（warning） | `pin` | `:999-1006` / `:287-339` |
| `bring_to_top()` | 引数 0 | フォーカス中のウィンドウを前面へ | `bringactivetotop` | `:1008` / `:633-635` |
| `alter_zorder({mode, window?})` | `mode` 必須 | `top` か `bottom`。それ以外は `Bad z-order position: X`（error） | `alterzorder` | `:1013-1022` / `:766-778` |
| `set_prop({prop, value, window?})` | 両方必須（文字列か数値） | 下の prop 一覧を参照 | `setprop` | `:1024-1035` / `:816-972` |
| `deny_from_group({action?})` | toggle | フォーカス中のウィンドウの group を deny にする。`window` は受け付けない | `denywindowfromgroup` | `:1037-1043` / `:1508-1522` |
| `drag()` | 引数 0 | 押下時に**カーソル下の**ウィンドウのドラッグ移動を始め、離したときに終える。カーソル下にウィンドウがなければ `pass_event=true` | `bindm` + `movewindow` | `:1045` / `:665-667`、`ConfigActions.cpp:1703-1746` |
| `resize()`、`resize({keep_aspect_ratio})` | | 対話的なサイズ変更（drag と同じ流れ）。`keep_aspect_ratio` が true なら比率を保ち、false なら比率を保たない。省略するとウィンドウの設定に従う | `bindm` + `resizewindow` | `:1050-1080` / `:669-675` |
| `resize({x, y, relative?, window?})` | `relative` false | サイズを設定する。`relative` なら差分。fullscreen なら `Window is fullscreen`（warning）。絶対値が 1 未満なら `Invalid size`（error） | `resizeactive`、`resizewindowpixel` | 同上 / `ConfigActions.cpp:681-700` |

- `resize` が認識できない引数を受けたときのエラー文は `hl.focus: unrecognized arguments...` で、関数名が間違っている（`:1079`）。
- wiki は `drag()` を「アクティブウィンドウを動かす」と書いている（wiki: content/configuring/core/binds/devices/mouse.md）。ソースはカーソル下のウィンドウを動かす（`ConfigActions.cpp:1736`）。
- wiki は `group.move_window({ window?, forward? })` と書いている。ソースは `window` を読まない。

#### `window.move`

キーは上から順に見て、最初に見つかったものを使う。根拠 `LuaBindingsDispatchers.cpp:802-900`。

| キー | 追加キー（既定） | 動作 | 旧名 |
| --- | --- | --- | --- |
| `direction` | `group_aware`（false） | レイアウト上で方向へ動かす。fullscreen なら `Can't move fullscreen window`（warning）。`group_aware` が真なら、group への出入りも含めて動かす | `movewindow`、`movewindoworgroup` |
| `x` と `y`（両方） | `relative`（false） | 浮動ウィンドウを座標へ（relative なら差分だけ）動かす。タイルなら何もしない（`src/layout/LayoutManager.cpp:106-111`）。fullscreen なら `Window is fullscreen` | `moveactive`、`movewindowpixel` |
| `workspace` | `follow`（true） | ワークスペースへ送る。なければ作る。`follow=false` なら送るだけで、元のワークスペースのフォーカスを保つ | `movetoworkspace`、`movetoworkspacesilent` |
| `monitor` | `follow`（true） | そのモニタで表示中のワークスペースへ送る。モニタがなければ `Invalid monitor / monitor doesn't exist`（error） | `movewindow mon:` |
| `into_group` | 方向文字列 | 方向にある group へ入れる。lock 中なら何もしない | `moveintogroup` |
| `into_or_create_group` | 方向文字列 | 方向のウィンドウに group がなければ作ってから入れる | `moveintoorcreategroup` |
| `out_of_group` | 方向文字列か `true` | group から出す。不正な方向文字列は方向なしとして扱う。lock 中なら `Groups locked`（info）、group 外なら `Window not in a group`（warning） | `moveoutofgroup` |

- どれもなければ `hl.window.move: unrecognized arguments. Expected one of: direction, x+y(+relative), workspace, into_group, out_of_group`。
- `x` だけを指定すると後のキーへ進み、最終的にこのエラーになる。
- 実装は `ConfigActions.cpp:383-447`、`:560-574`、`:702-715`、`:1403-1506`、`:1813-1849`。

#### `window.swap`

| キー | 動作 | エラー | 旧名 |
| --- | --- | --- | --- |
| `direction` | 方向のウィンドウと入れ替える | `No window to swap with in that direction`（info）、fullscreen なら warning | `swapwindow` |
| `target`、`with`、`other`（この順で見る） | 指定したウィンドウと入れ替える | `hl.window.swap: target window not found`（warning）、自分自身なら `Can't swap a window with itself` | `swapwindow`（セレクタ指定） |
| `next = true` | 巡回順で次のウィンドウと入れ替え、フォーカスはそのまま | `No window to swap with`（info） | `swapnext` |
| `prev = true` | 前のウィンドウと入れ替える | 同上 | `swapnext prev` |

- `next=false` は `prev` と同じにはならない。次のキーへ進む。根拠 `LuaBindingsDispatchers.cpp:902-947`、`ConfigActions.cpp:576-615`、`:743-764`。
- wiki に `with`/`other` という別名は載っていない。

#### `window.set_prop` の prop

根拠 `ConfigActions.cpp:816-972`。

| 種類 | prop |
| --- | --- |
| サイズ（式） | `max_size`, `min_size` |
| 色 | `active_border_color`, `inactive_border_color`（スペースで区切った色と `Ndeg`、`-1`） |
| 不透明度（float） | `opacity`, `opacity_inactive`, `opacity_fullscreen` |
| 不透明度の上書き（int を bool として） | `opacity_override`, `opacity_inactive_override`, `opacity_fullscreen_override` |
| bool | `allows_input`, `decorate`, `focus_on_activate`, `keep_aspect_ratio`, `nearest_neighbor`, `no_anim`, `no_blur`, `no_dim`, `no_focus`, `no_max_size`, `no_shadow`, `no_glow`, `no_wobble`, `no_shortcuts_inhibit`, `dim_around`, `opaque`, `force_rgbx`, `sync_fullscreen`, `immediate`, `xray`, `render_unfocused`, `no_follow_mouse`, `no_screen_share`, `no_vrr`, `no_auto_hdr`, `persistent_size`, `stay_focused` |
| int | `idle_inhibit`, `border_size`, `rounding`, `scroll_mouse`, `scroll_touchpad` など。型はルール側の定義に従う（未確認の細部あり） |
| float | `rounding_power` |
| string | `animation` |

- 値の書き方。
  - どの型でも `"unset"` で上書きを外す。
  - bool は `"toggle"` か真偽を表す文字列。
  - 数値は `"relative N"` で差分。
- 不正な prop は `Invalid prop name`（error）。解析の例外は `Error parsing prop value: ...`。
- `max_size`/`min_size` の式が読めないとき、`catch (std::exception&)` で捕まらない `const char*` を throw する（`:831`、`:840`）。どう扱われるかは未確認で、落ちる可能性がある。

### `hl.dsp.workspace.*`

| 関数 | 引数 | 動作とエラー | 旧名 | 根拠 |
| --- | --- | --- | --- | --- |
| `rename({workspace, name?})` | `workspace` 必須 | 表示名を変える。`name` がなければ `""`。ワークスペースの探索は単純な照合だけで（`name:`、`special`、`special:x`、数値、名前）、相対指定は使えない。見つからなければ `hl.workspace.rename: no such workspace`（warning） | `renameworkspace` | `LuaBindingsDispatchers.cpp:1257-1271` / `:1202-1208`、`src/workspace/query/Query.cpp:40-95` |
| `change_id({workspace, id})` | 両方必須。`id` は 1〜2^32-2 | 番号付きワークスペースの ID を変える。範囲外は設定エラー `bad id` で `nil`。名前付きなら `cannot change id of workspace with a managed id`。使用中なら `ID is taken`（warning） | なし | `:1273-1287` / `:1210-1218`、`ConfigActions.cpp:1117-1127` |
| `move({monitor, workspace?})` | `monitor` 必須 | ワークスペースをモニタへ移す。`workspace` がなければ、フォーカス中のモニタで表示中のもの。存在するワークスペースだけ（`Workspace not found`） | `moveworkspacetomonitor`、`movecurrentworkspacetomonitor` | `:1289-1306` / `:1220-1240` |
| `show({workspace})` | `workspace` | そのモニタでワークスペースを表示するが、フォーカスは移さない。存在するものだけ。`workspace` を省略すると空の optional を参照する（落ちる可能性がある。未確認） | なし | `:1330-1338` / `:1320-1328` |
| `swap_monitors({monitor1, monitor2})` | 両方必須 | 2 つのモニタの表示中ワークスペースを入れ替える | `swapactiveworkspaces` | `:1308-1319` / `:1243-1249` |
| `toggle_special(name?)` | 位置引数の文字列 | `special:<name>` を開閉する。なければ作る。`nil` なら `special:special`。`"special:foo"` を渡すと `special:special:foo` になる | `togglespecialworkspace` | `:1251-1255` / `:1182-1200`、`src/workspace/WorkspaceUtils.hpp:8-10` |

### `hl.dsp.group.*`

| 関数 | 引数（既定） | 動作とエラー | 旧名 | 根拠 |
| --- | --- | --- | --- | --- |
| `toggle({window?})` | | group を作るか解く。fullscreen なら先に解除する | `togglegroup` | `:100` / `ConfigActions.cpp:974-988` |
| `next({window?})` / `prev({window?})` | | group 内で次か前を表示する。group 外なら `Window is not in a group`（warning）、1 個だけなら `Only one window in group`（info） | `changegroupactive f/b` | `:106-118` / `:990-1004` |
| `active({index, window?})` | `index` 必須 | 1 始まり。0 以下なら最後。group の数を超えると `Index out of range`（error） | `changegroupactive N` | `:132-140` / `:1006-1025` |
| `move_window({forward?})` | `forward` true | フォーカス中のウィンドウを group 内で前後に入れ替える | `movegroupwindow` | `:120-130` / `:1444-1458` |
| `lock()`、`lock({window?, all?, action?})` | toggle | `all` が真なら全 group の lock（socket2 `lockgroups`）。そうでなければ、そのウィンドウの group。group 外なら `Window not in a group`、ウィンドウがなければ `No window found`（info） | `lockgroups`、`lockactivegroup` | `:142-168` / `:1332-1365` |
| `lock_active({action?})` | toggle | deprecated の警告を出したうえで、アクティブウィンドウの group の lock | `lockactivegroup` | `:170-180` |

- wiki は `lock({ all?, action? })` を「全 group の lock」と書いている。ソースでは `all=true` のときだけそうなる。

### `hl.dsp.cursor.*`

| 関数 | 引数 | 動作とエラー | 旧名 | 根拠 |
| --- | --- | --- | --- | --- |
| `move({x, y})` | 両方必須 | カーソルを全体座標の (x, y) へ移す | `movecursor` | `:90-98` / `ConfigActions.cpp:1243-1247` |
| `move_to_corner({corner, window?})` | `corner` 必須 | 0=左下、1=右下、2=右上、3=左上。範囲外は `Corner must be 0 - 3`（error） | `movecursortocorner` | `:80-88` / `:660-679` |

### 旧 hyprlang の名前で、Lua に対応がないもの

`workspaceopt` は削除された。`setignoregrouplock` は以前から何もしない。対応表の出典は `git show a9902ea65^:src/config/legacy/DispatcherTranslator.cpp`（796-868 行）。

### `hl.dsp.layout(msg)` のメッセージ

- 内部では、浮動側のアルゴリズムが何もせずに成功を返し、その後タイル側のアルゴリズムへ渡す。根拠 `src/layout/algorithm/Algorithm.cpp:114-118`、`src/layout/algorithm/ModeAlgorithm.cpp:13-15`。
- 対象は、フォーカス中のモニタで表示中のワークスペース（special を開いていれば special）。
- 引数は dwindle と scrolling がスペース区切り、master と monocle が空白区切り。
- Lua で作ったカスタムレイアウトへのメッセージは provider に渡る（`src/config/lua/layout/LuaLayoutProvider.cpp:91`。[queries-layouts.md](queries-layouts.md)）。

**dwindle**（`src/layout/algorithm/tiled/dwindle/DwindleAlgorithm.cpp:676-767`）

| メッセージ | 引数 | 動作 |
| --- | --- | --- |
| `togglesplit` | なし | 分割方向を切り替える。できなければ `can't togglesplit in the current workspace`（warning） |
| `swapsplit` | なし | 分割の左右（上下）を入れ替える |
| `rotatesplit` | `[angle=90]` | 分割を回転する。整数でなければ `Invalid angle argument` |
| `movetoroot` | `[window] [unstable]` | ルートの子へ移す。第 2 引数が `unstable` でなければ stable |
| `preselect` | `u`/`t`/`d`/`b`/`r`/`l`（先頭の文字で判定） | 次に開くウィンドウの分割方向を 1 回だけ指定する。それ以外の文字ならリセット。引数がなければ `No direction for preselect` |
| `splitratio` | `<±delta か値> [exact]` | 親の分割比を変える。範囲は 0.1〜1.9 に丸める |
| その他 | | `Unknown dwindle layoutmsg: ...`（error） |

**master**（`src/layout/algorithm/tiled/master/MasterAlgorithm.cpp:520-880`）

| メッセージ | 引数 | 動作 |
| --- | --- | --- |
| `swapwithmaster` | `[master/child/auto] [ignoremaster]` | master と入れ替える |
| `focusmaster` | `[master/previous/auto]` | master へフォーカスを移す。すでに master なら、引数に従って次の動作をする |
| `cyclenext` / `cycleprev` | `[noloop]` | 巡回する |
| `swapnext` / `swapprev` | `[noloop]` | 入れ替える |
| `addmaster` / `removemaster` | なし | master の数を増減する |
| `orientationleft/right/top/bottom/center` | なし | 向きを設定する |
| `orientationnext` / `orientationprev` | なし | 向きを巡回する |
| `orientationcycle` | `[left top right bottom center ...]` | 指定した向きの中で巡回する |
| `mfact` | `<delta>` か `exact <value>` | master の比率。0.05〜0.95 に丸める。数値でなければ `bad ratio` |
| `rollnext` / `rollprev` | なし | スタックを回転する |
| その他 | | `Unknown master layoutmsg: ...`（error） |

**scrolling**（`src/layout/algorithm/tiled/scrolling/ScrollingAlgorithm.cpp:1165-1712`）

| メッセージ | 引数 | 動作 |
| --- | --- | --- |
| `move` | `+col`/`col`/`-col` か `±px` | テープを動かす |
| `colresize` | `all <幅>`、`+conf`/`-conf`、`±delta`、`<幅>` | 列の幅を変える |
| `fit` | `active`/`expand`/`all`/`toend`/`tobeg`/`visible` | 列を画面に合わせる |
| `focus` | 方向 | フォーカスを移す。`scrolling:wrap_focus` で端を回り込む |
| `promote` | なし | 自分の列へ出す |
| `expel` | なし | 列の最後のウィンドウを新しい列へ出す。1 個しかなければ `column has only one window` |
| `consume` | なし | **次の**列の先頭のウィンドウを今の列へ取り込む |
| `consume_or_expel` | `prev`/`next` | 列に複数あれば出し、1 個なら隣の列へ入る |
| `swapcol` | `l`/`r` | 列を入れ替える。`scrolling:wrap_swapcol` が 1 のときだけ回り込む |
| `center` | なし | 列を中央へ |
| `inhibit_scroll` | `[0/false/その他]` | 引数なしで toggle |
| `fit_into_view` | なし | 列が全部見えるようにする |
| その他 | | `no such layoutmsg for scrolling`（error） |

- wiki は `consume` を「前の列へ入れる」と書いている（wiki: content/configuring/layouts/scrolling-layout.md）。ソースは次の列から取り込む。
- wiki は master の `mfact exact` を 0.0〜1.0 と書いている。ソースは 0.05〜0.95 に丸める。

**monocle**（`src/layout/algorithm/tiled/monocle/MonocleAlgorithm.cpp:191-208`）: `cyclenext`、`cycleprev`。その他は `Unknown monocle layoutmsg: ...`。

## セレクタ

### ウィンドウ

- 文字列は前後の空白を除いてから、次の順に判定する。根拠 `src/desktop/state/ViewQuery.cpp:96-228`。

| 形 | 意味 | 一致方法 |
| --- | --- | --- |
| `active...` で始まる | フォーカス中のウィンドウ | `activewindow` も `activefoo` も同じ |
| `floating...` / `tiled...` で始まる | フォーカス中のウィンドウと同じワークスペースにある、最初の浮動（またはタイル）ウィンドウ | フォーカスがなければ nil |
| `class:<re>` | 現在の class | RE2 FullMatch |
| `initialclass:<re>` | 最初の class | 同上 |
| `title:<re>` | 現在の title | 同上 |
| `initialtitle:<re>` | 最初の title | 同上 |
| `tag:<re>` | タグのどれか | 同上 |
| `stableid:<hex>` | stable ID | 16 進（`0x` なし）の完全一致 |
| `address:0x<hex>` | アドレス | 小文字 16 進の文字列で完全一致 |
| `pid:<n>` | PID | 文字列で完全一致 |
| 接頭辞なし | **class の正規表現** | RE2 FullMatch |

- 候補は mapped のウィンドウだけで、一覧の順に見て最初に当たったものを返す。
- `negative:` はウィンドウセレクタでは使えない。wiki は正規表現セレクタで使えると書いている（wiki: content/configuring/selectors.md）が、ソースでは class 正規表現 `negative:...` として扱われる。`negative:` を解釈するのはルールだけ（`src/desktop/rule/matchEngine/RegexMatchEngine.cpp:7`）。
- `HL.Window` を渡すと `address:0x<hex>` に変換する（`src/config/lua/bindings/LuaBindingsInternal.cpp:213-235`）。
- 数値を渡すと整数文字列になり、class 正規表現として扱われる。

### ワークスペース

- 文字列は次の順に判定する。根拠 `src/state/workspace/Resolver.cpp:117-343`。

| 形 | 意味 |
| --- | --- |
| `special` | `special:special` |
| `special:<name>` | 名前付き special。`special:` だけなら無効 |
| `name:<name>` | 名前付きワークスペース。名前が数値なら無効 |
| `empty`+`m`/`n`（例 `empty`、`emptym`、`emptyn`、`emptymn`） | 窓が 0 個か存在しない、最初の番号。`n` なら今の番号の次から探す。`m` なら、ルールで他のモニタに固定された番号を除く。回り込みはしない |
| `prev`, `previous` | 履歴で直前のワークスペース |
| `previous_per_monitor` | そのモニタでの直前のワークスペース |
| `next` | 今の番号 + 1 |
| `r+N` / `r-N` / `r~N` | 今のモニタで番号を数える。存在しない番号も含め、他のモニタにある番号とルールで他のモニタに固定された番号は除く。今のモニタの名前付きワークスペースも順序に入る。`~` は 1 始まりの絶対位置 |
| `m+N` / `m-N` / `m~N` | 今のモニタに存在するワークスペースを数える（名前付きを作成の新しい順、続いて番号付きを昇順）。相対指定は回り込む。`~` は範囲内に丸める |
| `e+N` / `e-N` / `e~N` | `m` と同じ規則で、全モニタを対象にする |
| `+N` / `-N` | 今の番号 ± N。最小は 1。今のワークスペースに番号がなければ無効 |
| `[` か `]` を含む | 無効（`Resolver cannot take workspace filters`） |
| 数値 | ID。1〜2^31-1。0 は無効 |
| その他 | 名前付きワークスペース（`name:` なしでも可） |

- `empty...` と `special:...` で始まる名前は `name:` を付けないと指せない。
- wiki はワークスペースフィルタ（`r[2-4] w[t1]` など）を、ワークスペースの参照方法として挙げている（wiki: content/configuring/selectors.md）。dispatcher のセレクタではフィルタを使えない。フィルタはワークスペースルールの条件として使い、構文は同じ（`src/workspace/filter/WorkspaceFilterHL.cpp`。[rules.md](rules.md)）。
- wiki に `next`、`prev`、`name:` は載っていない。wiki の `empty` は「回り込む」と書いているが、ソースは回り込まない。
- 解決した後の扱いは dispatcher ごとに違う。

| 扱い | dispatcher |
| --- | --- |
| 存在しなければ作る | `focus{workspace}`、`window.move{workspace}`、`toggle_special` |
| 存在するものだけ | `workspace.show`、`workspace.move` |
| 相対指定なしの単純な照合（`src/workspace/query/Query.cpp:40-95`） | `workspace.rename`、`workspace.change_id` |

- `HL.Workspace` を渡すと、名前付きなら `name:<name>`、それ以外は addressable 名に変換する（`src/workspace/query/Query.cpp:11-16`、`LuaBindingsInternal.cpp:190-211`）。

### モニタ

- 文字列は次の順に判定する。基準はフォーカス中のモニタ。根拠 `src/state/MonitorQueryCore.cpp:196-262`。

| 形 | 意味 |
| --- | --- |
| `current` | フォーカス中のモニタ |
| `l`/`r`/`u`/`d`/`t`/`b`/`left`/`right`/`up`/`down`/`top`/`bottom` | その方向で接しているモニタ |
| `+N` / `-N` | モニタ一覧の順で相対位置。回り込む。モニタが 1 台ならそれ |
| 数値 | モニタ ID。0 以上、台数未満 |
| `desc:<prefix>` | description か short description の前方一致（`src/output/Monitor.cpp:1152-1162`） |
| その他 | 出力名（例 `DP-1`）の完全一致 |

- `HL.Monitor` を渡すと名前に変換する（`LuaBindingsInternal.cpp:167-187`）。
- wiki の Direction 節は方向を `l/left`、`r/right`、`u/up`、`d/down` と書いている。モニタセレクタではソースが `t`/`b`/`top`/`bottom` も受け付ける。dispatcher の `direction` 引数は `t`/`b` を受け付けるが、`top`/`bottom` は受け付けない。

## `hyprctl dispatch`

- `hyprctl dispatch '<Lua 式>'` は `return hl.dispatch(<Lua 式>)` を eval（watchdog 250ms）する。
- 出力は、成功なら `ok`、失敗なら `error:`/`warning:`/`info:` の行。出力が `ok` でなく、式に `(` もないときは、旧 hyprlang 構文と見て `→ Note: dispatch in lua is a shorthand for hl.dispatch(...)` を足す。
- 根拠 `src/ipc/s1/Commands.cpp:1340-1358`、`src/config/lua/ConfigManager.cpp:852-927`。

```sh
hyprctl dispatch 'hl.dsp.submap("reset")'
```

## wiki・stub とソースの食い違い（まとめ）

| 項目 | wiki / stub | ソース |
| --- | --- | --- |
| `hl.unbind` の大文字小文字 | 区別する（`_index.md`） | 空白を除き小文字にして比べる。全 submap から消す |
| dispatcher の型 | table を返す（`dispatchers.md`） | userdata `HL.Dispatcher` |
| `pass` の `window` | 任意 | 必須 |
| `window.drag()` の対象 | アクティブウィンドウ（`mouse.md`） | カーソル下のウィンドウ |
| `mouse = true` | drag と resize に必要（`mouse.md`） | 動作に影響しない（排他チェックと hotkey の衝突判定だけ） |
| `group.move_window` の `window` | 受け付ける | 読まない |
| `opts.mouse`、`opts.auto_consuming` | stub にない | ある |
| `scale`（gesture） | [0.1-10] | [-10,-0.1]∪[0.1,10] |
| live gesture のイベント | `phase`/`direction` がない。pinch の `scale` は正負で向きを表す | `phase`/`direction` がある。`scale` は生の倍率（未確認） |
| `GestureSpec.action` | stub は `string|function` | table も受け付ける |
| submap の自動 reset の例 | `hl.dsp.submap("submapB","reset",fn)` | `hl.define_submap` の誤記 |
| ワークスペースフィルタ | 参照方法の 1 つ（`selectors.md`） | dispatcher では拒否する |
| `negative:` | 正規表現セレクタで使える | ウィンドウセレクタでは使えない |
| `empty` | 回り込む | 回り込まない |
| scrolling の `consume` | 前の列へ入れる | 次の列から取り込む |
| master の `mfact exact` | 0.0〜1.0 | 0.05〜0.95 に丸める |
