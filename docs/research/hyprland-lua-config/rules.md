# ウィンドウルール、レイヤールール、ワークスペースルール

親の文書: [Hyprland の Lua 設定（調査）](../hyprland-lua-config.md)。対象の版はそちらに書いた。

対象は Hyprland `0767f6347`（2026-11-13）と wiki `3d598ab`（2026-11-13）である。行番号はこの版のものである。パスは Hyprland リポジトリからの相対パスである。

## 全体像

| 関数 | 戻り値 | 同一性の鍵 | 同じ鍵で再登録したとき | 評価の時期 |
|---|---|---|---|---|
| `hl.window_rule(spec)` | `HL.WindowRule` | `name`（省略時は無名で毎回新規） | 同じオブジェクトに追記する | map 時（静的＋動的）、プロパティ変化時（動的のみ） |
| `hl.layer_rule(spec)` | `HL.LayerRule` | `name` | 同上 | レイヤーの map 時と全体更新時 |
| `hl.workspace_rule(spec)` | `HL.WorkspaceRule` | `workspace` の文字列 | 有効な同一文字列のルールにフィールド単位でマージする | 参照のたびに照合する（結果を保存しない） |

- 3 つとも `hl` の関数として登録される（`src/config/lua/bindings/LuaBindingsConfigRules.cpp:1371-1373`）。
- 設定のリロードで全ルールを消す。期限内の exec ルール（1.6）だけは残す（`src/config/lua/ConfigManager.cpp:676-684`、`src/desktop/rule/Engine.cpp:50-52`）。
- 引数の誤りは Lua エラーにしない。設定エラーとして記録し（`addError`）、処理を続ける。引数がテーブルでないときは何も返さない（`LuaBindingsConfigRules.cpp:1144-1147`、`1254-1257`、`637-640`）。
- ウィンドウルールとレイヤールールは同じルールエンジン（登録順の配列 1 本）に入る（`src/desktop/rule/Engine.cpp:14-16`）。種別で区別する。

## 1. `hl.window_rule(spec)`

### 1.1 spec の構造と登録

```lua
local r = hl.window_rule({
    name    = "float-pavucontrol",               -- 省略可
    enabled = true,                              -- 省略可。既定は true
    match   = { class = [[^org\.pulseaudio\.pavucontrol$]], float = false },
    float   = true,                              -- 以下は効果
    size    = { "monitor_w*0.4", "monitor_h*0.5" },
    center  = true,
})
r:set_enabled(false)
```

| キー | 型 | 意味 |
|---|---|---|
| `name` | string（数値も文字列化して受け付ける） | ルール名。空文字または省略で無名 |
| `enabled` | boolean | 有効か。boolean 以外は黙って無視し、true とする |
| `match` | table | 照合条件（1.2）。テーブル以外は黙って無視する |
| その他の文字列キー | 効果ごと | 効果（1.3） |

処理の順序（`LuaBindingsConfigRules.cpp:1141-1249`）:

1. `name` と `enabled` を読む（1151-1161）。
2. `name` が空でなく、同名のルールが登録済みなら、そのオブジェクトを使う。なければ新しく作る。名前付きなら名前表 `m_luaWindowRules` に入れる。ルールエンジンの末尾に登録する（1163-1171）。
3. `setEnabled(enabled)` を必ず呼ぶ（1172）。再登録で `enabled` を省くと有効に戻る。
4. `match` の各キーを照合エンジンとして登録する（1174-1202）。
5. `name`、`enabled`、`match` 以外の文字列キーを効果として足す（1204-1243）。文字列でないキーは黙って無視する（1206-1209）。
6. ウィンドウ状態の更新を予約する（`REFRESH_WINDOW_STATES`、1245）。更新はイベントループの後の周回で走り、`updateAllRules()` を呼ぶ（`src/config/supplementary/propRefresher/PropRefresher.cpp:30-43`、`96-97`）。
7. `HL.WindowRule` を返す（1247）。

同じ名前での再登録は置き換えではない。追記である。

- match: 同じプロパティは照合エンジンを差し替える。新しい spec にないプロパティは前のまま残る（`src/desktop/rule/Rule.cpp:90-106`。`m_matchEngines[p] = …` と `m_mask |= p`）。
- 効果: 前の効果を残し、末尾に足す（`src/desktop/rule/RuleWithEffects.hpp:23-32`）。同じ効果が 2 つあれば後が勝つ（1.4）。
- 重複はエラーにならない。エンジン内の位置は最初の登録の位置のままである。
- hyprtester は効果と match を別の呼び出しで足している（`hyprtester/src/tests/main/tags.cpp:15-20`）。無効化も `name` と `enabled = false` だけの再登録で行っている（同 66）。
- 登録済みの match や効果を消す手段はない。消すにはリロードする。
- 無名ルールは呼ぶたびに増える。イベント処理の中で繰り返し呼ぶと重複が溜まる。

エラー（すべて `addError`。ルール自体は登録される）:

| 状況 | メッセージ | 出典 |
|---|---|---|
| match の値が string / boolean / number 以外 | `match value for '<k>' must be string, bool, or number` | `LuaBindingsConfigRules.cpp:1188-1190` |
| 未知の match キー | `unknown match property '<k>'` | 1197 |
| 未知の効果キー | `unknown field '<k>'` | 1218-1222 |
| 効果の値の型・文法の誤り | `field '<k>': <理由>`（その効果だけ捨てる） | 1238-1240 |

- `match` が無い、または空のルールはエラーにならない。決して当たらない（照合エンジンが 0 個だと `canMatch()` が false。`src/desktop/rule/Rule.cpp:124-126`）。
- 無効なルールも当たらない（同上）。

`HL.WindowRule` のメンバ（`src/config/lua/objects/LuaWindowRule.cpp`）:

| メンバ | 動作 | 出典 |
|---|---|---|
| `r:set_enabled(b)` | `b` は boolean 必須（違えば Lua エラー）。切り替えて、直ちに `updateAllRules()` を呼ぶ。ルールが消えていれば何もしない | 32-43 |
| `r:is_enabled()` | boolean。ルールが消えていれば nil | 45-56 |
| `r1 == r2` | 同じルールを指すか | 12-18 |
| `tostring(r)` | `HL.WindowRule(0x…)`。消えていれば `HL.WindowRule(expired)` | 20-30 |
| 他のキーの読み出し | nil | 58-70 |
| フィールドへの代入 | 設定エラー `attempt to modify read-only hl object` | `src/config/lua/objects/LuaObjectHelpers.hpp:19-27` |

- ハンドルは弱参照である（`LuaWindowRule.cpp:82`）。リロードでルールが消えると失効する。
- 無名ルールもハンドルを返す。`set_enabled` も効く。

### 1.2 `match`

Lua の値は、まず文字列に変換する（`LuaBindingsConfigRules.cpp:1182-1187`）。

| Lua の型 | 変換 |
|---|---|
| boolean | `"true"` / `"false"` |
| number | `std::to_string(lua_tointeger(v))`。整数にできない数（`1.5` など）は Lua 5.5 の規則で `0` になる |
| string | そのまま |

この文字列をプロパティごとの照合エンジンが解釈する。全プロパティを AND で結ぶ。1 つでも外れれば当たらない（`src/desktop/rule/windowRule/WindowRule.cpp:383-487`）。

プロパティの一覧（名前は `src/desktop/rule/Rule.cpp:26-45`、エンジンは `51-72`、照合対象は `WindowRule.cpp:383-487`）:

