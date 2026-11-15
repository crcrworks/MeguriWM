# Hyprland の Lua 設定（調査）

- 調査日: 2026-11-15
- 目的: MeguriWM に Lua の設定を実装する。仕様は Hyprland に合わせ、同じ機能を持つものは Hyprland の設定をそのまま流用できる形を目指す。この文書は、その前提として Hyprland の仕様をまとめたものである。MeguriWM 側の方針は [§6](#6-実装の方針) にある。2026-11-15 に 4 点を決め（§6.1）、残りは §6.2 に挙げた。実装は [config.md](../development/config.md) にあり、§6.2 の項目で実装で選んだことは、その「実装で選んだこと」にまとめた。
- 参照したもの:
  - Hyprland [hyprwm/Hyprland](https://github.com/hyprwm/Hyprland) `0767f6347`（2026-11-13、0.57.0）。ローカルのクローンを fetch し、origin と同じであることを確かめた。
  - hyprutils [hyprwm/hyprutils](https://github.com/hyprwm/hyprutils) `ab978a3`（2026-11-10）。アニメーションの曲線と、設定ファイルのパスの探索がある。
  - Hyprland wiki [hyprwm/hyprland-wiki](https://github.com/hyprwm/hyprland-wiki) `3d598ab`（2026-11-13）。
  - LuaLS 用の型スタブ `hl.meta.lua`。Hyprland のビルドが `meta/generateLuaStubs.py` で生成するもので、リポジトリには入っていない。同じコミットで生成した（2022 行）。文中の `hl.meta.lua:行` は、この出力の行番号である。
- 行番号は上の版のもの。パスは、断りがなければ Hyprland リポジトリからの相対パスである。wiki のページは `wiki: content/...` と書く。
- ソースを正とした。wiki とソースの食い違いは、各ページの末尾に表にした。主なものは [§7](#7-wiki-とソースの主な食い違い) にまとめた。

詳細は次の 5 ページにある。

| ページ | 内容 |
|---|---|
| [runtime.md](hyprland-lua-config/runtime.md) | 設定ファイルの場所、Lua 5.5 と標準ライブラリ、`require`、リロード、エラー処理、実行時間の制限、`hl.on`（イベント）、`hl.timer`、`hl.env`、`hl.exec_cmd`、`hyprctl eval` / `dispatch` |
| [binds.md](hyprland-lua-config/binds.md) | `hl.bind` のキー文字列と照合の規則、オプション、submap、ジェスチャー、すべての dispatcher（`hl.dsp.*`）、レイアウトへのメッセージ、ウィンドウ・ワークスペース・モニタのセレクタ |
| [options.md](hyprland-lua-config/options.md) | `hl.config` の意味、値の型（色、グラデーション、隙間など）、全 408 キー、`hl.curve` / `hl.animation` とアニメーションの木、`hl.monitor`、`hl.device` |
| [rules.md](hyprland-lua-config/rules.md) | `hl.window_rule`（match、効果、評価の順序）、`hl.layer_rule`、`hl.workspace_rule`（ワークスペース条件の文法） |
| [queries-layouts.md](hyprland-lua-config/queries-layouts.md) | `hl.get_*`、`HL.Window` などのオブジェクト、カスタムレイアウト（`hl.layout.register`）、通知 |

---

## 1. 結論

1. **Hyprland の設定は Lua 5.5 のスクリプトである。** `~/.config/hypr/hyprland.lua` を上から実行し、グローバルの `hl` の関数を呼んで、設定値、キーバインド、ルールなどを登録する。テーブルを返して宣言する形ではない。Lua の設定は 2026-04-26 に入り（`5ba33f846`）、2026-07-22 に hyprlang の設定が消えた（`a9902ea65`）。2026-11-09 の `6170b35b3` は、残っていた hyprlang への参照を消したものである。
2. **API は 1 つの名前空間 `hl` にまとまっている。** 約 50 の関数、53 の dispatcher（`hl.dsp.*`）、36 のイベント、408 の設定キーがある（[§3](#3-api-の一覧)）。
3. **誤りに寛容である。** `hl.*` の引数や値の誤りの多くは、Lua のエラーにせず、記録して処理を続ける。未知のキー、型の違い、範囲外の値は、そのキーだけを捨てる。設定の一部が使えなくても、残りは効く。Lua のエラーを投げるのは、`luaL_check*` で型を確かめている一部の引数だけである（[runtime.md §5](hyprland-lua-config/runtime.md#5-エラー処理)）。
4. **リロードは全部やり直す。** Lua のステートを作り直し、全設定値を既定に戻し、バインド・ルール・タイマー・イベントの購読を消してから、設定ファイルを最初から実行する。差分の適用ではない。主設定ファイルに構文エラーがあれば、何も変えずに前の設定を残す（[runtime.md §4](hyprland-lua-config/runtime.md#4-リロード)）。
5. **コールバックには実行時間の制限がある。** 設定全体 1500ms、バインド 100ms、イベント・タイマー・カスタムレイアウト 50ms、`hyprctl eval` 250ms である。10000 命令ごとに時刻を見て、超えたら Lua のエラーにする。C 関数の中（`os.execute` など）では止まらない。サンドボックスはなく、`os` と `io` も使える。
6. **名前の体系は macOS のものにする（[§6.1](#61-決めたこと)）。** Hyprland のキー名は xkb の keysym 名、マウスボタンは Linux evdev の番号（左は 272）、`class` は Wayland の app ID、モニタはコネクタ名（`DP-1`）で、どれも macOS に同じものはない。MeguriWM では、キー名を仮想キーコードの名前（`kVK_` の後ろ）、マウスボタンを `CGMouseButton` の番号（左は 0）、`class` をバンドル ID にする。英字、数字、`space`、`Return` などは、大文字小文字を区別しないので Hyprland の名前のまま当たるが、矢印（`left` → `LeftArrow`）とマウスボタンは書き直しが要る（[§5.1](#51-名前と単位)）。座標は論理座標で原点が左上なので、macOS のグローバルなポイント座標にそのまま対応する。
7. **修飾キーの `SUPER` は、既定で Option にする（[§6.1](#61-決めたこと)）。** Hyprland の設定は `SUPER` を主な修飾キーにする。Option にしておけば、Hyprland の設定のバインドが、macOS の Command のショートカット（コピー、ペースト、終了など）を奪わない。設定で Command に変えられるようにする。
8. **MeguriWM の今の機能は、ほぼそのまま Lua の API に載る。** dwindle、隙間、ボーダー、アニメーション、ワークスペース、キー操作を、Hyprland の既定値と dispatcher の意味に合わせてきたためである（[§4](#4-meguriwm-の今の機能との対応)）。大きく違うのは、ワークスペースの範囲（Space ごとに 10 個）である。リサイズの向きは今は違うが、Hyprland に合わせる（[§6.1](#61-決めたこと)）。
9. **キーを消費するかは、性能を優先して、バインドを実行する前に決める（[§6.1](#61-決めたこと)）。** Hyprland は、バインドを実行してから、その結果（`pass_event`、`auto_consuming`）でキーをアプリへ渡すかを決める。MeguriWM のイベントタップのコールバックは、Lua も IPC も呼ばずに、バインドの表とフラグだけでその場で決める。Lua の関数が返す `pass_event` と、`auto_consuming` には対応しない。
10. **wiki はソースと食い違う所が多い。** wiki の例には、Lua の構文エラーになるものや、ソースが読まないフィールド（`hl.animation` の `curve`）を使うものがある。実装の根拠はソースにする（[§7](#7-wiki-とソースの主な食い違い)）。

---

## 2. 設定ファイルの例

MeguriWM がすでに持つ機能だけを、Hyprland の書き方で書くと次のようになる。名前は [§6.1](#61-決めたこと) で決めた macOS のものである。値はすべて Hyprland の既定値で、MeguriWM の今の固定値と同じである。

```lua
hl.config({
    general = {
        gaps_in     = 5,
        gaps_out    = 20,
        border_size = 1,
        col = {
            active_border   = "0xffffffff",
            inactive_border = "0xff444444",
        },
        layout = "dwindle",
    },
    animations = { enabled = true },
})

hl.animation({ leaf = "global", enabled = true, speed = 8, bezier = "default" })

local mod = "SUPER" -- 既定では Option

for _, d in ipairs({ { "h", "left" }, { "j", "down" }, { "k", "up" }, { "l", "right" } }) do
    hl.bind(mod .. " + " .. d[1], hl.dsp.focus({ direction = d[2] }))
    hl.bind(mod .. " + SHIFT + " .. d[1], hl.dsp.window.swap({ direction = d[2] }))
end

hl.bind(mod .. " + SHIFT + Space", hl.dsp.window.float({ action = "toggle" }))

hl.bind(mod .. " + Equal", hl.dsp.window.resize({ x = 150, y = 150, relative = true }), { repeating = true })
hl.bind(mod .. " + Minus", hl.dsp.window.resize({ x = -150, y = -150, relative = true }), { repeating = true })

for i = 1, 10 do
    local key = i % 10 -- 10 は 0 のキー
    hl.bind(mod .. " + " .. key, hl.dsp.focus({ workspace = i }))
    hl.bind(mod .. " + SHIFT + " .. key, hl.dsp.window.move({ workspace = i }))
end

hl.bind(mod .. " + mouse:0", hl.dsp.window.drag(), { mouse = true })   -- 左ボタン（Hyprland では mouse:272）
hl.bind(mod .. " + mouse:1", hl.dsp.window.resize(), { mouse = true }) -- 右ボタン（Hyprland では mouse:273）
```

- Hyprland の設定と違うのは、マウスボタンの番号だけである。`SUPER` は既定で Option になる。`h`、`Space`、`Equal`、`Minus` などのキー名は、大文字小文字を区別しないので、Hyprland の keysym 名としても同じキーに当たる。
- リサイズの 2 行は、Hyprland の向きで動く（[§6.1](#61-決めたこと) の 4）。今の MeguriWM の Option + = / - とは、左上のタイルでは同じで、右や下にあるタイルでは逆になる。
- ファイルは上から順に実行する。`hl.config` は何度呼んでもよく、書いたキーだけを上書きする。入れ子のテーブルと `["general.gaps_in"] = 5` のようなドット区切りのキーは、どちらも書ける（[options.md §1](hyprland-lua-config/options.md#1-hlconfigtbl)）。
- `hl.dsp.*` は「操作」を表す値（userdata の `HL.Dispatcher`）を作るだけで、実行はしない。`hl.bind` に渡すと、キーを押したときに実行する。その場で実行するには `hl.dispatch(...)` を使う。
- `hl.bind` の第 2 引数には Lua の関数も渡せる。関数は引数なしで呼ばれる。
- `example/hyprland.lua`（Hyprland の既定の設定。ファイルがないときに書き出される）は、ほかに `hl.monitor`、`hl.env`、`hl.curve`、`hl.gesture`、`hl.device`、`hl.window_rule`、メディアキーのバインドを使う。

---

## 3. API の一覧

グローバルの `hl` の中身である。`hl.meta.lua:912-1058` の `HL.API` と、ソースの登録関数（`src/config/lua/bindings/LuaBindingsRegistration.cpp:31-54`）で確かめた。

| 分類 | 関数 | 内容 | 詳細 |
|---|---|---|---|
| 設定値 | `hl.config(tbl)`、`hl.get_config(key)` | 408 個の設定キーの読み書き | [options.md](hyprland-lua-config/options.md) |
| アニメーション | `hl.curve(name, spec)`、`hl.animation(spec)` | ベジエとスプリングの曲線、アニメーションの木の各葉の設定 | [options.md §4](hyprland-lua-config/options.md#4-アニメーション) |
| キーバインド | `hl.bind(keys, dsp, opts)`、`hl.unbind(keys)`、`hl.define_submap(name, [reset,] fn)`、`hl.get_current_submap()`、`hl.is_key_down(key)` | バインドの登録と削除、submap。`hl.bind` は `HL.Keybind` を返す | [binds.md](hyprland-lua-config/binds.md) |
| ジェスチャー | `hl.gesture(spec)` | タッチパッドのスワイプとピンチ。Lua の関数で途中経過も受けられる | [binds.md](hyprland-lua-config/binds.md#ジェスチャー-hlgesture) |
| 操作 | `hl.dispatch(dsp)`、`hl.dsp.*`（直下 17、`window` 21、`workspace` 6、`group` 7、`cursor` 2） | ウィンドウ、ワークスペース、グループ、カーソルの操作。旧 hyprlang の dispatcher に当たる | [binds.md](hyprland-lua-config/binds.md#dispatcher) |
| ルール | `hl.window_rule(spec)`、`hl.layer_rule(spec)`、`hl.workspace_rule(spec)` | ウィンドウを開くときと、状態が変わるたびに当てる規則。ハンドルを返し、`set_enabled` で切り替えられる | [rules.md](hyprland-lua-config/rules.md) |
| 出力と入力の機器 | `hl.monitor(spec)`、`hl.device(spec)`、`hl.permission(...)` | モニタの規則、デバイスごとの入力設定、権限 | [options.md §5–7](hyprland-lua-config/options.md#5-hlmonitorspec) |
| イベント | `hl.on(event, fn)` | 36 のイベント（`window.open`、`window.active`、`workspace.active`、`config.reloaded`、`hyprland.start` など）。`HL.EventSubscription` を返す | [runtime.md §6.1](hyprland-lua-config/runtime.md#61-hlonevent-fn) |
| 実行 | `hl.exec_cmd(cmd, rules)`、`hl.env(name, value, dbus)`、`hl.timer(fn, opts)` | コマンドの起動（起動したウィンドウに当てるルール付き）、環境変数、タイマー | [runtime.md §6](hyprland-lua-config/runtime.md#6-トップレベルの関数とオブジェクト) |
| 問い合わせ | `hl.get_active_window`、`get_window`、`get_windows`、`get_last_window`、`get_urgent_window`、`get_workspace`、`get_workspaces`、`get_workspace_windows`、`get_active_workspace`、`get_active_special_workspace`、`get_last_workspace`、`get_monitor`、`get_monitors`、`get_active_monitor`、`get_monitor_at`、`get_monitor_at_cursor`、`get_layers`、`get_devices`、`get_cursor_pos`、`get_loaded_plugins` | 状態を読む。`HL.Window` などのオブジェクトは参照で、読むたびに今の値を返す | [queries-layouts.md](hyprland-lua-config/queries-layouts.md) |
| レイアウト | `hl.layout.register(name, provider)`、`hl.get_scrolling_offset()`、`hl.set_scrolling_offset(n)` | Lua で書くタイルのレイアウト。`general.layout = "lua:<name>"` で選ぶ | [queries-layouts.md](hyprland-lua-config/queries-layouts.md#カスタムレイアウト) |
| 通知 | `hl.notification.create(opts)`、`hl.notification.get()` | 画面の上に出す組み込みの通知 | [queries-layouts.md](hyprland-lua-config/queries-layouts.md#通知) |
| その他 | `hl.version()`、`print`（ログへ出す）、`hl.exec_scheduled_prop_refresh_immediately()`、`hl.clear_crashed_lockscreen()`、`hl.plugin.load(path)` | | [runtime.md](hyprland-lua-config/runtime.md) |
| 外から | `hyprctl eval`、`repl`、`dispatch`、`reload`、`configerrors`、`getoption` | 同じ Lua のステートで式を評価する。`hyprctl dispatch 'hl.dsp.exit()'` は `return hl.dispatch(hl.dsp.exit())` を評価する | [runtime.md §7](hyprland-lua-config/runtime.md#7-外部からの-lua-実行hyprctl) |

Hyprland のウィンドウ、ワークスペース、モニタを指す方法は 3 つある。文字列のセレクタ（`"class:^kitty$"`、`"e+1"`、`"DP-1"` など）、数値、Lua のオブジェクト（`HL.Window` など）である。dispatcher にオブジェクトを渡すと、内部でセレクタの文字列（`address:0x…`、モニタ名など）に変える（[binds.md](hyprland-lua-config/binds.md#セレクタ)）。

---

## 4. MeguriWM の今の機能との対応

MeguriWM の機能は [tiling.md](../development/tiling.md)、[border.md](../development/border.md)、[animation.md](../development/animation.md)、[workspace.md](../development/workspace.md) のとおりである。

| MeguriWM の今の機能 | Hyprland の Lua での書き方 | 違い |
|---|---|---|
| dwindle で配置する（`preserve_split = false`、`force_split = 0`、`use_active_for_splits = true` と同じ規則） | `general.layout = "dwindle"`、`dwindle.*` | `dwindle.*` のほかの値（`preserve_split = true` など）には対応していない |
| 隙間は内側 5pt、外側 20pt | `general.gaps_in`、`general.gaps_out`（CssGap。数値か `{ top, right, bottom, left }`） | MeguriWM の `Gaps` は内側と外側の 2 つの値だけで、辺ごとの値を持たない |
| ボーダーは幅 1pt、色 `0xffffffff` / `0xff444444`、色は 800ms で変わる | `general.border_size`、`general.col.active_border` / `inactive_border`（Gradient）、`hl.animation({ leaf = "border", ... })` | MeguriWM は単色だけで、グラデーション（複数の色と角度）に対応していない。`--no-borders` は `border_size = 0` に当たる |
| 移動のアニメーションは 800ms、曲線は `default` のベジエ | `hl.animation({ leaf = "windowsMove", ... })`（`windows` を経て `global` を継承）、`hl.curve` | スプリングの曲線には対応していない。`--no-animations` は `animations.enabled = false` に当たる |
| Option + h / j / k / l でフォーカスを移す | `hl.bind("SUPER + h", hl.dsp.focus({ direction = "left" }))`（旧 `movefocus`） | 同じ。`SUPER` は既定で Option になる（[§6.1](#61-決めたこと)） |
| Option + Shift + h / j / k / l で入れ替える | `hl.dsp.window.swap({ direction = "left" })`（旧 `swapwindow`） | 同じ |
| Option + Shift + Space で浮動化を切り替える | `hl.dsp.window.float({ action = "toggle" })`（旧 `togglefloating`） | 同じ。初めて浮かせるときはアプリが最初に開いた大きさ、その後は前に浮いていたときの大きさで、タイルの中心に置く。タイルとの差が両方向とも 5pt 未満なら 10pt 大きくする。大きさだけを覚え、位置は覚えない。MeguriWM は大きさを変えられないウィンドウを今の大きさのまま浮かせ、浮かせたウィンドウを画面の表示領域に収める（Hyprland は収めない） |
| Option + - / = で 150pt 縮める・広げる | `hl.dsp.window.resize({ x = 150, y = 150, relative = true })`（旧 `resizeactive`） | 今は向きの意味が違う。Hyprland は正の値でタイルの境界を右（下）へ動かすので、右や下にあるタイルは縮む。今の MeguriWM は正の値でいつも広げる（[tiling.md](../development/tiling.md#リサイズ)）。Hyprland の向きに合わせる（[§6.1](#61-決めたこと) の 4）。浮動のウィンドウは、どちらも正の値で広げる。MeguriWM は 1 つの値を幅と高さの両方に使い、`x` と `y` を分けていない |
| Option + 1〜9、0 でワークスペース 1〜10 を表示する | `hl.dsp.focus({ workspace = i })`（旧 `workspace`） | MeguriWM のワークスペースは Space ごとに番号 1〜10。Hyprland は全モニタで共通の番号（1〜2^31-1）と、名前と、special を持つ |
| Option + Shift + 1〜9、0 でウィンドウを移す | `hl.dsp.window.move({ workspace = i })`（旧 `movetoworkspace`。`follow` の既定は true） | `follow = false`（旧 `movetoworkspacesilent`）には対応していない |
| Option + 左ボタンのドラッグで動かす | `hl.bind("SUPER + mouse:272", hl.dsp.window.drag(), { mouse = true })` | どちらもポインタの下のウィンドウを動かす。MeguriWM ではボタンを `mouse:0` と書く（[§5.1](#51-名前と単位)）。ポインタの下にウィンドウがないとき、Hyprland はクリックをアプリへ渡すが、MeguriWM は飲み込む（[§6.1](#61-決めたこと) の 1） |
| Option + 右ボタンのドラッグでリサイズする | `hl.bind("SUPER + mouse:273", hl.dsp.window.resize(), { mouse = true })` | MeguriWM ではボタンを `mouse:1` と書く |
| キーは物理的な位置（ANSI 配列）で決まる | 第 1 レイアウトの、修飾なしの keysym で照合する。`input.kb_layout` の既定は `us` | MeguriWM は、キーを仮想キーコードの名前で書き、今と同じく物理的な位置で照合する。Hyprland が既定の `us` なら、同じキーに当たる（[§5.1](#51-名前と単位)） |
| 修飾キーは完全一致で比べる | 同じ。`ignore_mods = true` のときだけ比べない | 同じ |
| 押しっぱなしで繰り返すのはリサイズだけ | `repeating = true`（旧 `binde`） | Hyprland はバインドごとに選べる |
| 配置の対象のアプリが前面にあるときだけキーを飲み込む | 対応するものはない | MeguriWM だけの規則 |
| `--manage` / `--exclude` でアプリ単位で対象を選ぶ | 対応するものはない。近いのはウィンドウルールの `float = true` | MeguriWM の除外は「まったく動かさない」で、浮動とは違う |
| `--commands-stdin` のコマンド | `hyprctl dispatch '<Lua の式>'`、`hyprctl eval '<Lua>'` | |

---

## 5. macOS での対応づけ

### 5.1 名前と単位

名前は macOS のものにする（[§6.1](#61-決めたこと) の 3）。Hyprland の名前を MeguriWM の名前へ変える対応表は持たない。「MeguriWM」の列で「（案）」と付けたものは、まだ決めていない。

| Hyprland | 中身 | MeguriWM | 注意 |
|---|---|---|---|
| キー名 | xkb の keysym 名（`Return`、`space`、`minus`、`q`）。大文字小文字を区別しない。第 1 レイアウトの修飾なしの状態で引くので、`SHIFT + 1` のキーは `1` であり、`exclam` ではない（[binds.md](hyprland-lua-config/binds.md#キー文字列の文法)） | 仮想キーコードの定数（HIToolbox の `Events.h`）の名前から、`kVK_ANSI_` か `kVK_` を除いたもの。`A`、`1`、`Minus`、`Equal`、`Return`、`Space`、`Tab`、`Escape`、`Delete`（後退）、`ForwardDelete`、`LeftArrow`、`F1`、`Keypad1`、`JIS_Yen`、`ISO_Section` など。大文字小文字を区別しない。今と同じく、物理的な位置で照合し、入力ソースに依らない | 英字、数字、`space`、`Return`、`Tab`、`Escape`、`minus`、`equal`、`comma`、`period`、`slash`、`semicolon`、`backslash`、`grave`、`Home`、`End`、`F1` などは、Hyprland の名前のまま当たる。違うのは、矢印（`left` → `LeftArrow`）、`BackSpace`（→ `Delete`）、`apostrophe`（→ `Quote`）、`bracketleft`（→ `LeftBracket`）、`Prior` / `Next`（→ `PageUp` / `PageDown`）、テンキー（`KP_1` → `Keypad1`）などである。`Delete` は両方にあって意味が違う（xkb は前方削除、macOS は後退）。Hyprland だけの名前は、未知の名前としてエラーにする（案）。`XF86AudioRaiseVolume` などのメディアキーは、Apple のキーボードでは通常のキーイベントではない（`NSSystemDefined`） |
| `code:N` | xkb のキーコード（evdev + 8） | 仮想キーコード（`code:4` は H） | 番号の体系が違うので、Hyprland の `code:` はそのままでは使えない |
| 修飾キー | `SHIFT`、`CTRL` / `CONTROL`、`ALT` / `MOD1`、`SUPER` / `WIN` / `LOGO` / `MOD4` / `META`、`CAPS`、`MOD2`（NumLock）、`MOD3`、`MOD5`。左右付きの `SHIFT_L`、`SUPER_R` など | `SUPER` とその別名は、既定で Option。設定で Command に変えられる。`SHIFT` と `CTRL` / `CONTROL` は同じ。`ALT` / `MOD1` は Option（案）。macOS の名前 `CMD` / `COMMAND`、`OPT` / `OPTION` も受け付ける（案） | Apple のキーボードを Linux につなぐと、Command が Super、Option が Alt になる。MeguriWM の既定はこれと違い、`SUPER` も Option になる。残りの修飾キーの扱いは [§6.2](#62-まだ決めていないこと) の 4 |
| マウスボタン | `mouse:272`（左）、`273`（右）、`274`（中）。Linux evdev の `BTN_*` の番号 | `CGMouseButton` の番号。`mouse:0`（左）、`1`（右）、`2`（中）、`3` 以降はその他のボタン | Hyprland の `275` / `276`（`BTN_SIDE` / `BTN_EXTRA`）は 3、4 に当たる。Hyprland は `mouse:` で始まれば何でも受け付けて、当たらないだけだが、MeguriWM は 0〜31 の外をエラーにする（案。SDK の `CGRemoteOperation.h` の `CGPostMouseEvent` の説明では、ボタンは最大 32 個）。`mouse:272` のまま読むと、エラーで気づける |
| スクロール | `mouse_up`、`mouse_down`、`mouse_left`、`mouse_right` | 同じ名前。スクロールホイールのイベント | Hyprland はホイールだけを対象にし、タッチパッドのスクロールは対象外 |
| `class`、`initial_class` | Wayland の app ID（`kitty`、`org.pulseaudio.pavucontrol`）。X11 では WM_CLASS | バンドル ID（`net.kovidgoyal.kitty`） | 同じアプリでも値が違うので、ルールの `match.class` は書き直しが要る。バンドル ID のないプロセスの扱いは [§6.2](#62-まだ決めていないこと) の 6 |
| `title`、`pid` | ウィンドウのタイトル、プロセス ID | 同じ | |
| モニタ | コネクタ名（`DP-1`、`HDMI-A-1`）。`desc:` は EDID の説明の前方一致 | 未定（[§6.2](#62-まだ決めていないこと) の 5）。候補は `NSScreen.localizedName` と `CGDirectDisplayID` | コネクタ名に当たるものはない |
| `hl.is_key_down`、`input.keyboard.key` イベント | xkb のキーコードか keysym 名 | キー名か仮想キーコード | |
| 座標 | グローバルな論理座標。原点は左上、y は下向き | グローバルなポイント座標（CG。原点は主ディスプレイの左上） | そのまま対応する |
| 時間 | ms。アニメーションの `speed` は 100ms 単位（`speed = 8` で 800ms） | 同じ | |
| 色 | `rgba(RRGGBBAA)`、`rgb(RRGGBB)`、`0xAARRGGBB`、`#rrggbbaa` など。書き方でバイトの順が違う（[options.md §2](hyprland-lua-config/options.md#2-値の型)） | — | OS に依らない |

### 5.2 macOS では意味がないもの、作れないもの

[hyprland-feasibility.md](hyprland-feasibility.md) の判定と合わせた。

| 分類 | 例 | 理由 |
|---|---|---|
| Linux の入力の仕組み | `input.kb_*`（XKB）、`input.sensitivity`・`accel_profile` などの libinput の設定、`input.touchpad.*`、`input.tablet*`、`hl.device`、`hl.get_devices` | macOS では入力デバイスの設定を OS が持つ |
| 画面の出力 | `hl.monitor` の `mode`・`scale`・`transform`・HDR・色管理・VRR、`render.*`、`opengl.*`、`misc.vrr`、`hl.dsp.dpms` | ディスプレイの設定は OS が持つ。`hl.monitor` の `position` と `reserved_area` には意味を持たせられる |
| 描画 | `decoration.blur.*`、`glow`、`wobble`、`motion_blur`、`screen_shader`、`rounding`（macOS が角を丸める）、`decoration.shadow.*`（macOS の影がある） | 他のアプリのウィンドウの中身に効果をかけられない |
| Wayland のプロトコル | `hl.layer_rule`、`hl.get_layers`、`layer.*` イベント、`xwayland.*`、`hl.permission`、`hl.dsp.global`、`input_capture.*`、`hl.clear_crashed_lockscreen`、バインドの `dont_inhibit`、ルールの `content`・`xdg_tag`・`idle_inhibit` | 対応するプロトコルがない |
| プラグイン | `hl.plugin.load` | Hyprland の内部の関数に `.so` を直接つなぐ仕組みである |
| 実装の手段 | 自動リロードの inotify、exec ルールの照合に使う `/proc/<pid>/environ`、`hl.env` の D-Bus への反映 | FSEvents か kqueue、プロセス ID、`launchctl setenv` などで置き換える |

不透明度（`decoration.active_opacity` など、ルールの `opacity`）と、非アクティブのウィンドウを暗くする設定（`dim_inactive`）は作れる見込みがある。Dock に注入した接続から、他のアプリのウィンドウの alpha と明度を変えられることを確かめている（[hyprland-feasibility.md §1](hyprland-feasibility.md#1-結論)）。

---

## 6. 実装の方針

### 6.1 決めたこと

2026-11-15 に次の 4 点を決めた。各項目の太字が決めたことで、その下は、そこから導いた中身である。導いた中身のうち、ほかの選び方もあるものには「（案）」と付けた。

1. **キーを消費するかは、性能を優先して決める。** Hyprland は、バインドを実行してから、その結果でキーを消費するかを決める（`pass_event`、`auto_consuming`。ポインタの下にウィンドウがないときの `window.drag()` は `pass_event = true` を返す。`src/config/shared/actions/ConfigActions.cpp:1735-1739`）。MeguriWM のイベントタップのコールバックは、Lua も IPC も WindowServer への問い合わせも呼ばない。この作りを保つ。
   - 消費するかは、タップの中で、バインドの表と、バインドのフラグと、コアが書いておいた状態（配置の対象のアプリが前面にあるか、など）だけで決める。バインドの実行は待たない。
   - Lua の関数が返す `pass_event` と、`auto_consuming`（dispatcher が失敗したときだけキーをアプリへ渡す）には対応しない。Lua の関数を割り当てたバインドも、`non_consuming` がなければ、いつも消費する。
   - マウスの `window.drag()` と `window.resize()` のバインドは、今と同じく、ポインタの下にウィンドウがなくても、配置の対象でないウィンドウの上でも、押下を飲み込む。動かさずに離したら（3pt 未満）、押下と解放をアプリへ返す（[tiling.md](../development/tiling.md#マウスでの移動)）。Hyprland は、ウィンドウのない所ではクリックをそのまま渡す。
   - バインドの結果に依らないもの（`non_consuming`、`transparent` と shadow、`release`、長い chord と短い chord の保留、`binds.pass_mouse_when_bound`）は、タップの中で表から決められる（[binds.md](hyprland-lua-config/binds.md#照合の規則)）。
2. **`SUPER` の既定は Option にする。**
   - `SUPER` と、同じ意味の `WIN`、`LOGO`、`MOD4`、`META` は、既定で Option になる。MeguriWM だけの設定で Command に変えられるようにする（設定の名前は §6.2 の 4）。Hyprland の設定の `mainMod = "SUPER"`（`example/hyprland.lua:265`）のバインドは、そのまま Option のバインドになる。
   - Hyprland の既定の設定は `SUPER + Q`（端末）、`SUPER + C`（閉じる）、`SUPER + M`（終了）、`SUPER + V`（浮動化）などを使う（`example/hyprland.lua:268-273`）。Option なら、macOS のコピー、ペースト、終了などの Command のショートカットとぶつからない。
   - そのかわり、バインドした Option + 文字のキーでは、その文字（Option + C の `ç` など）を入力できなくなる。今の Option + h / j / k / l と同じで、配置の対象のアプリが前面にあるときだけである。
   - `ALT` / `MOD1` も Option にする（案）。Mac のキーには alt / option と書いてあるためである。既定のままでは、`SUPER + ALT + x` は `SUPER + x` と同じキーになる。両方を書くと、同じキーに 2 つのバインドが付き、Hyprland と同じく、登録順にどちらも発火する。Hyprland の既定の設定は `ALT` を使わない。
   - macOS の名前 `CMD` / `COMMAND`、`OPT` / `OPTION` も受け付ける（案）。`SHIFT` と `CTRL` / `CONTROL` は Hyprland と同じ名前である。
3. **名前の体系は macOS のものにする。** Hyprland の xkb の keysym 名、evdev のボタン番号、Wayland の app ID の代わりに、macOS の名前と番号を使う。Hyprland の名前を変える対応表は持たない。一覧は [§5.1](#51-名前と単位) にある。
   - キー名は、仮想キーコードの定数の名前から `kVK_ANSI_` か `kVK_` を除いたもの（`A`、`Minus`、`Return`、`LeftArrow`、`Keypad1`、`JIS_Yen` など）で、大文字小文字を区別しない。今と同じく、物理的な位置で照合する。
   - `code:N` は仮想キーコード、マウスボタンは `CGMouseButton` の番号（`mouse:0` が左）、`class` と `initial_class` はバンドル ID である。
   - 英字、数字、`space`、`Return` などは Hyprland の名前と同じになるので、多くのキーのバインドはそのまま流用できる。矢印、`BackSpace`、マウスボタンなどは書き直しが要る。Hyprland だけの名前は、未知の名前としてエラーにする（案）。
4. **リサイズの向きは Hyprland に合わせる。** `hl.dsp.window.resize({ x, y, relative = true })`（旧 `resizeactive`）の正の値は、タイルの境界を右（下）へ動かす。右や下にあるタイルは、正の値で縮む。
   - 今の MeguriWM は、ウィンドウが分割の後ろ側（右か下）にあれば向きを逆にして、正の値でいつも広げる（[tiling.md](../development/tiling.md#リサイズ)）。この逆転をやめる。
   - 値は `x` と `y` を別々に受け取る。今の MeguriWM は 1 つの値を両方に使う。
   - 浮動のウィンドウは、今も Hyprland も、正の値で中心を保って広げるので、変わらない。
   - 今の Option + = / -（±150pt）を Hyprland の向きで書くと、[§2](#2-設定ファイルの例) の例のとおり `resize({ x = 150, y = 150 })` と `resize({ x = -150, y = -150 })` になる。左上のタイルでは今と同じで、右や下にあるタイルでは逆になる。
   - `--commands-stdin` を残すなら、その `resize` も同じ向きにする（案）。

### 6.2 まだ決めていないこと

実装（2026-11-15）では、各項目を [config.md の「実装で選んだこと」](../development/config.md#実装で選んだこと) のようにした。以下は、実装する前に挙げた論点のままである。

1. **グローバルの名前と、設定ファイルの場所。** 流用には `hl` という名前が要る。Hyprland の設定ファイルは `$XDG_CONFIG_HOME/hypr/hyprland.lua`（なければ `~/.config/hypr/hyprland.lua`）で、`--config` と環境変数 `HYPRLAND_CONFIG` で変えられる。MeguriWM 用の場所（例: `~/.config/meguriwm/meguriwm.lua`）を持ち、Hyprland のファイルは `require` で読み込む形にするか、Hyprland の場所を直接読むかを決める。`require` の相対パスは、呼んだファイルではなく主設定ファイルのディレクトリを基準にする（[runtime.md §3](hyprland-lua-config/runtime.md#3-require)）。Hyprland は、設定ファイルがなければ `example/hyprland.lua` を書き出す。MeguriWM の今のキー操作（§2 の例）を、設定ファイルがないときの既定にするかも決める。
2. **Lua の版。** Hyprland は Lua 5.5 だけを使う。5.5 では、数値の `for` の制御変数が読み取り専用になるなど、5.4 と挙動が違う。mlua 0.12.2 は `lua55` の feature を持ち、`vendored` で処理系を組み込める。5.5 を選べば、流用した設定が同じように動く。
3. **MeguriWM にない設定の扱い。** Hyprland は、未知のキーを「エラーを記録して捨てる」。macOS で意味がないキー（§5.2）まで未知のキーとして扱うと、Hyprland の設定を読んだだけでエラーが並ぶ。案: Hyprland の 408 キーを、型と範囲を付けてすべて登録し、値は検証する。綴りや型の誤りは Hyprland と同じくエラーにする。MeguriWM が使わないキーは、エラーにせず「効果なし」として一覧に出す。関数も同じで、`hl.layer_rule` などは何もしないハンドルを返す。
4. **修飾キーの細部。**
   - `SUPER` を Command に変える設定の名前と置き場所（`hl.config` に MeguriWM だけのキーを足すか、など）。
   - `ALT` の扱い（§6.1 の 2 の案）と、`CAPS`、`MOD2`、`MOD3`、`MOD5`、Fn の扱い。
   - 修飾キーそのものをトリガーにする書き方。Hyprland は `SUPER_L` などを左右付きの修飾キーとして読む（[binds.md](hyprland-lua-config/binds.md#キー文字列の文法)）。仮想キーコードの名前（`Command`、`RightOption` など）は、修飾キーの名前（`COMMAND` など）と重なる。
5. **モニタの名前。** 候補は、名前に `NSScreen.localizedName`、番号に `CGDirectDisplayID` を使うことである。同じ型番のモニタが 2 台あると、名前では区別できない。Hyprland の `desc:`（EDID の説明の前方一致）に当たるものも決める。
6. **バンドル ID のないウィンドウの `class`。** バンドルの外の実行ファイル（端末から起動した GUI など）には、バンドル ID がない。実行ファイルの名前にするか、空にするかを決める。どちらにしても、Hyprland のルールの `class` はそのままでは当たらないので、ルールは書き直す前提になる。
7. **Lua をどのスレッドで動かすか。** Hyprland は、メインスレッドの 1 つのステートですべてを実行する。実行時間の制限は 50〜100ms で、144Hz の 1 フレーム（6.94ms）の何倍もある。案: Lua のステートを専用のスレッドに置き、コアは Lua を待たない。このとき、次の 2 つを決める。
   - `hl.get_window` などが返すオブジェクトは参照で、読むたびに今の値を返す。別のスレッドから読むなら、読むたびにコアへ問い合わせるか、Lua を 1 回呼ぶ間だけ有効なスナップショットにする。
   - カスタムレイアウトの `recalculate` は、配置の計算の中で同期して呼ばれる。コアのスレッドで短い制限を付けて呼ぶか、最初は対応しないかを決める。
8. **リロード。** Hyprland と同じく、ステートを作り直して最初から実行する方式が単純で、挙動も合う。自動リロードは、ファイルの監視（FSEvents か kqueue）で行う。Hyprland の自動リロードは変更通知をまとめないので、1 回の保存で何度もリロードしうる。MeguriWM ではまとめてよい。値が既定に戻ってから設定が入り終わるまでの間に、配置を計算しないようにする。
9. **ワークスペースの範囲。** Hyprland のワークスペースは全モニタで共通で、番号（1〜2^31-1）と名前と special（scratchpad）がある。セレクタは `e+1`、`r-1`、`m+1`、`previous`、`empty`、`name:x` などを受け付ける（[binds.md](hyprland-lua-config/binds.md#ワークスペース)）。MeguriWM は Space ごとに番号 1〜10 を持つ。番号から始め、相対の指定と名前をどこまで受け付けるかを決める。受け付けない書き方は「未対応」のエラーにする。
10. **外からの操作。** Hyprland は `hyprctl dispatch '<Lua の式>'` と `hyprctl eval '<Lua>'` を、設定と同じステートで評価する。`--commands-stdin` をこれに置き換えるか、並べるかを決める。
11. **Hyprland の不具合を再現するか。** 調査で、ソースの不具合と思われる挙動がいくつか見つかった（`hl.exec_scheduled_prop_refresh_immediately` の戻り値が不定、ルールが外れても `tonemap` が戻らない、`set_prop` の `max_size` に読めない式を渡すと落ちうる、など）。設定が頼っている意味（ルールの後勝ち、`hl.config` の部分適用など）は再現し、明らかな不具合は再現しないのが妥当である。候補は各ページの「再実装で決める点」と「食い違い」の表にある。

---

## 7. wiki とソースの主な食い違い

MeguriWM の実装に関わるものを抜き出した。すべての食い違いは、各ページの末尾にある。

| 項目 | wiki | ソース | ページ |
|---|---|---|---|
| `hl.animation` の曲線 | 例の多くが `curve = "..."` と書く | `curve` は読まない。`bezier` か `spring` がなければエラーになる | [options.md](hyprland-lua-config/options.md#4-アニメーション) |
| スプリングの曲線と `speed` | 触れない | スプリングは `speed` を使わない。それでも `enabled = true` なら `speed` は必須 | [options.md](hyprland-lua-config/options.md#speed-の単位) |
| 曲線とリロード | 触れない | `hl.curve` で作った曲線はリロードで消えない | [options.md](hyprland-lua-config/options.md#既定の曲線) |
| `window.drag()` の対象 | アクティブなウィンドウ | ポインタの下のウィンドウ | [binds.md](hyprland-lua-config/binds.md#hldspwindow) |
| バインドの `mouse = true` | ドラッグとリサイズに必要 | 動作には影響しない（排他の検査と、hotkey の衝突の判定だけ） | [binds.md](hyprland-lua-config/binds.md#opts-のフィールド) |
| `hl.unbind` | 大文字小文字を区別して完全一致 | 空白を除いて小文字にして比べ、全 submap から消す | [binds.md](hyprland-lua-config/binds.md#hlunbind) |
| submap の自動 reset の例 | `hl.dsp.submap(name, "reset", fn)` | `hl.define_submap(name, "reset", fn)` の誤記 | [binds.md](hyprland-lua-config/binds.md#submap) |
| ウィンドウのセレクタの `negative:` | 正規表現のセレクタで使える | ルールの正規表現だけが解釈する。セレクタでは class の正規表現の一部になる | [binds.md](hyprland-lua-config/binds.md#ウィンドウ) |
| ワークスペースのセレクタの `empty` | 回り込む | 回り込まない | [binds.md](hyprland-lua-config/binds.md#ワークスペース) |
| ウィンドウルールの順序 | 名前付きのルールを先に評価する | 登録順に評価し、後に当たったものが勝つ | [rules.md](hyprland-lua-config/rules.md#141-ルールの順序と勝ち負け) |
| 名前付きルールの再登録 | 置き換え | 前のルールへの追記（match は同じプロパティだけ差し替え、効果は足す） | [rules.md](hyprland-lua-config/rules.md#11-spec-の構造と登録) |
| `general.modal_parent_blocking` | true で親を操作できる | true で親を操作できない（説明が逆） | [options.md](hyprland-lua-config/options.md#314-wiki-とソースの食い違い) |
| `require("./lua/*/loadme")` | 各ディレクトリの `loadme.lua` を読む | ワイルドカードは `.lua` を補わない | [runtime.md](hyprland-lua-config/runtime.md#33-ワイルドカード) |
| `window.update_state` の引数 | `floating`、`pinned` | `float`、`pin` | [runtime.md](hyprland-lua-config/runtime.md#61-hlonevent-fn) |
| カスタムレイアウトの `place` と `set_box` | 別の関数 | 同じ関数 | [queries-layouts.md](hyprland-lua-config/queries-layouts.md#hllayouttarget) |