| キー | エンジン | 照合対象 | 再評価の契機 | 備考 |
|---|---|---|---|---|
| `class` | 正規表現 | 現在の app ID（X11 は class） | タイトル・クラスの変化（`src/desktop/view/window/Window.cpp:936-938`） | |
| `title` | 正規表現 | 現在のタイトル | 同上 | |
| `initial_class` | 正規表現 | map 時の app ID | 変化しない | |
| `initial_title` | 正規表現 | map 時のタイトル | 変化しない | |
| `float` | bool | フローティングか | フロート切り替え（`src/layout/target/WindowTarget.cpp:303`） | |
| `tag` | タグ | ウィンドウのタグ集合 | `hl.dsp.window.tag` / `clear_tags`（`src/config/shared/actions/ConfigActions.cpp:723`、`736`） | 1.5 |
| `xwayland` | bool | X11 クライアントか | 変化しない | Linux 固有 |
| `fullscreen` | bool | 内部フルスクリーンモードが none 以外か（最大化を含む）。グループでは表示中のメンバの状態を見る | フルスクリーン変化（`src/managers/fullscreen/FullscreenController.cpp:547`、`570`） | `FullscreenController.cpp:35-73` |
| `pin` | bool | ピン留めか | ピン切り替え（`ConfigActions.cpp:327`） | |
| `focus` | bool | フォーカス中のウィンドウか | フォーカス移動の前後のウィンドウ（`src/desktop/state/FocusState.cpp:138`、`197`、`209`） | `border_color` と特別な関係がある（1.3.3） |
| `group` | bool | グループに属するか | グループへの出入り（`src/desktop/view/Group.cpp:399`、`409`、`420`） | |
| `modal` | bool | モーダルか | xdg-dialog の変化（`src/protocols/XDGDialog.cpp:38`） | |
| `fullscreen_state_internal` | 整数 | 内部モード。`0` none、`1` 最大化、`2` フルスクリーン | フルスクリーン変化 | `src/managers/fullscreen/FullscreenTypes.hpp:6-10` |
| `fullscreen_state_client` | 整数 | クライアントに伝えたモード。値は同上 | 同上 | |
| `workspace` | ワークスペース条件 | ウィンドウのワークスペース | ワークスペースの移動、ワークスペースへの出入り（`src/desktop/state/GlobalWindowController.cpp:73`、`src/workspace/HLWorkspace.cpp:321-326`、`src/layout/space/Space.cpp:47`、`58`、`70`、`122`） | 文法は 3.1 |
| `content` | 正規表現 | コンテンツ種別。番号の文字列（`"0"`〜`"3"`）と名前（`none`、`photo`、`video`、`game`）の両方に当て、どちらかが当たればよい | 変化時の呼び出しは見つからない（map 時と全体更新時だけ） | Linux 固有（`WindowRule.cpp:457-460`） |
| `xdg_tag` | 正規表現 | xdg-toplevel-tag | タグ通知（`src/protocols/XDGTag.cpp:22`） | Linux 固有。タグの無いウィンドウには `negative:` でも当たらない（`WindowRule.cpp:461-464`） |
| `namespace` | 正規表現 | （ウィンドウでは照合しない） | | レイヤールール用。ウィンドウルールに書くと照合を素通りし、全ウィンドウに当たる（`WindowRule.cpp:389-392`） |

- グループ内のフルスクリーン系は、グループの表示中メンバの状態を使う（`WindowRule.cpp:422-452`）。
- exec ルール用の内部プロパティ（`RULE_PROP_EXEC_TOKEN`、`RULE_PROP_EXEC_PID`）は名前表に無く、Lua から書けない（`src/desktop/rule/Rule.hpp:33-34`、`src/desktop/rule/Rule.cpp:26-45`）。
- 全プロパティ共通の再評価: map 時、ルールの登録・有効化の変更、リロード（1.4）。

照合エンジンの仕様:

| エンジン | 仕様 | 出典 |
|---|---|---|
| 正規表現 | RE2。`RE2::FullMatch`（文字列全体に当てる。部分一致にしたければ `.*` を付ける）。先頭が `negative:` なら残りを正規表現とし、結果を反転する。大小文字は区別する（RE2 の `(?i)` が使える）。不正な正規表現はエラーを出さず、常に不一致になる（`negative:` 付きなら常に一致） | `src/desktop/rule/matchEngine/RegexMatchEngine.cpp:6-17` |
| bool | 値を `truthy` で読む。`"1"`、または大小文字を無視して `true` / `yes` / `on` で始まれば true。他はすべて false。照合はウィンドウの値との等値 | `src/desktop/rule/matchEngine/BoolMatchEngine.cpp:6-12`、`src/helpers/MiscFunctions.cpp:464-478` |
| 整数 | `std::stoi`。失敗はログだけ出して `0` として照合する | `src/desktop/rule/matchEngine/IntMatchEngine.cpp:6-14` |
| タグ | 正規表現ではない。完全一致の文字列。`negative` で始まれば先頭 9 文字（`negative:`）を除いて結果を反転する。`t` はタグ `t` と動的タグ `t*` の両方に当たる。`t*` と書けば動的タグ `t*` だけに当たる | `src/desktop/rule/matchEngine/TagMatchEngine.cpp:11-13`、`src/helpers/TagKeeper.cpp:5-10` |
| ワークスペース | 3.1 の条件文法でウィンドウのワークスペースを照合する。ワークスペースが無ければ不一致。条件が不正ならログを出して不一致 | `src/desktop/rule/matchEngine/WorkspaceMatchEngine.cpp:10-12`、`src/workspace/HLWorkspace.cpp:155-163` |

```lua
-- 部分一致は .* を付ける。否定は negative:
hl.window_rule({ match = { title = ".*YouTube.*", class = "negative:^firefox$" }, opacity = 0.9 })
-- 整数と bool
hl.window_rule({ match = { fullscreen_state_internal = 1, float = false }, border_size = 0 })
-- ワークスペース条件（3.1）
hl.window_rule({ match = { float = false, workspace = "w[tv1]s[false]" }, rounding = 0 })
```

### 1.3 効果

#### 1.3.1 値の受け付け

効果の値は Lua 側の型パーサで読み、文字列に戻してから中核のパーサで解釈する（`src/config/lua/bindings/LuaBindingsInternal.cpp:524-540`）。Lua 側の型は `LuaBindingsInternal.hpp:49-110` の表で決まる。

| Lua 側の型 | 受け付ける Lua 値 | 中核へ渡す文字列 | 出典 |
|---|---|---|---|
| bool | boolean、または数 `0` / `1`（他の数はエラー） | `"1"` / `"0"` | `src/config/lua/types/LuaConfigBool.cpp:10-40` |
| string | string と number（`lua_isstring` が数も通す） | そのまま | `LuaConfigString.cpp:13-29` |
| int | 整数、boolean（`1` / `0`）。範囲外はエラー | `std::to_string` | `LuaConfigInt.cpp:11-64` |
| float | 数、boolean。範囲外はエラー | `std::to_string` | `LuaConfigFloat.cpp:10-56` |
| expr vec2 | 文字列 `"X Y"`、または要素 2 個の配列 `{X, Y}`（要素は数か文字列） | 式の組をそのまま渡す | `LuaConfigExpressionVec2.cpp:26-64` |
| gradient | 色の文字列 1 個、または `{ colors = {…}, angle = 度 }`。どちらでもない文字列は旧書式として中核に渡す | `0xAARRGGBB … Ndeg` | `LuaConfigGradient.cpp:21-111`、`LuaBindingsInternal.cpp:529-534` |

- ここでの「既定値」は Lua パーサの初期値にすぎない。キーを書かなければ効果は登録されない。
- 同じルール内の効果の適用順は、Lua テーブルの走査順（`lua_next`）である（`LuaBindingsConfigRules.cpp:1204-1205`）。走査順は規定されない。同じ状態を書き換える効果（`move` と `center`、`float` と `tile`）を 1 つのルールに並べると、どちらが勝つか決まらない。
- プラグインが登録した効果名も受け付ける。値は文字列のまま保存する（`LuaBindingsConfigRules.cpp:1216-1236`、`src/desktop/rule/effect/EffectContainer.hpp:28-35`、`WindowRule.cpp:218-219`）。

#### 1.3.2 静的効果

静的効果は map 時にだけ読む（1.4）。後でタイトルなどが変わっても読み直さない。効果の分類は列挙の注記による（`src/desktop/rule/windowRule/WindowRuleEffectContainer.hpp:12-30`）。読み取りは `WindowRuleApplicator.cpp:435-537`、適用は `Window.cpp:1241-1345` と浮動配置（`src/layout/algorithm/floating/default/DefaultFloatingAlgorithm.cpp:50-92`）。

| キー | Lua 型 | 文法 | 意味 |
|---|---|---|---|
| `float` | bool | | true でフローティング、false でタイルとして開く |
| `tile` | bool | | `float` の逆。同じ状態を書く（`WindowRuleApplicator.cpp:446-453`） |
| `fullscreen` | bool | | true で内部モードをフルスクリーンにして開く。false は何もしない |
| `maximize` | bool | | true で最大化して開く。`fullscreen` と両方 true なら最大化が勝つ（`Window.cpp:1331-1335`） |
| `fullscreen_state` | string | `"I"` または `"I C"`。I は内部、C はクライアントのモード（`0` none、`1` 最大化、`2` フルスクリーン）。C 省略時は 0。数でなければエラー | 内部とクライアントのモードを別々に指定して開く。このとき `sync_fullscreen` を false にする（`Window.cpp:1306-1311`、`1543-1545`、`WindowRule.cpp:60-80`） |
| `move` | expr vec2 | 1.3.4 | フローティングの初期位置。モニタ左上からの座標。`center` を取り消す |
| `size` | expr vec2 | 1.3.4 | フローティングなら初期サイズ。タイルなら疑似タイル用のサイズ（`Window.cpp:1471-1483`） |
| `center` | bool | | フローティングを作業領域の中央に置く。`move` を取り消す。`center = false` も `move` を取り消す（`WindowRuleApplicator.cpp:486-490`） |
| `pseudo` | bool | | 疑似タイルにする |
| `monitor` | string | モニタ選択子。末尾に ` silent` を付けるとフォーカスを移さない。`"unset"` は前のルールの指定を取り消す | 開くモニタ（`Window.cpp:1245-1273`）。選択子の文法は [binds.md](binds.md) のセレクタ |
| `workspace` | string | ディスパッチャ用のワークスペース選択子（`1`、`name:x`、`special:x`、`empty`、`previous`、`e+1`、`m~2`、`r+1` など）。末尾 ` silent` でそこへ切り替えない。`"unset"` で取り消す | 開くワークスペース（`Window.cpp:1275-1292`、`1363-1409`）。3.1 の条件文法とは別物。選択子の文法は [binds.md](binds.md) |
| `no_initial_focus` | bool | | true で初期フォーカスを与えない。false はアプリの「フォーカス不要」の指示も打ち消す（`Window.cpp:1296-1299`） |
| `pin` | bool | | ピン留めして開く。タイルのままなら外す（`Window.cpp:1359-1361`） |
| `group` | string | 1.3.6 | グループ化の規則 |
| `suppress_event` | string | 空白区切り: `fullscreen`、`maximize`、`activate`、`activatefocus`、`fullscreenoutput`、`x11configurerequest`（Linux 固有）。未知の語は map 時にログだけ出す | クライアントの要求を無視する（`Window.cpp:1313-1329`） |
| `content` | string | `none` / `photo` / `video` / `game`、または `0`〜`3`。未知の値は none（エラーなし） | コンテンツ種別を設定する。Linux 固有（`src/protocols/types/ContentType.cpp`） |
| `no_close_for` | int | ミリ秒 | 開いてからその間、閉じる dispatcher を拒否する（`ConfigActions.cpp:201-207`） |
| `scrolling_width` | float | 列幅の比 | scrolling レイアウトで開くときの列幅（`src/layout/algorithm/tiled/scrolling/ScrollingAlgorithm.cpp:743`） |

- 静的効果の真偽で false を書いても、多くは「何もしない」になる（`fullscreen`、`maximize`、`center` 以外の位置系は値で上書き）。`float`、`tile`、`pseudo`、`pin`、`no_initial_focus` の false は状態を明示的に偽にする（`Window.cpp:1294-1304`）。
- `fullscreen` 系は `no_initial_focus` の状態では適用しない（`Window.cpp:1532`）。

#### 1.3.3 動的効果

動的効果はプロパティの変化のたびに評価し直す（1.4）。値はウィンドウの属性として、優先度「ウィンドウルール」の層に置く（`src/desktop/rule/windowRule/WindowRuleApplicator.hpp:91-141`、`src/desktop/types/OverridableVar.hpp:24-31`）。

| キー | Lua 型（範囲） | ルールが無いときの値 | 意味 | `set_prop` 名 |
|---|---|---|---|---|
| `opacity` | string | 1.0 の乗数 | 1.3.5 | `opacity`、`opacity_inactive`、`opacity_fullscreen`、`*_override` |
| `border_color` | gradient | `general.col.*` | 1.3.3 の補足 | `active_border_color`、`inactive_border_color` |
| `border_size` | int | `general.border_size` | 枠の太さ。値が変われば装飾を配置し直す（`WindowRuleApplicator.cpp:267-274`） | `border_size` |
| `rounding` | int（0〜100。中核でも負はエラー） | `decoration.rounding` | 角丸の半径 | `rounding` |
| `rounding_power` | float（1〜10） | `decoration.rounding_power` | 角丸の指数 | `rounding_power` |
| `animation` | string | 空（既定の動作） | ウィンドウのアニメーション様式（`"popin 80%"` など。文法は [options.md](options.md) のアニメーション） | `animation` |
| `tag` | string | | 1.5 | （無し。`hl.dsp.window.tag` を使う） |
| `max_size` | expr vec2 | 無し | 最大サイズ。適用時に式を計算する。x か y が 1 未満なら捨てる。フローティングか `misc.size_limits_tiled` なら即座に縮める（`WindowRuleApplicator.cpp:209-237`） | `max_size` |
| `min_size` | expr vec2 | 無し | 最小サイズ。条件は同上（`238-266`） | `min_size` |
| `idle_inhibit` | string | `none` | `none` / `always` / `focus` / `fullscreen`。他はエラー（`WindowRule.cpp:82-93`）。Linux 固有 | `idle_inhibit` |
| `allows_input` | bool | false | X11 の入力拒否を無視して入力を渡す。map 時に `no_focus` と初期フォーカス抑止を打ち消す（`Window.cpp:1488-1491`）。Linux 固有 | `allows_input` |
| `dim_around` | bool | false | 背後を暗くする | `dim_around` |
| `decorate` | bool | true | 装飾（枠、影など）を描くか | `decorate` |
| `focus_on_activate` | bool | `misc.focus_on_activate` | アクティベート要求でフォーカスを移すか（`Window.cpp:822`） | `focus_on_activate` |
| `keep_aspect_ratio` | bool | false | マウスでのリサイズで縦横比を保つ | `keep_aspect_ratio` |
| `nearest_neighbor` | bool | false | 最近傍補間で描く | `nearest_neighbor` |
| `no_anim` | bool | false | アニメーションを止める | `no_anim` |
| `no_blur` | bool | false | ぼかしを止める | `no_blur` |
| `no_dim` | bool | false | 非アクティブ時の減光を止める | `no_dim` |
| `no_focus` | bool | false | フォーカスを受けない | `no_focus` |
| `no_follow_mouse` | bool | false | `follow_mouse` でのフォーカス移動を受けない | `no_follow_mouse` |
| `no_max_size` | bool | false | クライアントの最大サイズを無視する | `no_max_size` |
| `no_shadow` | bool | false | 影を描かない | `no_shadow` |
| `no_glow` | bool | false | glow を描かない | `no_glow` |
| `no_wobble` | bool | false | wobble（プラグイン向け）を止める | `no_wobble` |
| `no_shortcuts_inhibit` | bool | false | ショートカット抑止を許さない。Linux 固有 | `no_shortcuts_inhibit` |
| `opaque` | bool | false | 不透明度を 1 にする | `opaque` |
| `force_rgbx` | bool | false | クライアントのアルファを無視する | `force_rgbx` |
| `sync_fullscreen` | bool | true | 内部モードとクライアントのモードを揃えるか | `sync_fullscreen` |
| `immediate` | bool | クライアントの tearing ヒント | ティアリングを許す。`general.allow_tearing` も要る（`Window.cpp:717`）。Linux 固有 | `immediate` |
| `xray` | bool | false | ぼかしの xray | `xray` |
| `render_unfocused` | bool | false | 見えなくても描画中と伝える | `render_unfocused` |
| `no_screen_share` | bool | false | 画面共有で黒く塗る | `no_screen_share` |
| `no_vrr` | bool | false | VRR を止める。Linux 固有 | `no_vrr` |
| `no_auto_hdr` | bool | false | AutoHDR を止める。Linux 固有 | `no_auto_hdr` |
| `tonemap` | string | `on`（1） | `on`/`1` → 1、`off`/`0` → 0、`clamp` → 2、`limited` → 3、他は 1（エラーなし）（`WindowRule.cpp:292-302`）。Linux 固有 | （無し） |
| `persistent_size` | bool | false | フローティングのサイズを class と title ごとに覚えて復元する（`WindowTarget.cpp:341`、`Window.cpp:1654`） | `persistent_size` |
| `scroll_mouse` | float（0.01〜10） | `input.scroll_factor` | マウスのスクロール倍率 | `scroll_mouse` |
| `scroll_touchpad` | float（0.01〜10） | `input.touchpad.scroll_factor` | タッチパッドのスクロール倍率 | `scroll_touchpad` |
| `stay_focused` | bool | false | 見えている間フォーカスを保つ | `stay_focused` |
| `confine_pointer` | bool | false | ポインタをウィンドウ内に閉じ込める | （無し） |
| `no_xdg_drags` | bool | false | xdg のドラッグ（CSD のタイトルバーなど）を止める。Linux 固有 | （無し） |

`border_color` の文法（`WindowRule.cpp:140-204`、`WindowRuleApplicator.cpp:159-182`）:

- 色 1 個の文字列、または `{ colors = {…}, angle = 度 }` のテーブル: アクティブ側だけを設定する。Lua 側で `"0x… 0deg"` に変えるため、角度の後に色が続かない。
- それ以外の文字列（旧書式）: 空白で区切る。2 語で 2 語目に `deg` を含まなければ「アクティブ 非アクティブ」の単色 2 個。それ以外は、最初の `Ndeg` までがアクティブのグラデーション、その後が非アクティブのグラデーション。各グラデーションは 10 色まで。色が 0 個ならエラー。
- match に `focus = true` があれば、非アクティブ側しか無くてもアクティブ側に入れる。`focus = false` があれば逆に非アクティブ側に入れる。
- 色の書式（`rgb()`、`rgba()`、`0xAARRGGBB` など）は [options.md](options.md) にある。

```lua
hl.window_rule({ match = { class = "kitty" }, border_color = "rgb(ff0000) rgb(880808)" })        -- 2 色
hl.window_rule({ match = { class = "kitty", focus = false },
                 border_color = { colors = { "rgba(ffff00ee)", "rgba(00ffffee)" }, angle = 33 } }) -- 非アクティブ側
```

#### 1.3.4 `move` / `size` / `max_size` / `min_size` の式

- 文字列は、前後の空白を除いてから最初の空白で 2 つに分ける。分けられなければエラー（`src/helpers/math/Expression.cpp:31-47`）。x の式に空白は書けない。y の式は残り全部である。
- 配列 `{X, Y}` なら両方の式に空白を書ける。要素は数か文字列。空文字はエラー（`LuaConfigExpressionVec2.cpp:26-64`）。
- 空文字列は「指定なし」になる（`Expression.cpp:33-34`、`WindowRuleApplicator.cpp:469-484`）。
- 各式は muParser で計算する（`Expression.cpp:49-64`）。四則演算、括弧、muParser の組み込み関数が使える。`%` の剰余や百分率表記は無い（muParser の既定に無い。旧書式の `100%` は使えない）。式の失敗はログを出し、その効果を捨てる。
- 変数（`src/layout/target/WindowTarget.cpp:442-459`）:

| 変数 | 値 |
|---|---|
| `monitor_w`、`monitor_h` | ウィンドウのモニタ（無ければフォーカス中のモニタ）の論理サイズ。モニタが無ければ 1920、1080 |
| `window_w`、`window_h` | ウィンドウの目標サイズ |
| `window_x`、`window_y` | ウィンドウの目標位置。モニタ左上からの相対 |
| `cursor_x`、`cursor_y` | カーソル位置。モニタ左上からの相対 |

- map 時の評価順は `size`、`move`、`center` である。`size` の結果は `window_w`/`window_h` に反映してから `move` を計算する（`DefaultFloatingAlgorithm.cpp:54-85`）。`move` の結果にモニタの位置を足す（74-75）。

```lua
hl.window_rule({ match = { class = "hyprland-run" }, float = true, move = "20 monitor_h-120" })
hl.window_rule({ match = { class = "kitty" }, float = true,
                 move = { "cursor_x - window_w*0.5", "cursor_y - window_h*0.5" } })
```

#### 1.3.5 `opacity` の文法

`WindowRule.cpp:95-138`、適用は `src/desktop/view/window/WindowPresentation.cpp:618-633`。

- 空白区切り。数は最大 3 個で、順にアクティブ、非アクティブ、フルスクリーン。4 個目はエラー。
- 語 `opacity` は読み飛ばす。数の直後の `override` は、その値を乗数ではなく絶対値にする。
- 数が 1 個なら 3 つとも同じ値にする。2 個ならフルスクリーンは 1.0 の乗数のまま。
- 乗数は `decoration.active_opacity`、`inactive_opacity`、`fullscreen_opacity` に掛ける。
- Lua の数（`opacity = 0.8`）も文字列型が受け付ける。

```lua
hl.window_rule({ match = { class = "kitty" }, opacity = "1.0 override 0.5 override 0.8 override" })
```

#### 1.3.6 `group` の文法

`src/desktop/view/window/WindowGroupMembership.cpp:16-57`。空白区切りの語を左から読み、ビットを足していく。

| 語 | 意味 |
|---|---|
| `set` | 新しいグループとして開く（フォーカス中のグループに入ることもある） |
| `set always` / `group always` | `set` を毎回有効にする |
| `new` | `barred set` と同じ |
| `lock` | グループをロックする。`lock always` で毎回 |
| `barred` | 開くときにフォーカス中のグループへ入れない |
| `deny` | グループに入れない・グループにしない |
| `invade` | ロックされたグループにも開くときに入る |
| `override` | それまでのビットを捨て、以後のルールの `group` を無視させる |
| `unset` | `override` と同じにして読むのをやめる |

- 文字列全体が `group` だけなら何もしない（17-18）。wiki の「オプションなしは `set` の略」とは異なる。Lua では `group = true` は文字列でないためエラーになる。
- 静的効果なので、複数のルールが当たると後のルールの文字列だけが残る（`WindowRuleApplicator.cpp:511-514`）。

### 1.4 評価の時期と順序

#### 1.4.1 ルールの順序と勝ち負け

- ルールはエンジンの配列に登録順に並ぶ。名前付きと無名を区別しない（`src/desktop/rule/Engine.cpp:14-16`）。名前付きの再登録は最初の位置を保つ。
- 評価は配列の先頭から行い、当たったルールの効果を順に書き込む。同じ効果は後に書いたものが勝つ（後勝ち）。
- exec ルール（1.6）は、どの設定ルールよりも後に適用する。よって exec ルールが勝つ（`WindowRuleApplicator.cpp:558-561`、`574-579`、`630-636`）。
- 同じルール内の効果の順は Lua テーブルの走査順で、規定されない（1.3.1）。

#### 1.4.2 map 時

1. 最初のコミットで、サイズ予測のために静的効果を先読みする（`readStaticRules(true)`。exec ルールを消費しない。`Window.cpp:1791-1806`）。
2. map で `readStaticRules()` を呼ぶ（`Window.cpp:1347`、`WindowRuleApplicator.cpp:540-581`）。
   - 静的効果の蓄積をいったん空にする。
   - 全ウィンドウルールを順に照合する。当たった通常ルールは静的効果と動的効果の両方を適用する。当たった exec ルールは脇に取っておく。
   - 動的効果でタグが変わったら、照合に `tag` を使うルールの静的効果を後で読み直す印を付ける。`content` についても同様に印を付ける（568-572）。
   - 取っておいた exec ルールを最後に適用し、エンジンから外す（574-579）。
3. 静的効果をウィンドウに反映する（`setStaticProps`）。印があれば `recheckStaticRules()` で `tag` / `content` を照合に使うルールの静的効果だけを読み直し、もう一度反映する（`Window.cpp:1347-1352`、`WindowRuleApplicator.cpp:583-602`）。これで「ルール A がタグを付け、そのタグでルール B が `float` する」が、A と B の順序によらず成り立つ（`hyprtester/test.lua:277-287`）。
4. 配置、フォーカス、フルスクリーンを決めた後、`propertiesChanged(ALL)` で動的効果を評価し直す（`Window.cpp:1556`）。
- 照合時点の状態: フローティングかどうかはアプリの示唆を反映済み（`Window.cpp:1225-1227`）。ワークスペースは `workspace` 効果を適用する前のもの。フォーカスはまだ無い。

#### 1.4.3 プロパティ変化時（`propertiesChanged(props)`）

`WindowRuleApplicator.cpp:604-647`。マップ済みで hidden でないウィンドウだけが対象である（605-606）。

1. 各動的効果は、値を決めたルール群の match マスクを覚えている。マスクが `props` と交わる効果を、ウィンドウルール層から消す。消した効果の集合を作る。同じ条件で、ルールが付けた動的タグも消す（`resetProps`、39-101）。
2. 通常ルールを順に見る。ルールの match マスクが `props` と交わる、またはルールの効果が消した集合と交わるなら、照合する。当たれば動的効果を適用する（611-628）。静的効果は適用しない。
3. map 時に取っておいた exec ルールを同じ条件で、照合なしに適用する（630-636）。
4. ウィンドウのデータと装飾を更新する。`window.update_rules` イベントを出す（638-646、`src/config/lua/LuaEventHandler.cpp:87`）。

意味としては「変化のたびに、当たっている全ルールを先頭から適用し直した結果」と同じになることを狙った差分更新である。再実装では全ルールの再適用でよい。

- `props` が `ALL` になる契機: map 時、`updateAllRules()`（ルール登録後の更新予約、`set_enabled`、リロード、refresh 付きの hyprctl 要求）（`src/desktop/rule/Engine.cpp:34-48`、`src/ipc/s1/S1.cpp:111-112`、`src/ipc/s1/Commands.cpp:2123-2143`）。
- 個別の契機は 1.2 の表のとおり。
- 静的効果は map 後には読み直さない。ルールを後から足しても、既存ウィンドウには動的効果だけが効く。
- タグの連鎖は 1 回の評価の中で前から後へしか伝わらない。ルールがタグを変えても `propertiesChanged(TAG)` を呼び直さない（626-627 で `tagsChanged` を使わない）。タグを付けるルールを、そのタグで照合するルールより前に書く。
- ソースの不具合: `tonemap` は値を書くが、マスクを `no_auto_hdr` 側に足す。`tonemap` はリセット対象の一覧にも無い。よって一度付いた `tonemap` はルールが外れても残る（`WindowRuleApplicator.cpp:400-404`、`39-101`）。

#### 1.4.4 効果の値の層と `set_prop`

動的効果の値は優先度つきの層に置く（`src/desktop/types/OverridableVar.hpp:24-31`、`84-90`）。高い層の値が勝つ。どの層にも無ければ既定値（多くは `hl.config` の値）を使う。

| 層 | 書き手 |
|---|---|
| `PRIORITY_LAYOUT`（0） | レイアウト |
| `PRIORITY_WORKSPACE_RULE`（1） | ワークスペースルール（`border_size`、`no_border`、`no_rounding`、`decorate`、`no_shadow`。`Window.cpp:682-695`） |
| `PRIORITY_WINDOW_RULE`（2） | ウィンドウルール |
| `PRIORITY_SET_PROP`（3） | `hl.dsp.window.set_prop` |

- ルールの再評価が消すのはウィンドウルール層だけである（`WindowRuleApplicator.cpp:27-32`）。`set_prop` の値はルールより強く、ルールの再評価でも残る。`set_prop` に `"unset"` を渡すとその層を消し、ルールの値に戻る（`ConfigActions.cpp:788-791`）。
- ウィンドウルールの `border_size` は、ワークスペースルールの `no_border` より強い。
- `set_prop` の名前は効果名とほぼ同じである。違いは 1.3.3 の表の右端の列のとおり。`tag`、`tonemap`、`confine_pointer`、`no_xdg_drags` は `set_prop` に無い（`ConfigActions.cpp:816-972`）。

### 1.5 タグ

`src/helpers/TagKeeper.cpp`、`WindowRuleApplicator.cpp:198-208`、`ConfigActions.cpp:717-741`。

| 種類 | 付け方 | 名前 | 寿命 |
|---|---|---|---|
| 静的タグ | `hl.dsp.window.tag({ tag = "…" })` | `name` | 明示的に外すか `clear_tags` まで残る |
| 動的タグ | ルールの効果 `tag = "…"` | `name*`（末尾に `*` を付けて保存） | 付けたルールの match マスクに関わる変化が起きると消し、ルールが当たれば付け直す |

- 値の先頭が `+` なら付ける、`-` なら外す、無ければ反転する（`TagKeeper.cpp:12-41`）。
- ルールの `tag` は動的タグだけを操作する。`tag = "-x"` は動的タグ `x*` を外す。静的タグ `x` は外さない。
- ルールの値の末尾に `*` を書いてもよい（二重にはならない）（`TagKeeper.cpp:16-17`、`hyprtester/src/tests/main/tags.cpp:40-49`）。
- `hl.dsp.window.tag` は静的タグを変え、変化があれば `propertiesChanged(TAG)` を呼ぶ。このとき消えるのは、`tag` を照合に使うルールが付けた動的タグだけである。wiki の「ディスパッチャを呼ぶと動的タグを消す」は正確ではない。
- 照合 `match.tag = "x"` は `x` と `x*` の両方に当たる（1.2）。

```lua
hl.window_rule({ match = { class = "footclient" }, tag = "+term" })   -- 動的タグ term* を付ける
hl.window_rule({ match = { tag = "term" }, opacity = 0.9 })            -- term か term* に当たる
hl.bind("SUPER + CTRL + 2", hl.dsp.window.tag({ tag = "alpha_0.2" }))   -- 静的タグを反転
hl.window_rule({ match = { tag = "alpha_0.2" }, opacity = "0.2 override" })
```

### 1.6 `hl.exec_cmd(cmd, rules)` の第 2 引数

起動の詳細は [runtime.md](runtime.md)、dispatcher は [binds.md](binds.md) にある。ここではルールの側だけを書く。

- `rules` は効果だけのテーブルである。キーは効果名。`floating` は `float` の別名として受け付ける。`match`、`name`、`enabled` は未知の効果としてエラーになる（`src/config/lua/bindings/LuaBindingsInternal.cpp:542-606`）。
- 文字列でないキー、未知の効果、値の誤りはエラーにし、コマンドを起動しない（`LuaBindingsToplevel.cpp:303-306`、`LuaBindingsDispatchers.cpp:188-191`）。効果が 1 個も無いテーブルはルールなしと同じ。
- `hl.exec_cmd`（即時実行）と `hl.dsp.exec_cmd`（dispatcher を返す。ルールは実行のたびに作る）の両方が受け付ける（`LuaBindingsToplevel.cpp:297-311`、`LuaBindingsDispatchers.cpp:181-201`）。
- 起動時にトークンを作る。子プロセスの環境変数 `HL_EXEC_RULE_TOKEN` にトークンを入れる（`src/config/supplementary/executor/Executor.cpp:131-132`、`187-188`）。
- ルールを exec ルールに変える: トークンの照合（正規表現エンジン）と pid の照合（整数エンジン）を足し、期限を 1 分にしてエンジンに登録する（`Executor.cpp:66-72`、`src/desktop/rule/Rule.cpp:146-152`）。
- 照合は map 時だけである。ウィンドウのプロセスの環境変数にトークンがあればそれで照合する。環境変数が無ければ pid で照合する（`WindowRule.cpp:466-482`）。環境の読み取りは Linux では `/proc/<pid>/environ`（`Window.cpp:744-802`）。子孫プロセスのウィンドウにも環境変数経由で当たる（`hyprtester/src/tests/main/window.cpp:1444-1456`）。
- 最初に当たったウィンドウが消費し、エンジンから外す。そのウィンドウは exec ルールを手元に持ち、以後の動的効果の再評価でも使う（`WindowRuleApplicator.cpp:574-579`、`630-636`）。
- 期限切れはルールの更新時に掃除する（`Engine.cpp:30-35`）。リロードでは期限内のものを残す（`Engine.cpp:50-52`）。
- コマンド文字列の先頭の `[effect value; effect; …]` という旧書式も解析し、別の exec ルールにする。値の無い語は `1` とみなす。未知の効果は黙って無視する（`Executor.cpp:104-126`、`WindowRule.cpp:489-523`）。両方あれば、旧書式、テーブルの順に登録し、テーブルが勝つ（`Executor.cpp:137-140`、`hyprtester/src/tests/main/window.cpp:1458-1466`）。

```lua
hl.exec_cmd("kitty --class scratch", { float = true, size = { 900, 600 }, workspace = "special:scratch silent" })
hl.bind("SUPER + RETURN", hl.dsp.exec_cmd("kitty", { float = true, center = true }))
```

## 2. `hl.layer_rule(spec)`

layer-shell のサーフェス（バー、ランチャ、壁紙）用である。全体が Linux 固有である。

- 登録の流れ、`name` の追記マージ、`enabled`、ハンドル `HL.LayerRule`（`set_enabled`、`is_enabled`、`==`、`tostring`）はウィンドウルールと同じである（`LuaBindingsConfigRules.cpp:1251-1364`、`src/config/lua/objects/LuaLayerRule.cpp`）。名前表はウィンドウルールと別である。
- 登録後は `REFRESH_RULES` を予約する。この bit は `REFRESH_WINDOW_STATES` の一部なので、ウィンドウ側の更新も走る（1360、`PropRefresher.hpp:14-15`、`PropRefresher.cpp:96`）。
- match の値は boolean（`"true"` / `"false"`）か文字列（数も文字列化する）（1292-1300）。
- 照合するプロパティは `namespace`（正規表現。仕様は 1.2）だけである（`src/desktop/rule/layerRule/LayerRule.cpp:96-115`）。ウィンドウ用の名前（`class` など）もエラーにならずに登録できるが、照合を素通りする。`namespace` 以外しか書かないルールは全レイヤーに当たる。
- 評価はレイヤーの map 時と `updateAllRules()` のときだけである（`src/desktop/view/LayerSurface.cpp:187`、`src/desktop/rule/Engine.cpp:42-47`）。全効果が動的扱いで、後勝ちである（`LayerRuleApplicator.cpp:127-154`）。

| 効果 | Lua 型（範囲） | 意味 |
|---|---|---|
| `no_anim` | bool | アニメーションを止める |
| `blur` | bool | 背後をぼかす |
| `blur_popups` | bool | ポップアップもぼかす |
| `ignore_alpha` | float（0〜1） | ぼかしで、この値以下のアルファの画素を無視する |
| `dim_around` | bool | 背後を暗くする |
| `xray` | bool | ぼかしの xray |
| `animation` | string | アニメーション様式 |
| `order` | int | 領域予約の順。大きいほど優先。負も可 |
| `above_lock` | int（0〜2） | 0 以外でロック画面の上に描く。2 はロック中も操作できる |
| `no_screen_share` | bool | 画面共有から隠す |

出典: `LuaBindingsConfigRules.cpp:182-193`、`src/desktop/rule/layerRule/LayerRule.cpp:48-86`、意味は wiki: `content/configuring/core/rules/layer-rules.md`。

```lua
hl.layer_rule({ match = { namespace = "^waybar$" }, blur = true, ignore_alpha = 0.5 })
```

## 3. `hl.workspace_rule(spec)`

### 3.1 ワークスペース条件の文法

`workspace_rule` の `workspace` と、ウィンドウルールの `match.workspace` は同じ文法である（`src/workspace/filter/WorkspaceFilter.cpp:178-264`）。既存のワークスペースを照合するための静的な条件であり、ディスパッチャ用の選択子（`e+1`、`previous` など）とは別物である。

前後の空白を除いた文字列を、次の順で解釈する。

| 形 | 意味 | 出典 |
|---|---|---|
| 空文字 | 条件なし。全ワークスペースに当たる | 179-181、268-273 |
| `name:X` | 名前付きワークスペース（番号を持たない通常ワークスペース）でアドレス名が X。X が空、または数ならエラー | 183-198 |
| `special`、`special:X` | スペシャルワークスペース。`special` は `special:special` と同じ。`special:` だけはエラー | 200-208 |
| 正の整数（32 bit） | 番号 N のワークスペース。`0` はエラー | 210-219 |
| 数字だけで範囲外 | エラー | 221-224 |
| `[` を含まない他の文字列 | `name:` を省いた名前付きワークスペース | 226-229 |
| `[` を含む | 文（`T[値]`）の並び。全文の AND | 231-263 |

- 文と文の間の空白は省ける（`w[tv1]s[false]` と `w[tv1] s[false]` は同じ）。
- 文の中は `]` までをそのまま値にし、trim しない（`WorkspaceFilter.cpp:244-251`）。文字列を取る文（`n[s:…]`、`n[e:…]`、`m[…]`）では空白も値の一部になる（`n[s:my ws]` は表示名が `my ws` で始まる）。数を取る文（`r`、`w`、`f`、真偽の整数）では空白があると数の読み取りに失敗してエラーになる（hyprutils: `include/hyprutils/string/Numeric.hpp:25-47`。`std::from_chars` は前後の空白を許さない）。
- 文の頭の 1 文字の後に `[` が無い、`]` が無い、文が不正、文が 0 個のときはエラーである（236-263）。
- 否定の構文は無い（`n[false]` や `s[false]` のように値で表す）。
- 条件のエラーは登録時には報告しない。照合のたびにログを出し、不一致とする（`src/workspace/HLWorkspace.cpp:155-163`）。

文の種類（`WorkspaceFilter.cpp:62-176`、各文は `src/workspace/filter/statement/`、データは `src/workspace/filter/WorkspaceFilterHL.cpp`）:

| 文 | 値の文法 | 当たる条件 |
|---|---|---|
| `r[A-B]` | `A-B`。A ≥ 1、B ≥ A | 番号付きで A ≤ 番号 ≤ B（`RangeStatement.cpp:15`） |
| `s[bool]` | 真偽（下記） | スペシャルかどうかが値と等しい（`SpecialStatement.cpp:13`） |
| `n[bool]` | 真偽 | 名前付き（番号なしの通常ワークスペース）かどうかが値と等しい（`NamedStatement.cpp:14`） |
| `n[s:P]` | 空でない文字列 | 表示名が P で始まる（`DisplayNamePrefixStatement.cpp:15`） |
| `n[e:S]` | 空でない文字列 | 表示名が S で終わる（`DisplayNameSuffixStatement.cpp:15`） |
| `m[M]` | モニタ選択子 | フォーカス中のモニタを基準に M を解決し、ワークスペースがそのモニタにある（`WorkspaceFilterHL.cpp:17-20`） |
| `w[FN]`、`w[FA-B]` | フラグ F（0 個以上）と個数 | 数えたウィンドウ数が N、または A〜B（`WindowCountStatement.cpp:15`） |
| `f[S]` | `-1`、`0`、`1`、`2` | ワークスペースのフルスクリーン状態が S（下記） |

真偽の値: `true` / `yes` / `on` で始まれば真、`false` / `no` / `off` で始まれば偽。他は整数として読み、0 以外が真。読めなければエラー（`WorkspaceFilter.cpp:49-60`）。

`w` のフラグ（`WorkspaceFilter.cpp:102-165`、数え方は `HLWorkspace.cpp:180-224`）:

| フラグ | 意味 |
|---|---|
| `t` | タイルのものだけ数える |
| `f` | フローティングのものだけ数える（`t` と同時はエラー） |
| `p` | ピン留めのものだけ数える |
| `g` | ウィンドウではなくグループを数える |
| `v` | 見えているもの（hidden でなく、非表示のグループメンバ、monocle の背後、フルスクリーンの背後でない）だけ数える |

- 同じフラグの重複はエラー。個数が無いとエラー。
- 範囲 `A-B` は A ≥ 1 を要求する（`parsePositiveRange`、`WorkspaceFilter.cpp:32-47`）。よって `w[0]` は書けるが `w[0-1]` はエラーである。
- `w[tv1]` は「見えているタイルのウィンドウがちょうど 1 個」である。

`f` の値（`WorkspaceFilterHL.cpp:32-50`）:

| 値 | 意味 |
|---|---|
| `-1` | フルスクリーンのウィンドウが無い |
| `0` | 内部モードもクライアントのモードもフルスクリーン |
| `1` | 内部モードが最大化 |
| `2` | 内部モードはフルスクリーンだが、クライアントにはフルスクリーンと伝えていない |

```lua
hl.workspace_rule({ workspace = "w[tv1]s[false]", gaps_out = 0, gaps_in = 0 })   -- スマートギャップ
hl.workspace_rule({ workspace = "r[1-5] m[DP-1]", border_size = 3 })
hl.workspace_rule({ workspace = "n[s:dev]", layout = "master" })
```

### 3.2 フィールド

`LuaBindingsConfigRules.cpp:197-233`（型）、`634-741`（処理）、`src/config/shared/workspace/WorkspaceRule.hpp:27-46`（保存形式）。

- `workspace` は必須。文字列か数（`lua_isstring`）。無ければエラーにして登録しない（644-651）。
- 各フィールドは書いたときだけ設定する（`std::optional`）。書かなければ「未設定」で、全体の設定値を使う。Lua パーサの初期値は意味を持たない。
- 未知のフィールドはエラー（718-723）。型の誤りはエラーにしてそのフィールドだけ捨てる（725-731）。

| フィールド | Lua 型 | 未設定時 | 意味 | 使う場所 |
|---|---|---|---|---|
| `workspace` | string | （必須） | 3.1 の条件 | |
| `enabled` | boolean | true | 有効か。boolean 以外は無視 | 3.3 |
| `monitor` | string | 空 | ワークスペースを結び付けるモニタ（名前か `desc:…`） | 新規作成時のモニタ（`src/state/workspace/State.cpp:102`、`124`）、モニタ接続時の移動（`src/output/Monitor.cpp:127`、`src/state/workspace/PlacementController.cpp:134-152`）、`persistent` の配置 |
| `default` | bool | false | `monitor` のモニタの初期ワークスペースにする | `WorkspaceRuleManager.cpp:56-68`、`src/state/workspace/LifecyclePolicyAdapter.cpp:83-95` |
| `persistent` | bool | false | 空でも消さない。リフレッシュ時に作成し、`monitor` へ移す | `PlacementController.cpp:41-132`、`src/workspace/RegularWorkspace.cpp:52-54` |
| `default_name` | string | 無し | 作成時の表示名 | `HLWorkspace.cpp:83-85` |
| `gaps_in` | css gap | `general.gaps_in` | ウィンドウ間の隙間 | `WindowTarget.cpp:170` |
| `gaps_out` | css gap | `general.gaps_out` | モニタ端との隙間 | `src/layout/space/Space.cpp:94` |
| `float_gaps` | css gap | `general.float_gaps`。その値に負の辺があれば `general.gaps_out`（ワークスペースルールの `gaps_out` ではない） | フローティング用の作業領域の隙間 | `Space.cpp:87-95` |
| `border_size` | int | 無し | 枠の太さ（ワークスペースルール層） | `Window.cpp:683-688` |
| `no_border` | bool | 無し | true で枠の太さ 0。`border_size` より優先 | 同上 |
| `no_rounding` | bool | 無し | true で角丸 0 | `Window.cpp:690-691` |
| `no_shadow` | bool | 無し | 影を描かない | `Window.cpp:692` |
| `decorate` | bool | 無し | 装飾を描くか | `Window.cpp:689` |
| `layout` | string | `general.layout` | レイアウト名（`dwindle`、`master`、`scrolling`、`monocle`、登録済みのカスタム） | `src/layout/supplementary/WorkspaceAlgoMatcher.cpp:31-34`、`105-108` |
| `layout_opts` | table | 空 | 3.4 | |
| `animation` | string | 無し | 作成時に決めるワークスペースのアニメーション様式 | `HLWorkspace.cpp:86-87` |
| `on_created_empty` | string | 無し | 空で作られたときに実行するコマンド。指定すると非推奨の警告を出す | `LuaBindingsConfigRules.cpp:220-226`、`HLWorkspace.cpp:94-96` |

- css gap は整数（全辺同じ。小数は切り捨て）か、`{ top, right, bottom, left }` のテーブル（無い辺は 0）（`src/config/lua/types/LuaConfigCssGap.cpp:18-68`）。旧書式の `"5 10"` のような文字列は受け付けない。
- `border_size`、`no_border`、`no_rounding`、`no_shadow`、`decorate` は、ウィンドウの属性のワークスペースルール層に入る。ウィンドウルールと `set_prop` のほうが強い（1.4.4）。
- `monitor` による結び付け（`getBoundMonitorStringForWS`）は、`[` を含む条件のルールを飛ばす（`WorkspaceRuleManager.cpp:107-109`）。結び付けに使えるのは番号、`name:`、`special:`、素の名前のルールだけである。
- `persistent` と `default` の対象は、ディスパッチャ用の選択子として解決できるもの（番号や名前）に限る。条件文法のルールは解決に失敗してログを出す（`PlacementController.cpp:69-73`、`LifecyclePolicyAdapter.cpp:92-95`）。`persistent` はスペシャルを飛ばす（75-76）。
- `default_name` と `animation` は作成時にだけ読む。後から足しても既存のワークスペースには効かない。

### 3.3 マージ、無効化、`HL.WorkspaceRule`

登録（`WorkspaceRuleManager.cpp:26-33`、`src/config/shared/workspace/WorkspaceRule.cpp:5-43`）:

- `workspace` の文字列が完全に同じで、有効なルールがあれば、新しい spec をそのルールにマージする。設定されたフィールドだけ上書きする。`layout_opts` はキー単位で上書きする。返すハンドルは既存のルールのものである。
- 無ければ（または同じ文字列のルールが無効なら）新しいルールを末尾に足す。
- マージは有効フラグを写さない。よって有効な同名ルールがあるときの `enabled = false` は効かない。無効にするにはハンドルの `set_enabled(false)` を使う。
- 登録後に `REFRESH_MONITOR_STATES | REFRESH_WINDOW_STATES` を予約する（737）。モニタ規則の読み直し、レイアウトの再計算、永続ワークスペースの確保、ウィンドウルールの全更新、ウィンドウデータの更新が走る（`PropRefresher.cpp:96-136`）。

照合（`WorkspaceRuleManager.cpp:35-54`）:

- 参照のたびに、有効な全ルールを登録順に照合する。当たったルールを順にマージする。設定されたフィールドは後のルールが勝つ。`monitor` は空でない最後の値が勝つ。
- 結果は保存しない。`w[…]` や `f[…]` のように状態で変わる条件も、参照の時点の状態で決まる。ウィンドウ側の値（枠など）は `updateWindowData` のたびに入れ直す（`HLWorkspace.cpp:263-272`、`Window.cpp:676-695`）。この入れ直しの契機の網羅は未確認である。

`HL.WorkspaceRule`（`src/config/lua/objects/LuaWorkspaceRule.cpp`）:

| メンバ | 動作 |
|---|---|
| `r:set_enabled(b)` | `b` は boolean 必須。切り替えて、更新を予約する（即時ではない。41） |
| `r:is_enabled()` | boolean。消えていれば nil |
| `==`、`tostring` | ウィンドウルールと同じ（`HL.WorkspaceRule(…)`） |

- 無効化（コミット `781d6070b`、2026-07-10「config/lua: allow disabling workspace rules」）で、ルールを共有ポインタで持つようにし、`enabled` フィールドとハンドルを足した。無効なルールは、照合、既定ワークスペース、モニタの結び付け、永続化、`empty` 系の選択子のすべてで飛ばす（`WorkspaceRuleManager.cpp:40-41`、`58-59`、`104-105`、`PlacementController.cpp:49-50`、`src/state/workspace/Resolver.cpp:163`、`228`）。永続化を外すと次のリフレッシュで永続でなくなる（`PlacementController.cpp:112-131`）。

```lua
local gaming = hl.workspace_rule({ workspace = "name:gaming", monitor = "DP-1", default = true,
                                   gaps_in = 0, gaps_out = { top = 0, right = 0, bottom = 0, left = 0 } })
gaming:set_enabled(false)
```

### 3.4 `layout_opts`

- テーブルのキーは文字列でなければエラー。値は string、boolean（`"true"` / `"false"`）、number（整数は `std::to_string`、他は `std::to_string(double)` で `"0.500000"` の形）。他の型はエラー（`LuaBindingsConfigRules.cpp:676-716`）。
- 組み込みレイアウトが読むキーは次の 2 つだけである。

| レイアウト | キー | 値 | 未設定時 | 出典 |
|---|---|---|---|---|
| `master` | `orientation` | `left` / `right` / `top` / `bottom` / `center`（他は left） | `master.orientation` | `src/layout/algorithm/tiled/master/MasterAlgorithm.cpp:937-960` |
| `scrolling` | `direction` | `right` / `left` / `down` / `up`（他は right） | `scrolling.direction` | `src/layout/algorithm/tiled/scrolling/ScrollingAlgorithm.cpp:1955-1977` |

- カスタムレイアウトが `layout_opts` を読めるかは未確認である。

```lua
hl.workspace_rule({ workspace = "2", layout = "master", layout_opts = { orientation = "top" } })
```

## 4. 旧 hyprlang 書式からの名前の変化

- 最後の hyprlang 版のウィンドウルール（v3。`windowrule = float on, match:class kitty`）の効果名と match 名は Lua と同じである（`git show a9902ea65^:src/desktop/rule/windowRule/WindowRuleEffectContainer.cpp`）。変わったのは書式だけで、`match:` 接頭辞が `match` テーブルに、`on`/`1` が Lua の値になった。
- hyprlang 自体の読み込みは `a9902ea65`（2026-07-22「config: remove legacy config support」）で消えている。2026-11-09 の `6170b35b3` は残った参照の掃除である。
- 名前が大きく変わったのは、v2（`windowrulev2`、`c2670e9ab` 以前、2025-11）からである。以下は名前が変わったものだけを挙げる。

ウィンドウルールの効果（旧 v2 → Lua）（`git show c2670e9ab^:src/desktop/WindowRule.cpp:7-14`、`c2670e9ab^:src/desktop/Window.hpp:479-512`）:

| 旧 | Lua |
|---|---|
| `noinitialfocus` | `no_initial_focus` |
| `stayfocused` | `stay_focused` |
| `renderunfocused` | `render_unfocused` |
| `persistentsize` | `persistent_size` |
| `bordercolor` | `border_color` |
| `bordersize` | `border_size` |
| `fullscreenstate` | `fullscreen_state` |
| `idleinhibit` | `idle_inhibit` |
| `maxsize` / `minsize` | `max_size` / `min_size` |
| `noclosefor` | `no_close_for` |
| `roundingpower` | `rounding_power` |
| `scrollmouse` / `scrolltouchpad` | `scroll_mouse` / `scroll_touchpad` |
| `suppressevent` | `suppress_event` |
| `allowsinput` | `allows_input` |
| `dimaround` | `dim_around` |
| `focusonactivate` | `focus_on_activate` |
| `keepaspectratio` | `keep_aspect_ratio` |
| `nearestneighbor` | `nearest_neighbor` |
| `noanim` / `noblur` / `nodim` / `nofocus` | `no_anim` / `no_blur` / `no_dim` / `no_focus` |
| `nofollowmouse` / `nomaxsize` / `noshadow` | `no_follow_mouse` / `no_max_size` / `no_shadow` |
| `noshortcutsinhibit` / `noscreenshare` / `novrr` | `no_shortcuts_inhibit` / `no_screen_share` / `no_vrr` |
| `forcergbx` / `syncfullscreen` | `force_rgbx` / `sync_fullscreen` |
| `noborder` | 無し（`border_size = 0`） |
| `norounding` | 無し（`rounding = 0`） |
| `prop …` | 無し（`hl.dsp.window.set_prop`） |

ウィンドウルールの match（旧 v2 → Lua）（`git show c2670e9ab^:src/config/ConfigManager.cpp:2716-2762`）:

| 旧 | Lua |
|---|---|
| `initialClass:` / `initialTitle:` | `initial_class` / `initial_title` |
| `floating:` | `float` |
| `pinned:` | `pin` |
| `fullscreenstate:`（`"内部 クライアント"` の組） | `fullscreen_state_internal` と `fullscreen_state_client` に分割 |
| `workspace:` と `onworkspace:` | `workspace` に統合（3.1 の条件文法） |
| `xdgTag:` | `xdg_tag` |

レイヤールールの効果（旧 v2 → Lua）（`git show c2670e9ab^:src/desktop/LayerRule.cpp:7-8`）:

| 旧 | Lua |
|---|---|
| `noanim` | `no_anim` |
| `blurpopups` | `blur_popups` |
| `dimaround` | `dim_around` |
| `noscreenshare` | `no_screen_share` |
| `ignorealpha` | `ignore_alpha` |
| `ignorezero` | 無し（`ignore_alpha = 0` が相当と推定。未確認） |
| `abovelock` | `above_lock` |

ワークスペースルール（最後の hyprlang 版 → Lua）（`git show a9902ea65^:src/config/legacy/ConfigManager.cpp:1703-1771`）:

| 旧 | Lua |
|---|---|
| `gapsin:` / `gapsout:` | `gaps_in` / `gaps_out` |
| `bordersize:` | `border_size` |
| `border:false` | `no_border = true`（真偽が反転） |
| `shadow:false` | `no_shadow = true`（反転） |
| `rounding:false` | `no_rounding = true`（反転） |
| `defaultName:` | `default_name` |
| `on-created-empty:` | `on_created_empty`（非推奨） |
| `layoutopt:KEY:VAL` | `layout_opts = { KEY = VAL }` |

## 5. wiki とソースの食い違い

ソースに従う。

| wiki の記述 | ソース |
|---|---|
| 「名前付きルールを先に、次に無名ルールを評価する」（wiki: `content/configuring/core/rules/_index.md`） | 区別せず登録順に評価する（`src/desktop/rule/Engine.cpp:14-16`）。並べ替える処理は無い |
| 「`match` テーブルは空にできない」（同） | エラーにならない。決して当たらないルールになる（`Rule.cpp:124-126`） |
| 「名前付きルールだけが変更・有効化・無効化できる」（wiki: `window-rules.md`） | 無名ルールもハンドルを返し、`set_enabled` が効く。名前が要るのは再登録による追記だけ |
| `fullscreen_state_*` の `3` は「最大化かつフルスクリーン」（wiki: `window-rules.md`） | モードは `0`〜`2` だけ（`src/managers/fullscreen/FullscreenTypes.hpp:6-10`） |
| 「`group` のオプションなしは `group = "set"` の略」 | 文字列 `"group"` だけは何もしない。Lua で `group = true` はエラー（`WindowGroupMembership.cpp:17-18`） |
| 「動的効果はすべて `set_prop()` で設定できる」 | `tag`、`tonemap`、`confine_pointer`、`no_xdg_drags` は無い。枠色と不透明度は名前が違う（`ConfigActions.cpp:816-972`） |
| 「`hl.dsp.window.tag` を呼ぶと動的タグを消す」 | 消えるのは、`tag` を照合に使うルールが付けた動的タグだけ（1.5） |
| 「Notes」の例: 後に書いた `class = "kitty"` のルールがあるのに、フローティングの kitty は 0.5 になる | 後勝ちなので 0.8 になる。本文の「最後の一致が勝つ」と例の説明が矛盾している |
| 「フィルタは空白で区切った式の並び。式の中に空白は書けない」（wiki: `content/configuring/selectors.md`） | 文と文の間の空白は省ける。文字列を取る文（`n[s:…]`、`n[e:…]`、`m[…]`）の中の空白は値の一部として通る。数を取る文の中の空白はエラーになる（3.1） |
| `pin` の match の説明が「ウィンドウをピン留めする」 | match ではピン留め中かどうかの照合である（`WindowRule.cpp:427-430`） |
| `border_color` と `focus` の例が `hl.window_rule( match = …, … )` | テーブルの `{}` が無く、Lua の構文エラーになる |
| ワークスペースルールの表に `enabled`、`on_created_empty` が無い | どちらも受け付ける（`LuaBindingsConfigRules.cpp:653-657`、`220-226`） |
| 静的効果の説明「title と class の照合は常に initialTitle と initialClass になる」 | map 時点の現在値で照合する。map 直後なら初期値とほぼ同じになる、という意味でだけ正しい |

その他の未確認点:

- `content` の変化時に再評価する呼び出しは見つからなかった。map 時と全体更新時だけと読んだ。
- ワークスペースルール由来のウィンドウ属性を入れ直す契機の網羅は確かめていない。
- `ignorezero` と `ignore_alpha = 0` の等価性は確かめていない。
