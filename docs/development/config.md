# Lua の設定

`meguriwm run` は、Lua の設定ファイルを読んで、隙間、ボーダー、アニメーション、キーとマウスのバインドを決める。書き方は Hyprland 0.57.0（`0767f6347`）の Lua の設定と同じで、グローバルの `hl` の関数を呼んで登録する。MeguriWM にある機能については、Hyprland の設定をそのまま流用できる。キー名、マウスボタン、`SUPER` の意味は macOS に合わせる（[キー文字列](#キー文字列)）。

Hyprland の仕様は [hyprland-lua-config.md](../research/hyprland-lua-config.md) に調べてある。この文書の「Hyprland の」という記述は、断りがなければその調査による。配置の規則は [tiling.md](tiling.md)、ワークスペースは [workspace.md](workspace.md)、アニメーションは [animation.md](animation.md)、ボーダーは [border.md](border.md) にある。

## 構成

| 場所 | 内容 |
|---|---|
| `meguriwm/src/config/mod.rs` | 設定ファイルの場所、MeguriWM が使う値（`Settings`）、設定のスレッド（`meguri-config`）、リロード、`config check` |
| `meguriwm/src/config/lua.rs` | Lua のステート、`hl` の関数と `hl.dsp`、実行時間の制限、`require`、エラーと通知 |
| `meguriwm/src/config/objects.rs` | `hl.get_*` の問い合わせと、`HL.Window`・`HL.Workspace`・`HL.Monitor`（`lua.rs` の子モジュール） |
| `meguriwm/src/query.rs` | 問い合わせが読む状態（`Snapshot`）と、フォーカスの履歴（`History`）。どちらもコアのスレッドで作る |
| `meguriwm/src/config/value.rs` | `hl.config` の値の型と検証（色、グラデーション、隙間など）、値の置き場所（`Store`） |
| `meguriwm/src/config/options.rs` | Hyprland の 408 個の設定キーの型・範囲・既定値。`tools/config/gen_options.py` が調査の表から生成する（手で直さない） |
| `meguriwm/src/config/anim.rs` | `hl.curve` と `hl.animation`、アニメーションの木 |
| `meguriwm/src/config/keys.rs` | キー文字列の解析、macOS のキー名（`kVK_` の名前）の表 |
| `meguriwm/src/config/keymap.rs` | バインドの表と照合。キーのタップから呼ぶ（`Tap`） |
| `meguriwm/src/config/watch.rs` | 自動リロードのためのファイルの監視（kqueue） |
| `meguriwm/src/config/default.lua` | 設定ファイルがないときの設定（バイナリに埋め込む） |
| `meguriwm/src/input.rs` | キーとマウスのタップから `Tap` を引き、コマンドをコアへ、Lua の関数を設定のスレッドへ渡す。標準入力のコマンド |
| `meguriwm/src/core.rs` | `Input::Configure`: リロードした設定（隙間、ボーダーの色、アニメーションの時間）を当てる。`Input::Query`: 問い合わせに `Snapshot` を返す |

## 設定ファイル

- 次の順に探し、最初に見つかったものを読む。
  1. `--config <ファイル>`
  2. 環境変数 `MEGURIWM_CONFIG`
  3. `$XDG_CONFIG_HOME/meguriwm/meguriwm.lua`（`XDG_CONFIG_HOME` が絶対パスのときだけ）
  4. `~/.config/meguriwm/meguriwm.lua`
- 1 と 2 で指定したファイルがなければ、起動しない。3 と 4 になければ、組み込みの設定（`default.lua`）を使う。Hyprland と違い、ファイルは書き出さない。組み込みの設定は、今までの固定のキー操作と同じ内容で、そのまま設定ファイルの見本になる（`cp crates/meguriwm/src/config/default.lua ~/.config/meguriwm/meguriwm.lua`）。
- 起動時に、使う設定を `meguriwm: config: <パス>` か `meguriwm: config: built-in (no <パス>)` と標準エラーに出す。
- Hyprland の設定ファイル（`~/.config/hypr/hyprland.lua`）は読まない。流用するときは、そのファイルを `--config` で指すか、MeguriWM の設定から `require` する。どちらでも、キー名などは macOS の名前に書き直す必要がある（`config check` が書き直す先を示す）。
- 起動時の設定に構文エラーがあるか、読めないとき、またはエラーがあってバインドが 1 つもないときは、警告して組み込みの設定で動く。キー操作が全部なくなるのを避けるためである。直したファイルは、自動リロードで読み直す。

## 実行

- Lua 5.5 を使う（mlua 0.12 の `lua55`、`vendored` で処理系を組み込む）。Hyprland と同じ版なので、5.4 との違い（数値の `for` の制御変数が読み取り専用など）も同じに動く。標準ライブラリはすべて使える。サンドボックスはない（Hyprland と同じ）。
- Lua のステートは、専用のスレッド（`meguri-config`）に 1 つだけある。コアもキーのタップも Lua を待たない。タップは、設定のスレッドが作ったバインドの表（`Tap`）だけを見てキーを飲み込むか決め、コマンドはコアへ直接、Lua の関数は設定のスレッドへ渡す（[照合](#照合)）。
- 設定ファイルは上から 1 回だけ実行する。途中で Lua のエラーが起きたら、そこで止め、それまでに登録したものは残す（Hyprland と同じ）。構文エラーなら何も登録しない。
- 実行時間の制限は Hyprland と同じで、設定全体 1500ms、バインドの Lua の関数 100ms、`hl.dispatch` 100ms、イベントとタイマー 50ms である。10000 命令ごとに時刻を見て、超えたら Lua のエラーにする。C 関数の中（`os.execute` など）では止まらない。`debug.sethook` と `debug.gethook` は消す（制限を外せないように。Hyprland と同じ）。
- `require` は Hyprland と同じく、主設定ファイルのディレクトリを基準にする（`package.path` の先頭）。`/`、`./`、`../`、`~/` で始まる名前は、そのパス（`.lua` を付けたもの、`/init.lua` を付けたもの）を探す。`*` などのワイルドカードを含む名前は、当たったファイルをすべて読み込み、結果のテーブルを返す。読み込んだモジュールのエラーは記録して `{}` を返し、設定の残りは続ける。見つからないときだけ Lua のエラーにする。元の `require` は `__require` に残す。
- `print` は標準エラーに `lua: …` と出す。

### エラーと通知

Hyprland と同じく、`hl.*` の引数や値の誤りの多くは Lua のエラーにしない。記録して、その値かバインドだけを捨てて続ける。記録したものは、読み込んだときに標準エラーへまとめて出す。

- **エラー**（`config: <ファイル>:<行>: <内容>`）: 綴りの誤り、型の違い、範囲外の値、解析できないキー文字列、Lua のエラーなど。Hyprland でもエラーになるものと、macOS にない名前（`left` → `LeftArrow`、`mouse:272` → `mouse:0` など）である。分かるときは、macOS での名前を添える。
- **効果なし**（`config: no effect in MeguriWM: …`）: Hyprland のキーや関数として正しいが、MeguriWM では何もしないもの。`decoration.rounding` などの設定キーは、既定と違う値を入れたときだけ出す。Hyprland の設定を読んだだけで通知が並ばないようにするためである。
- **バインドを外した**（`config: not supported by MeguriWM, so their bindings are left out: …`）: MeguriWM にない dispatcher や、キー文字列の書き方（スクロール、修飾キーそのもの、2 つ以上のキーの chord など）を使ったバインド。エラーにはせず、そのバインドだけを登録しない（`hl.bind` は、何もしない Keybind を返す）。
- **非推奨**（`config: deprecated: …`）: Hyprland が非推奨にした 4 つのキー（そのまま受け付ける）。

通知は種類ごとに 1 行にまとめ、同じものは 1 回だけ出す。読み込んだ後に（バインドやタイマーの中で）初めて出た通知は、そのとき 1 行で出し、2 回目からは出さない。

## hl の API

| 関数 | MeguriWM での扱い |
|---|---|
| `hl.config`、`hl.get_config` | 408 キーすべてを型と範囲付きで受け付ける（[設定値](#設定値)） |
| `hl.curve`、`hl.animation` | 受け付ける。使うのは窓の動き、ボーダーの色、ワークスペースとスペシャルワークスペースの切り替え、フォーカスによる不透明度の変化（[アニメーション](#アニメーション)） |
| `hl.bind`、`hl.unbind` | 受け付ける（[キーバインド](#キーバインド)）。返す Keybind の `set_enabled`、`is_enabled`、`remove` なども同じ |
| `hl.define_submap`、`hl.get_current_submap`、`hl.dsp.submap` | 受け付ける（[submap](#submap)） |
| `hl.dispatch` | 受け付ける。dispatcher か Lua の関数を、その場で実行する |
| `hl.on` | 受け付ける。発火するのは 16 のイベント（[イベントとタイマー](#イベントとタイマー)） |
| `hl.timer` | 受け付ける |
| `hl.env` | 受け付ける。以後 `exec_cmd` で起動するプロセスの環境変数に足す。`dbus` は効果なし |
| `hl.exec_cmd`、`hl.dsp.exec_cmd` | `/bin/sh -c` で起動する。標準入出力は閉じ、自分のプロセスグループにする。待たない。ウィンドウのルールの引数は効果なし |
| `hl.version()` | `"0.57.0"`（対応する Hyprland の版） |
| `hl.workspace_rule` | 受け付ける。効くのは `gaps_in`、`gaps_out`、`animation`、`monitor`、`default`、`no_shadow`、`layout` だけ（[ワークスペースルール](#ワークスペースルール)）。返す WorkspaceRule の `set_enabled`、`is_enabled` も同じ |
| `hl.window_rule` | 受け付ける。効くのはウィンドウを置く静的な効果（`float`、`tile`、`workspace`、`pin`、`size`、`move`、`center`、`scrolling_width`）と、動的な効果の `no_shadow`、`dim_around` だけ（[ウィンドウルール](#ウィンドウルール)）。返す WindowRule の `set_enabled`、`is_enabled` も同じ |
| `hl.notification.create`、`hl.notification.get` | 受け付ける（[通知](#通知)） |
| `hl.layer_rule`、`hl.monitor`、`hl.device`、`hl.gesture`、`hl.permission` | 効果なし。何もしないハンドルを返す（`set_enabled` などを呼んでもよい） |
| `hl.get_*`（ウィンドウ、ワークスペース、モニタ、カーソルの問い合わせ） | 受け付ける（[問い合わせ](#問い合わせ)）。`hl.get_layers` と `hl.get_devices` は、効果なしと通知して空のテーブルを返す |
| `hl.get_scrolling_offset()`、`hl.set_scrolling_offset(n)` | 受け付ける（[Scrolling](#scrolling)） |
| `hl.layout.register`、`hl.plugin.*`、`hl.is_key_down` など | 効果なし。`nil` を返す |

## 設定値

- `hl.config` は Hyprland と同じく、入れ子のテーブル（`{ general = { gaps_in = 5 } }`）でも、ドットのキー（`{ ["general.gaps_in"] = 5 }`）でも受け付ける。部分的に何度呼んでもよく、後の呼び出しが勝つ。値の検証（色の書式、整数の範囲、真偽値の書き方、隙間の 1〜4 個の値など）は Hyprland の規則に合わせた。
- 読み込んだ後（バインド、タイマー、イベントの中など）に `hl.config`、`hl.curve`、`hl.animation` を呼んでも、リロードを待たずにコアへ当てる（[実行中の設定の変更](#実行中の設定の変更)）。
- MeguriWM が使うのは次のキーである。ほかのキーは値を検証して覚え、`hl.get_config` で読めるが、効果はない（既定と違う値なら通知）。

| キー | 使い方 |
|---|---|
| `general.gaps_in`、`general.gaps_out` | 内側と外側の隙間。1 つの数か、辺ごとのテーブル（`{ top = 5, right = 10 }`。書かない辺は 0）。`"5"` のような数の文字列も数として読む（Hyprland と同じ）。`"5 10"` はエラー |
| `general.border_size` | ボーダーの幅。0 でボーダーを描かない |
| `general.gaps_workspaces` | 切り替えのアニメーションで、ワークスペースどうしの間に空ける幅（[workspace.md](workspace.md#切り替えのアニメーション)） |
| `general.col.active_border`、`general.col.inactive_border` | ボーダーの色（最大 10 色のグラデーションと角度に対応、Core Animation 経路。CPU フォールバック時は最初の色のみ） |
| `decoration.glow.enabled`、`decoration.glow.range`、`decoration.glow.render_power`、`decoration.glow.color`、`decoration.glow.color_inactive` | ウィンドウ内側の縁からの発光（Hyprland 0.57 の `CHyprInnerGlowDecoration` 互換、Core Animation 経路のみ。設定変更はリロードで即時反映） |
| `decoration.active_opacity`、`decoration.inactive_opacity` | フォーカスしているウィンドウと、それ以外のウィンドウの不透明度（0〜1、既定 1）。対象は、範囲内のアプリのタイルと浮動のウィンドウ。フォーカスは、ポインタと同じくトップレベルのもので見るので、ポップアップを開いても元のウィンドウは変わらない。Dock のブリッジが、ウィンドウの system alpha として設定する（[dock-injection.md](dock-injection.md)。アプリ自身が設定する alpha とは別の値で、掛け合わされる）。値が変わったウィンドウだけを送る。フォーカスが移って値が変わるときは、`fadeSwitch` のアニメーションでフェードする（[animation.md](animation.md#不透明度のフェード)）。ワークスペースの切り替えのフェードは、この値まで変える。範囲外に出たウィンドウ、タイルでも浮動でもなくなったウィンドウと、MeguriWM が止まったときは 1 に戻す。ボーダーは変えない。最小化したウィンドウ、隠したアプリのウィンドウ、別の Space のウィンドウは値を保ち、戻ったときもその値で現れる。リサイズのドラッグの後の代役（[animation.md](animation.md#代役)）は、alpha 1 のまま出す。代役の画像（`SLSHWCaptureWindowList`）に、ウィンドウの system alpha がもう入っている（`tools/fixture/opacity_e2e.py` で確かめた）。値が数でない（`0/0`）ときは 1 を使い、通知する。ブリッジにつなぎ直したときは、Dock が再起動して前の値が残っている場合に備えて、すべてのウィンドウへ一度ずつ送り直す。ブリッジが system alpha を変えられない（capabilities bit 3 がない）ときは効果なし。`decoration.fullscreen_opacity` とウィンドウルールの `opacity` は、まだ効果なし |
| `decoration.shadow.enabled` | false で、すべてのウィンドウの影を消す。対象は、範囲内のアプリのタイルと浮動のウィンドウ（`decoration.active_opacity` と同じ）。true でも、ウィンドウルールとワークスペースルールの `no_shadow` で、ウィンドウごとに消せる（[ウィンドウルール](#ウィンドウルール)、[ワークスペースルール](#ワークスペースルール)）。Dock のブリッジが、ウィンドウの tags の bit 3 を立てて消す（[dock-injection.md](dock-injection.md)。PoC 1 の 1-6 で、影と縁の白い線が消えることを目で確かめた）。macOS は影の形や色を、ほかのアプリのウィンドウに対しては変えさせないので、`decoration.shadow` のほかのキー（`range`、`color` など）は効果なし。影が変わるウィンドウだけを送る。範囲外に出たウィンドウ、タイルでも浮動でもなくなったウィンドウと、MeguriWM が止まったときは影を戻す。最小化したウィンドウ、隠したアプリのウィンドウ、別の Space のウィンドウは、そのままにする。アプリがもともと影なしで描いているウィンドウ（bit 3 が立っているもの）には触らない。ブリッジが影を変えられない（capabilities bit 6 がない）ときは効果なし |
| `decoration.dim_special` | スペシャルワークスペースを開いている間、そのディスプレイの下の番号のワークスペース（範囲外のアプリのウィンドウも含む）を、この濃さの黒で暗くする（0〜1、既定 0.2。0 で暗くしない）。Hyprland の `Renderer.cpp` と同じく、番号のワークスペースとスペシャルワークスペースの間に描く。ピン留めしたウィンドウは暗くしない。`decoration.blur.special = true`（と `decoration.blur.enabled`）なら、下を `decoration.blur.size` の半径でぼかす（Hyprland と同じく既定はぼかさない）。出るときと消えるときは、`specialWorkspaceIn` / `specialWorkspaceOut` の長さでフェードする（曲線は Core Animation の既定）。下の [暗くする窓](#暗くする窓) を参照 |
| `decoration.dim_around` | ウィンドウルールの `dim_around` のウィンドウの後ろを、この濃さの黒で暗くする（0〜1、既定 0.4）。ぼかさない |
| `general.layout` | `"dwindle"`（既定）か `"scrolling"`。ワークスペースルールの `layout` がなければ、すべてのワークスペースがこれで並ぶ（[Scrolling](#scrolling)）。ほかの値（`master` など）は dwindle で並べ、通知する |
| `dwindle.preserve_split`、`dwindle.smart_split`、`dwindle.precise_mouse_move` | 分割の向きを保つ（既定 false）、新しいウィンドウをカーソルの向きで入れる（既定 false）、マウスでの移動で離したタイルをカーソルの向きで入れる（既定 false）。どれかが true なら、配置し直しても分割の向きを変えない（[tiling.md](tiling.md#分割の向きと設定)） |
| `dwindle.split_width_multiplier`、`dwindle.force_split`、`dwindle.default_split_ratio`、`dwindle.split_bias` | 向きを決めるときに box の高さに掛ける数（0.1〜3.0、既定 1.0）、新しいウィンドウを入れる側（0 はカーソル、1 は前側、2 は後ろ側。既定 0）、新しい分割の比率（Hyprland の目盛りで 0.1〜1.9、既定 1.0 で半々）、前側に入れたときに比率を逆にする（1、既定 0）。数でない値（`0/0`）は 1 を使い、通知する |
| `dwindle.use_active_for_splits`、`dwindle.permanent_direction_override` | アクティブなウィンドウを分割する（既定 true。false ならカーソルに最も近いウィンドウ）、`preselect` の向きを使った後も残す（既定 false） |
| `animations.enabled` | false でアニメーションなし。ドラッグ中は、それでも見た目だけを transform で動かす（[animation.md](animation.md#アニメーションを切ったとき)） |
| `animations.workspace_wraparound` | true で、存在するワークスペースのうち最小と最大の番号の間の切り替えを、逆向きに動かす |
| `misc.disable_autoreload` | true で自動リロードしない |
| `input.follow_mouse`、`input.follow_mouse_threshold`、`input.mouse_refocus`、`input.follow_mouse_shrink`、`input.float_switch_override_focus` | ポインタの下のウィンドウへのフォーカス（[tiling.md](tiling.md#マウスに従うフォーカス)）。`follow_mouse = 3` は、クリックでフォーカスが移るのを止められないので、通知が出る |
| `misc.close_special_on_empty`、`binds.hide_special_on_workspace_change`、`input.special_fallthrough` | スペシャルワークスペース（[workspace.md](workspace.md#スペシャルワークスペース)）。最後のウィンドウがなくなったら閉じる（既定 true）、番号のワークスペースを切り替えたら閉じる（既定 false）、下のウィンドウにフォーカスしても閉じない（既定 false） |
| `misc.mouse_move_focuses_monitor`、`binds.window_direction_monitor_fallback`、`general.no_focus_fallback` | 複数のディスプレイ（[workspace.md](workspace.md#複数のディスプレイ)）。ポインタが入ったディスプレイにフォーカスする（既定 true）、方向のフォーカスと移動が隣のディスプレイへ続く（既定 true）、方向のフォーカスが回り込まない（既定 false） |
| `binds.workspace_center_on`、`cursor.no_warps`、`cursor.warp_on_change_workspace`、`cursor.warp_on_monitor_change` | ポインタを動かすこと（[workspace.md](workspace.md#ポインタ)）。別のディスプレイへ切り替えたとき、ウィンドウ（1、既定）かディスプレイの中央（0）へ動かす、動かさない（既定 false）、切り替えで動かす（0〜2、既定 0）、別のディスプレイへの切り替えで動かす（-1〜2、既定 -1 で前者に従う） |
| `meguriwm.super` | MeguriWM だけのキー。`"option"`（既定）か `"command"`。`SUPER` の意味を決める（[キー文字列](#キー文字列)）。Scrolling のトラックパッドとホイールで押すキーもこれである |
| `meguriwm.resize.scale`、`meguriwm.resize.drag_outline`、`meguriwm.resize.live` | リサイズの見せ方。`scale = true` で、大きさの変わるウィンドウを拡縮して見せる（既定 false。クリップする）。`drag_outline = true` で、リサイズのドラッグ中はウィンドウを据え置き、ボーダーだけをドラッグ位置に出す（既定 false。クリップするときだけ効く）。`live = true` ならリサイズのドラッグのステップごとに実ウィンドウを AX 経由でリサイズし、拡縮・クリップ・アウトラインの代理表示を使わない（既定 false。`scale` と `drag_outline` より優先する） |
| `scrolling.*`、`gestures.scrolling.*`、`meguriwm.scrolling.*` | Scrolling レイアウト（[Scrolling](#scrolling)） |

- `meguriwm.super` は `hl.config({ meguriwm = { super = "command" } })` と書く。Hyprland はこのキーを知らないので、同じファイルを Hyprland で読むと、このキーだけがエラーとして記録される（ほかの設定は効く）。両方で使うなら、MeguriWM 用のファイルに書き、共通の部分を `require` する。
- `meguriwm.resize.scale`、`meguriwm.resize.drag_outline`、`meguriwm.resize.live` は `hl.config({ meguriwm = { resize = { … } } })` と書く。これも Hyprland ではエラーになる。
- コマンドラインの `--no-animations` と `--no-borders` は、設定より優先する。
- `--no-clip` は、`meguriwm.resize.scale = true` より広い。リサイズを拡縮して見せるのに加えて、ウィンドウをビューポートで切り取らない（[animation.md](animation.md#クリップを使えないとき)）。設定は、代役のスレッドとビューポートのクリップをそのまま使う。
- `meguriwm.resize.live = true` は `scale` と `drag_outline` より優先する。途中で切り替えると、進行中のドラッグの代理表示（留めたウィンドウ、クリップ、代役、プレート）を片付けてから、新しい見せ方で続ける（[animation.md](animation.md#実ウィンドウのライブリサイズmeguriwmresizelive)）。
- `--drag-outline` は `meguriwm.resize.drag_outline = true` と同じ見せ方（[animation.md](animation.md#ドラッグ中)）で、設定より優先する。どちらも、次に始まるドラッグから効く。どちらのフラグも `config::Overrides` として設定の読み込みに渡すので、設定を読み直しても（自動リロード、`hl.config`）、argv の指定が設定に負けることはない。

### Scrolling

`general.layout = "scrolling"` で、ワークスペースのタイルを横に並べた列のテープにする（[tiling.md](tiling.md#scrolling-レイアウト)）。ワークスペースごとには、ワークスペースルールの `layout` で選ぶ（[ワークスペースルール](#ワークスペースルール)）。

```lua
hl.config({
    general = { layout = "scrolling" },
    scrolling = { column_width = 0.5, explicit_column_widths = "0.333, 0.5, 0.667, 1.0" },
    meguriwm = { scrolling = { focus_fit = "on_overflow", trackpad_scroll_speed = 1.2 } },
})
```

Hyprland のキー（`scrolling.*` の 9 個と `gestures.scrolling.*` の 2 個）は、Hyprland と同じ型、範囲、既定値で読む。

| キー | 既定 | 内容 |
|---|---|---|
| `scrolling.column_width` | `0.5` | 新しい列の幅（`work` に対する割合、0.1〜1.0） |
| `scrolling.direction` | `"right"` | `"right"` だけ。ほかの値は通知して `"right"` にする |
| `scrolling.explicit_column_widths` | `"0.333, 0.5, 0.667, 1.0"` | `colresize +conf`/`-conf` で巡る幅。カンマで区切った割合（0.05〜1 に丸める）か `<N>px`。読めない項目があれば、通知して既定の幅を使う |
| `scrolling.focus_fit_method` | `1` | `0`（`center`）、`1`（`fit`）、`2`（`clamped_center`）。名前でも書ける。書いたときだけ効く（下の `focus_fit` の順） |
| `scrolling.follow_focus` | `1` | ポインタに従うフォーカスにカメラが付いていくか。0 以下は付いていかない、1 は `follow_min_visible` 以上見えている列だけ、2 以上はいつも |
| `scrolling.follow_min_visible` | `0.4` | `follow_focus = 1` で付いていく、列の見えている割合（0〜1）。Hyprland はモニタの幅で割るが、列自身の幅で割る |
| `scrolling.fullscreen_on_one_column` | `true` | 列が 1 つだけのとき、`work` の幅いっぱいにする |
| `scrolling.wrap_focus` | `true` | `focus l`/`r` が端で反対の端へ回る（隣のディスプレイがなければ） |
| `scrolling.wrap_swapcol` | `true` | `swapcol` が端で反対の端と入れ替える |
| `gestures.scrolling.move_snap_to_grid` | `true` | スワイプを離したとき、列を揃える位置に着地する。false なら、予想した位置に着地する |
| `gestures.scrolling.move_snap_cursor` | `true` | 着地した後、ポインタがアクティブな列の外なら、その列へ動かす（`cursor.no_warps` なら動かさない） |

MeguriWM だけのキー（`meguriwm.scrolling.*`）は、`hl.config({ meguriwm = { scrolling = { … } } })` と書く。`meguriwm.super` と同じく、Hyprland ではエラーになる。

| キー | 既定 | 内容 |
|---|---|---|
| `meguriwm.scrolling.focus_fit` | `"on_overflow"` | アクティブな列が変わったときのカメラ。`"on_overflow"`、`"fit"`、`"center"`、`"clamped_center"`（[tiling.md](tiling.md#カメラ)） |
| `meguriwm.scrolling.center_single_column` | `true` | `fullscreen_on_one_column = false` で列が 1 つだけのとき、中央に置く |
| `meguriwm.scrolling.restore_prev_on_close` | `true` | 右に開いた列をすぐ閉じたら、元の列とカメラに戻る |
| `meguriwm.scrolling.respect_min_width` | `true` | 列を、アプリの最小の幅（`AXMinimumSize` と、縮めるのを拒んだ幅）より狭くしない |
| `meguriwm.scrolling.trackpad_scroll` | `true` | `SUPER` + 2 本指の横スワイプでテープを動かす |
| `meguriwm.scrolling.trackpad_scroll_speed` | `1.0` | スワイプの量に掛ける数（0.1〜5.0） |
| `meguriwm.scrolling.trackpad_invert` | `false` | スワイプの向きを逆にする。macOS の量にはシステムの「ナチュラルなスクロール」がもう入っているので、既定のままでテープが指に付いてくる |
| `meguriwm.scrolling.wheel_scroll` | `true` | `SUPER` + ホイールの 1 ノッチで隣の列へ移る |
| `meguriwm.scrolling.struts_left`、`meguriwm.scrolling.struts_right` | `0` | `work` の左右から、さらに空ける幅（0〜500pt）。隣の列がその帯に覗く |

ポインタの操作（`meguriwm.mouse.*`）は、Option（`SUPER`）なしの左ボタンで、タイルを直接動かし・大きさを変える。Hyprland の `bindm` を書かなくても、macOS のウィンドウを掴むのと同じ手で効く（[tiling.md](tiling.md#マウスでの移動)）。

| キー | 既定 | 内容 |
|---|---|---|
| `meguriwm.mouse.drag_title_bar` | `true` | タイルの上部の帯（タイトルバー）を左で掴んで動かすと、そのタイルを持ち上げ、離した点で並びを変える。Option + 左のドラッグと同じ |
| `meguriwm.mouse.title_bar_height` | `28` | その帯の高さ（pt）。`0` ならタイトルバーでは何も始まらない |
| `meguriwm.mouse.resize_on_border` | `true` | タイルの枠の際（内側も外側も）を左で掴んで動かすと、その辺の分割を動かす。縦の隙間は左右の辺、横の隙間は上下の辺、角は両方。動かす先が無い辺（ワークスペースに 1 枚だけのタイルの辺、高さいっぱいの列の上下、スクロールレイアウトの列の先頭の上と末尾の下）は掴まず、押下はアプリへ渡す |
| `meguriwm.mouse.border_grab_area` | `6` | 枠の外側の、どこまでをその辺とみなすか（pt）。`0` なら枠の内側だけ |

- 掴むのは、表示されているタイルだけである。浮動のウィンドウ、隠れたワークスペースやテープの画面外に置いたウィンドウ、開いているスペシャルワークスペースの下のウィンドウは対象にしない（浮動のウィンドウの上では、アプリのドラッグがそのまま通る）。
- 押した点の上に、普通のウィンドウより上のレベルのウィンドウ（スクリーンショットの範囲選択、メニュー、通知の帯）があるときは掴まない。押下はそのまま渡る。
- `drag_title_bar` は、アプリが自分でタイトルバーを描いているウィンドウでは効かない（ブラウザのタブ帯、Electron アプリ、ミュージックなど。`AXWindow` の子にウィンドウ全体を覆う `AXGroup` があるアプリ）。そのアプリのタブやボタンはアプリのもので、押下を飲み込むとタブのドラッグなどが動かなくなるためである。辺のリサイズと Option + 左はそのまま効く。
- 押して 3pt 動かすまではクリックのままである。動かさずに離せば、押下と解放がそのままアプリへ届く（メニューやタイトルバーのダブルクリックなどが効く）。
- 修飾キーが付いた押下は、これらの操作にはならない（Option + 左は今までどおりキーマップのドラッグである）。

- カメラの規則は、`meguriwm.scrolling.focus_fit` を書けばそれ、なければ `scrolling.focus_fit_method` を書けばそれ、どちらも書かなければ `on_overflow` である。Hyprland の設定をそのまま読んでも、`focus_fit_method` を書いていなければ Niri の動きになる。
- ホイールの向き: ノッチの量が正なら左の列へ、負なら右の列へ移る。macOS の量にはシステムの「ナチュラルなスクロール」がもう入っているので、それを入れていると、回す向きと移る向きが逆になる。`trackpad_invert` はホイールには効かない。
- `hl.get_scrolling_offset()` は、フォーカス中のディスプレイの前面のワークスペース（スペシャルワークスペースが開いていればそちら）が Scrolling なら、そのカメラの位置（`work` の左端に見せるテープの点、`camera_x`。空のテープでは `0`）を返す。Scrolling 以外なら `nil`。
- `hl.set_scrolling_offset(n)` は、同じテープのカメラを `n` へ動かし、`true` を返す。`inhibit_scroll` の間も、負の値も動かす（Hyprland は負の値を `false` にし、`inhibit_scroll` の間は動かさない）。列が 1 つだけなら、その規則の範囲に収める。非有限値（`0/0` や `1/0`）はエラーを報告して `false`、テープがない・空のテープ・数でない値なら `false`。

## ワークスペースルール

`hl.workspace_rule` で、条件に合うワークスペースの隙間を変えられる。たとえば、タイルが 1 つのときは左右に 300pt、2 つのときは 150pt 空ける。

```lua
hl.workspace_rule({ workspace = "w[tv1]", gaps_out = { top = 20, right = 300, bottom = 20, left = 300 } })
hl.workspace_rule({ workspace = "w[tv2]", gaps_out = { top = 20, right = 150, bottom = 20, left = 150 } })
```

- 条件（`workspace`）の文法は Hyprland と同じ（[rules.md §3.1](../research/hyprland-lua-config/rules.md#31-ワークスペース条件の文法)）。番号（`3`）、`r[A-B]`、`w[…]`、`s[…]`、`n[…]`、`m[…]`、`f[…]` を読み、文はすべて成り立つときに当たる。実装は `meguri-core/src/rule.rs` にある。
- `w[…]` はワークスペースのウィンドウを数える。`t` はタイル、`f` は浮動のウィンドウだけを数える。最小化した、アプリを隠した、などで管理から外れたウィンドウは数えない。隠れたワークスペースのウィンドウも数える（Hyprland でも、表示していないワークスペースのウィンドウは hidden ではない）。`v` は付けても同じ数になる。`p` はピン留めしたウィンドウだけを数える。ピン留めできるのは浮動のウィンドウだけなので、`t` と一緒なら 0 個である。MeguriWM にはグループがないので、`g` を付けると 0 個と数える。
- スペシャルワークスペースには、`special`（`special:special`）と `special:<名前>`、`s[true]` が当たる。番号、`r[…]`、素の名前は当たらない。MeguriWM には、名前付きのワークスペースも全画面もない。そのため `name:X` と素の名前はどれにも当たらず、`n[false]` と `f[-1]` はいつも成り立つ（Hyprland でも、スペシャルワークスペースは名前付きとみなさない）。番号のワークスペースの名前はその番号、スペシャルワークスペースの名前は `special:<名前>` なので、`n[s:1]` は 1 や 10 に、`n[s:special]` はすべてのスペシャルワークスペースに当たる。
- `m[…]` は、そのワークスペースが今あるディスプレイに当たる。中身は `monitor` フィールドと同じ Hyprland のモニタのセレクタ（`desc:DELL`、名前、UUID、番号、`current`、`l`/`r`/`u`/`d`、`+1`/`-1`）で、Hyprland と同じくフォーカスのあるディスプレイから数える。ほかの文と並べて書ける（`m[desc:DELL] w[tv1]` は、DELL のディスプレイの上で見えるタイルが 1 つのワークスペース）。どのディスプレイにも当たらないセレクタ（つないでいないディスプレイの名前、`+x` など）は、当たらない。
- 当たったルールを、作った順に重ねる。設定したフィールドだけ上書きし、後のルールが勝つ。どのルールも設定しないものは、`general.gaps_in` と `general.gaps_out` のままになる。Hyprland と同じく、条件は配置するたびに照合し直す。ウィンドウが出入りしたとき、ワークスペースが別のディスプレイへ移ったとき、ディスプレイをつないだり外したりしたときに、隙間が変わる。新しいタイルをどのウィンドウの、どちらの半分に入れるかは、そのタイルを数える前の隙間で決める（Hyprland の dwindle が、前回の配置の箱で決めるのと同じ）。入れた後の配置は、そのタイルを数えた隙間で行う。
- 同じ条件の文字列で、有効なルールがあれば、そのルールに重ねて、同じハンドルを返す（Hyprland と同じ）。
- 空白は、Hyprland と同じく ASCII の空白（`\v` を含む）だけを読み飛ばす。全角の空白は空白とみなさない。
- 条件が読めないとき、Hyprland は照合のたびにログを出し、当たらないものとして扱う。MeguriWM では、登録したときに設定のエラーにする。ルールは残るが、どこにも当たらない。
- `gaps_in`、`gaps_out` の値は `hl.config` の隙間と同じ規則で読む。`animation` は、そのワークスペースへ切り替えるときのアニメーションの style になる（入ってくる方にも出ていく方にも効く。Hyprland と同じく、検証しない）。`monitor` はワークスペースをそのディスプレイに結び付け、`default = true` はそのディスプレイが最初に表示するワークスペースにする（[workspace.md](workspace.md#ワークスペースのルールの-monitor-と-default)）。`monitor` の書き方は Hyprland のモニタのセレクタと同じである。`no_shadow = true` は、そのワークスペースのウィンドウの影を消す（`decoration.shadow.enabled` を参照）。ウィンドウルールの `no_shadow` があれば、Hyprland と同じくそちらが勝つ。`no_shadow = false` は何もしない（Hyprland でも、true のときだけ当てる）。結び付けられるのは、番号（1〜10）か `special:<名前>` の条件のルールだけで、ほかの条件の `monitor` と、`monitor` のない `default` は効果なしと通知する。`layout = "scrolling"` / `"dwindle"` は、そのワークスペースのレイアウトを `general.layout` の代わりに決める（[Scrolling](#scrolling)）。ほかの名前は効果なしと通知する。ウィンドウの出入りでレイアウトが切り替わらないよう、`layout` を書けるのは、ワークスペースが何を持つかやどこにあるかによらない条件（番号、名前、`special`/`special:<名前>`、`r[…]`、`n[…]`）のルールだけで、`w[…]`、`f[…]`、`s[…]`、`m[…]` を含む条件では設定のエラーにする（ルールのほかのフィールドは効く）。レイアウトを決めるのは、ワークスペースに最初のタイルが入るときと、リロードの後の次の配置である。違っていれば、そこで並べ替える（[tiling.md](tiling.md#入れる閉じる)）。ほかのフィールド（`border_size`、`layout_opts` など）は、型を確かめた上で効果なしと通知する。`on_created_empty` は、Hyprland と同じく非推奨とも通知する。知らないフィールドはエラー。
- ハンドルの `set_enabled` は、Hyprland と同じく真偽値でなければ Lua のエラーにする。読み込みの後（バインドやタイマーの中）で `set_enabled` を呼ぶか、ルールを作り直すと、すぐに隙間が変わる。

## ウィンドウルール

`hl.window_rule` で、条件に合うウィンドウを、MeguriWM が初めて管理するときに浮かせたり、決まったワークスペースへ送ったりできる。仕様とキー名は Hyprland と同じ（[rules.md §1](../research/hyprland-lua-config/rules.md#1-hlwindow_rulespec)）。照合する値は macOS のものにした。

```lua
-- 設定アプリと計算機は浮かせて、可視領域の中央に置く
hl.window_rule({ name = "float-utilities",
                 match = { class = [[^com\.apple\.(systempreferences|calculator)$]] },
                 float = true, center = true })
-- Safari は 2 番へ（そこへ切り替わる）。ミュージックは 9 番へ静かに送る
hl.window_rule({ match = { class = [[^com\.apple\.Safari$]] }, workspace = "2" })
hl.window_rule({ match = { class = [[^com\.apple\.Music$]] }, workspace = "9 silent" })
-- ターミナルの "scratch" という題のウィンドウは、スペシャルワークスペースに浮かせる
hl.window_rule({ match = { class = [[^com\.mitchellh\.ghostty$]], title = "scratch" },
                 workspace = "special:term", float = true,
                 size = { "monitor_w*0.6", "monitor_h*0.6" }, center = true })
```

照合（`match`）:

- `class` と `initial_class` はアプリのバンドル ID（`com.apple.finder` など）。バンドル ID のないアプリは、アプリの名前。バンドル ID は変わらないので、2 つは同じ値になる。`title` と `initial_title` はウィンドウの題。照合はルールを読むとき（下）の 1 回だけなので、2 つとも、そのときの題である。
- 正規表現は Hyprland の RE2 と同じく文字列全体に当て、`negative:` で反転する。Rust の `regex` クレートで読む（RE2 と同じ系統の文法。`(?i)` も使える）。読めない正規表現は、Hyprland と同じく当たらない（`negative:` 付きならいつも当たる）。Hyprland は何も言わないが、MeguriWM ではルールを作ったときに設定のエラーにする。
- `float` は、macOS の上でタイルにできない（大きさの変わらない、パネル、ダイアログなど）ので浮かせるウィンドウなら true。`pin` と `focus` はいつも false（Hyprland でも、照合はフォーカスを与える前）。`workspace` はワークスペースルールと同じ条件の文法で、ウィンドウが入るはずのワークスペース（`workspace` の効果を当てる前）に当てる。
- MeguriWM のウィンドウが持たない性質は、Hyprland でそれがないウィンドウと同じに当たる。`xwayland`、`group`、`modal`、`fullscreen` はいつも false（ネイティブのフルスクリーンのウィンドウは管理しない）、`fullscreen_state_*` は 0、`content` は none、`tag` にはどのタグも当たらない（`negative:` なら当たる）、`xdg_tag` にはいつも当たらない、`namespace` は素通りする。どれも通知を出す。
- 照合を 1 つも持たないルールは、Hyprland と同じく何にも当たらない。

効果:

| キー | MeguriWM での扱い |
|---|---|
| `float`、`tile` | true で浮かせる（`tile` は逆）。タイルにできないウィンドウも `float = false` でタイルにする。コマンドで切り替えたのと同じ扱いで、セッションにも残る |
| `workspace` | 番号（1〜10）、`+N`/`-N`（表示中の番号から）、`special`/`special:<名前>`。後ろに ` silent` で、切り替えずに送る。`unset` か空の文字列で、前のルールの指定を取り消す。ほかの書き方（`name:`、`empty`、`previous` など）は効果なしと通知する |
| `pin` | 浮いたウィンドウをピン留めする。タイルなら何もしない |
| `size`、`move`、`center` | 浮いたウィンドウの大きさと位置。順に `size`（左上の角を保って大きさを変える。Hyprland で位置を持つウィンドウと同じで、macOS のウィンドウはいつも位置を持つ）、`move` か `center` を当てる。`center = false` と空の `move` は、前の `move`・`center` を取り消す。空の `size` は前の `size` を取り消す。アプリが描く前の小さなウィンドウ（5pt 未満）は、大きさが付いてから置く |
| `no_shadow` | true でウィンドウの影を消し、false で（ワークスペースルールの `no_shadow` があっても）残す（`decoration.shadow.enabled` を参照。それが false なら、どのウィンドウにも影はない）。Hyprland と同じく動的な効果で、下のとおり照合し直す |
| `dim_around` | true で、ウィンドウが見えている間、そのディスプレイのウィンドウの後ろ全体を `decoration.dim_around` で暗くする。動的な効果。Hyprland はこのウィンドウごとに 1 枚ずつ描くが、MeguriWM はディスプレイごとに 1 枚を、いちばん奥のこのウィンドウのすぐ後ろに置く（間のウィンドウは二重には暗くならない） |
| `border_color` | ボーダーの色。動的な効果。1 色か `{ colors = {…}, angle = 度 }` のテーブルは、アクティブ側だけを決める。ほかの文字列は Hyprland の古い書き方で読む（2 色なら「アクティブ 非アクティブ」、それ以外は最初の `Ndeg` までがアクティブのグラデーション、残りが非アクティブのグラデーション）。`match` に `focus = true` があれば、非アクティブ側だけを書いてもアクティブ側に入れる（`focus = false` なら逆）。Hyprland と同じく、側ごとに後のルールが勝ち、書かなかった側は `general.col.*` のまま。色が変わるときは `border` のアニメーションでフェードする（`borderangle` は回らない。回るのはフォーカスを得たときだけ）。`whole_monitor`（文字列の中でも、テーブルの `whole_monitor = true` でも）は効果なしと通知する。1 つのグラデーションに 11 色以上あれば、Hyprland と同じくエラー |
| `scrolling_width` | Scrolling のワークスペースに入るときの列の幅（`work` に対する割合）。0.05〜1 に丸める（Hyprland は丸めない）。空の文字列で、前のルールの指定を取り消す。ほかの静的な効果と違い、ウィンドウをテープに新しい列として入れるたびに照合する（ほかのワークスペースから移したとき、浮動から戻したときも。`workspace` の条件は入る先のワークスペースに当てる）。ドラッグで落としたときは使わない |
| `border_size` | 0 以下でボーダーを消す。動的な効果。0 より大きい値はボーダーを出すが、幅は `general.border_size` のまま（幅は効果なしと通知する）。`general.border_size` が 0 なら、どのウィンドウにもボーダーはない。Hyprland と違い、ボーダーを消したタイルも `general.border_size` の分だけ縮めたままで、周りにその幅の隙間が残る（Hyprland はボーダーのないウィンドウで割り当てを埋める）。ワークスペースに入る前のウィンドウ（レイアウトを待つ新しいウィンドウ、ディスプレイが落ち着くまでのウィンドウ）も照合し、そのときの `workspace` の条件は当たらない |
| ほか（`opacity`、`rounding`、`no_focus` など） | 値を Hyprland の型で確かめた上で、効果なしと通知する。知らないキーはエラー |

- `size` と `move` の式は、Hyprland の muParser と同じ演算子、関数（`log` は自然対数、`rint` は `floor(x + 0.5)`）、定数（`_pi`、`_e`）、変数（`monitor_w`、`monitor_h`、`window_w`、`window_h`、`window_x`、`window_y`、`cursor_x`、`cursor_y`）で読む。`monitor_*` と位置の原点は、ウィンドウのディスプレイの可視領域（メニューバーと Dock を除いた、タイルを並べる領域）にした。`move = "0 0"` はメニューバーのすぐ下の左端になる。式の誤りは、Hyprland はウィンドウに当てるときにログを出すが、MeguriWM では作ったときに設定のエラーにする。
- 動的な効果（`no_shadow`、`dim_around`、`border_color`、`border_size`）は、Hyprland と同じく、照合する値が変わるたびに照合し直す。MeguriWM では、処理のたびに範囲内のすべてのウィンドウを照合する（その効果のあるルールがないときは照合しない）。このときの `title` は今の題、`initial_title` は初めて管理したときの題、`float` は浮いているか、`pin` はピン留めしているか、`focus` はフォーカスしているか（不透明度と同じく、トップレベルのウィンドウで見る）、`workspace` は今いるワークスペースである。
- 静的な効果を読むのは、MeguriWM がウィンドウを初めて管理するときの 1 回だけである（Hyprland がウィンドウを map したときに静的な効果を読むのと同じ）。起動したときに開いていたウィンドウも、このときに読む。ただし、`workspace` で送っても切り替えない（起動のたびに表示が動かないように）。前回のセッションから引き継いだウィンドウは、前と同じ場所に戻すので読まない。リロードや `set_enabled` でルールが変わっても、管理中のウィンドウはそのままである。
- 当たったルールを作った順に重ね、後が勝つ。1 つのテーブルの中の効果の順は、Hyprland と同じく Lua の `pairs` の順で、決まらない。同じ `name` で作り直すと、前のルールに足す（照合は同じ性質を置き換え、効果は後ろに足す。`enabled` を書かなければ有効に戻る）。
- `workspace` で表示していないワークスペースへ送ると、Hyprland と同じくそこへ切り替え、そのウィンドウにフォーカスする（前面のアプリのウィンドウなら macOS がフォーカスするので、後ろのアプリのものだけ MeguriWM がフォーカスを頼む）。
- ` silent` のときと、スペシャルワークスペースが開いている上で番号のワークスペースへ送るとき（Hyprland と同じ）は切り替えない。前面のアプリのウィンドウには macOS がフォーカスを移すので、前に MeguriWM の管理するウィンドウでフォーカスがあったもの（なければ、表示中のワークスペースで最後にフォーカスしたもの）へ戻す。フォーカスが macOS から届く順序（ウィンドウより先か後か、起動中に一瞬どこにもないか）によらない。後ろのアプリのウィンドウは macOS がフォーカスしないので、何もしない。送った後で、そのウィンドウをユーザーがフォーカスすれば（Cmd-Tab など）、そのワークスペースを表示する。フォーカスを戻すのは、同じ処理の中でユーザーのコマンドがフォーカスを動かしていないときだけである。
- 実装は、照合と式が `meguri-core/src/window_rule.rs`、ウィンドウへの適用が `meguri-core/src/tiling.rs`（`map_new`、`arriving`、`arrived`、`no_shadow`）にある。

## アニメーション

- `hl.curve` は bezier と spring を受け付ける。`hl.animation` はアニメーションの木（Hyprland の `animationTree`）をそのまま持ち、親の設定を子が受け継ぐ。`leaf` の名前、`speed`（100ms 単位）、`bezier`、`style` を Hyprland と同じく検証する。曲線はリロードで既定に戻る。読み込んだ後に呼んでも、すぐに当てる（[実行中の設定の変更](#実行中の設定の変更)）。
- MeguriWM が使う葉は次のとおりである。
  - `windowsMove`: タイルと浮動のウィンドウの動き（[animation.md](animation.md)）。親の `windows`、`global` の設定も効く。
  - `border`: ボーダーの色のフェード（[border.md](border.md#色)）。
  - `borderangle`: グラデーションボーダーの角度回転（`loop` は Core Animation の `CABasicAnimation` により WindowServer 側でゼロ IPC 回転、`once` はフォーカス時に 1 周）。
  - `workspacesIn`、`workspacesOut`: ワークスペースの切り替えで、入ってくるワークスペースと出ていくワークスペースの動き（[workspace.md](workspace.md#切り替えのアニメーション)）。親の `workspaces` の設定も効く。`style` も使う。
  - `specialWorkspaceIn`、`specialWorkspaceOut`: スペシャルワークスペースを開く・閉じるときの動き（[workspace.md](workspace.md#スペシャルワークスペースのアニメーション)）。親の `specialWorkspace`、`workspaces` の設定も効く。`style` も使う。
  - `fadeSwitch`: フォーカスが移ったときの不透明度（`decoration.active_opacity` / `inactive_opacity`）の変化（[animation.md](animation.md#不透明度のフェード)）。親の `fade` の設定も効く。
- `workspaces` の葉の `style` は、Hyprland と同じく、`slide`、`slidevert`、`fade` と、`slide` で始まるもの（`%` があれば、最後の空白の後の語から最後の 1 文字を除いたものが整数で始まること）だけを受け付ける。
- `windowsMove` を無効にしても、ワークスペースの葉が有効なら、切り替えだけが動く（ほかの配置は、アニメーションなしと同じく、すぐに行う。ドラッグ中は見た目だけを transform で動かす）。
- そのほかの葉（`fadeIn`、`windowsIn`、`layers` など）に既定と違う設定をすると、効果なしの通知になる。`fade` は `fadeSwitch` が受け継ぐので通知しない（ほかの `fade*` の葉には効かない）。
- spring の曲線は、hyprutils と同じく、`speed` を使わず、ばねが落ち着くまで動く（[animation.md](animation.md#spring)）。

## キーバインド

`hl.bind(keys, dispatcher, opts)` で登録する。`dispatcher` は `hl.dsp.*` が返すものか、Lua の関数である。

### キー文字列

文法は Hyprland と同じで、修飾キー、キーの順に `+` でつなぐ（`"SUPER + SHIFT + h"`。空白は無視し、大文字小文字を区別しない）。名前は macOS のものにする（[hyprland-lua-config.md §6.1](../research/hyprland-lua-config.md#61-決めたこと)）。

- **修飾キー。**
  - `SUPER`（`WIN`、`LOGO`、`MOD4`、`META` も同じ）: 既定は Option。`meguriwm.super = "command"` で Command になる。Hyprland の設定の `SUPER` のバインドは、そのまま Option のバインドになり、macOS の Command のショートカットとぶつからない。
  - `ALT`、`MOD1`、`OPT`、`OPTION`: Option。
  - `CMD`、`COMMAND`: Command。
  - `SHIFT`、`CTRL`、`CONTROL`: Hyprland と同じ。
  - `CAPS`、`MOD2`、`MOD3`、`MOD5`: macOS の修飾キーにないので、エラー。
  - 左右付きの名前（`SUPER_L`、`SHIFT_R` など）と、修飾キーそのものをトリガーにするバインド（`Command`、`RightOption` などのキー名）: 外す。
  - 修飾キーは完全に一致する必要がある（`SUPER + h` は Option + Command + h では動かない）。`ignore_mods` を付けると、修飾キーを見ない。
- **キー。** 仮想キーコードの定数の名前から `kVK_ANSI_` か `kVK_` を除いたもの（`A`、`1`、`Minus`、`Equal`、`Return`、`Space`、`Tab`、`Escape`、`LeftArrow`、`F1`、`Keypad1`、`JIS_Yen` など。110 個）。物理的な位置で照合するので、キーボードの配列に左右されない（JIS 配列の `Equal` は ^ のキー）。英字、数字、`space`、`Return`、`Tab`、`Escape` などは Hyprland の名前のまま当たる。
  - `code:N` は仮想キーコード（10 進）。
  - Hyprland だけの名前（xkb の keysym 名）はエラーにし、macOS の名前が分かるものは添える（`left` → `LeftArrow`、`BackSpace` → `Delete`、`XF86AudioMute` → `Mute` など）。
- **マウス。** `mouse:N` は `CGMouseButton` の番号（0〜31。`mouse:0` が左、`mouse:1` が右）。Hyprland の `mouse:272` などはエラーにし、書き直す先を示す。マウスに付けられるのは `window.drag()` と `window.resize()` だけで、左と右のボタンだけである。
- **外すもの。** スクロール（`mouse_up` など）、`switch:`、2 つ以上のキーの chord。
- `catchall` は submap の中だけで使える（Hyprland と同じ）。

### dispatcher

`hl.dsp` の 53 個はすべてあり、呼べる。MeguriWM にあるものは次のとおりで、ほかのものと、下の表にない引数の書き方を使ったバインドは外す（[エラーと通知](#エラーと通知)）。`hl.dispatch` でその場で呼ぶと、`{ ok = false, code = "unavailable", error = … }` を返す。

| dispatcher | MeguriWM での動作 |
|---|---|
| `focus({ direction })` | その方向のウィンドウにフォーカスを移す。方向は `left`/`right`/`up`/`down`（`l`/`r`/`u`/`d` も） |
| `focus({ workspace })` | ワークスペースを表示する。1〜10 の番号か、`"+N"`/`"-N"`（今の番号のワークスペースからの相対。1〜10 で止まる）、`"r+N"`/`"r-N"`/`"r~N"`（今のディスプレイが表示できる番号で数える。[workspace.md](workspace.md#ディスプレイで数える番号)）、`"special"`/`"special:<名前>"`（スペシャルワークスペースを開く。開いていれば何もしない）。11 以上と、ほかの書き方（`e+1`、`m~1`、`name:` など）は外す。`special:` の後ろが空なら、Hyprland と同じく `Invalid workspace` のエラー。別のディスプレイにあれば、そこへフォーカスが移る。`on_current_monitor = true` なら、今のディスプレイに持ってくる（旧 `focusworkspaceoncurrentmonitor`） |
| `focus({ monitor })` | そのディスプレイにフォーカスする（旧 `focusmonitor`）。`monitor` は Hyprland のモニタのセレクタ（`current`、`l`/`r`/`u`/`d`、`+1`/`-1`、番号、名前、`desc:…`。数値でもよい） |
| `window.move({ direction })` | その方向へ動かす（旧 `movewindow <dir>`）。端を越えると、隣のディスプレイのワークスペースへ入る。Scrolling のワークスペースでは Niri と同じく、1 枚の列は列ごと動き、2 枚以上の列からは新しい列として出る（[tiling.md](tiling.md#ディスパッチャ)）。`group_aware` は効果なし |
| `window.move({ monitor, follow })` | そのディスプレイで表示しているワークスペースへ移す（旧 `movewindow mon:`）。`follow = false` ならフォーカスを残す |
| `workspace.move({ workspace, monitor })` | ワークスペース（省くと今のもの）をそのディスプレイへ移す（旧 `moveworkspacetomonitor`）。`monitor` がなければエラー |
| `workspace.swap_monitors({ monitor1, monitor2 })` | 2 つのディスプレイが表示しているワークスペースを入れ替える（旧 `swapactiveworkspaces`） |
| `window.move({ workspace, follow })` | フォーカスのあるウィンドウを、そのワークスペースへ移す（`workspace` は `focus` と同じ書き方）。`follow = false` なら表示は変えない（旧 `movetoworkspacesilent`） |
| `workspace.toggle_special(name)` | スペシャルワークスペースを開く / 閉じる（旧 `togglespecialworkspace`）。`name` を省くか空なら `special` |
| `window.swap({ direction })` | その方向のウィンドウと入れ替える |
| `window.float({ action })` | 浮動化を切り替える。`action` は `toggle`（既定）、`enable`/`on`、`disable`/`off` |
| `window.pin({ action })` | ピン留めを切り替える（[workspace.md](workspace.md#ピン留め)）。`action` は `float` と同じ。浮動のウィンドウだけが対象で、タイルでは何もしない（Hyprland は `Window does not qualify to be pinned` の警告を出すが、ここでは出さない） |
| `window.resize({ x, y, relative = true })` | フォーカスのあるウィンドウをリサイズする。向きは Hyprland と同じで、正の値はタイルの境界を右（下）へ動かす。右や下にあるタイルは正の値で縮む。浮動のウィンドウは中心を保って `x` だけ広く、`y` だけ高くなる（[tiling.md](tiling.md#リサイズ)）。`relative = true` のない絶対の指定は外す |
| `layout(msg)` | Hyprland の `layoutmsg`。dwindle の `togglesplit`、`swapsplit`、`rotatesplit [角度]`、`preselect <向き>`、`splitratio <値> [exact]`、`movetoroot [active] [unstable]` を受け付ける（[tiling.md](tiling.md#レイアウトメッセージ)）。Scrolling の `focus`、`move`、`colresize`、`rowresize`、`resetheight`、`togglemax`、`fit`、`swapcol`、`movecol`、`movecoltoworkspace`、`movecoltomonitor`、`promote`、`expel`、`consume`、`consume_or_expel`、`center`、`centervisible`、`fit_into_view`、`inhibit_scroll` も受け付ける（[tiling.md](tiling.md#scrolling-のレイアウトメッセージ)）。dwindle のメッセージは dwindle のタイルに、Scrolling のメッセージは Scrolling のワークスペースにだけ効く。master と monocle のメッセージと、`movetoroot` の `active` 以外のウィンドウのセレクタは外す。書式が壊れているもの（知らないメッセージ、`preselect` の向きがない、`rotatesplit` の角度が整数でない、`splitratio` の値が数でない、`focus` の向きがない、`colresize` の幅が読めないなど）はエラー（Hyprland は実行したときにエラーにする）。`hl.dispatch` でその場で呼ぶと、ほかのコマンドと同じく、タイルが 1 枚で何も変わらなくても `{ ok = true }` を返す |
| `window.drag()`、`window.resize()`（引数なし） | マウスのボタンに付けたとき、ポインタの下のウィンドウを動かす / サイズを変える（[tiling.md](tiling.md#マウスでの移動)） |
| `exec_cmd(cmd)` | コマンドを起動する |
| `submap(name)` | submap に入る（`"reset"` で既定に戻る） |
| `reload_config()` | 設定を読み直す |
| `exit()` | meguriwm を終える（隅に置いたウィンドウを戻してから） |
| `no_op()` | 何もしない |

ウィンドウを選ぶ引数（`window = …`）は使えない。対象はいつもフォーカスのあるウィンドウである（外す）。

### オプション

| オプション | 扱い |
|---|---|
| `repeating` | 押しっぱなしの自動リピートでも実行する（Hyprland の `binde`） |
| `release` | 離したときに実行する |
| `non_consuming` | キーを飲み込まず、アプリにも渡す |
| `ignore_mods` | 修飾キーを見ない |
| `submap_universal` | どの submap でも効く |
| `mouse` | マウスのバインド。付けなくても、`mouse:N` と `window.drag()`/`window.resize()` の組なら同じに動く |
| `description`、`desc` | 受け付ける（Keybind から読める） |
| `long_press`、`click`、`drag` | 外す |
| `transparent`、`locked`、`dont_inhibit`、`allow_input_capture`、`device`、`auto_consuming` | 効果なし |

両立しないオプションの組（`click` と `drag`、`repeating` と `release` など）は、Hyprland と同じくエラーにする。

### 照合

キーのタップのコールバックの中で、Lua も IPC も WindowServer も呼ばずに決める。キーを飲み込むかは、バインドを実行する前に、表とフラグだけで決める（[hyprland-lua-config.md §6.1](../research/hyprland-lua-config.md#61-決めたこと)）。

- 押したキーに当たるバインド（今の submap か `submap_universal` で、キーと修飾キーが一致するもの）をすべて、登録順に実行する（Hyprland と同じく、同じキーの 2 つのバインドはどちらも動く）。当たるものがなく、既定でない submap にいれば、その submap の `catchall` が当たる。
- 当たったバインドのうち 1 つでも `non_consuming` でなければ、キーを飲み込む。Lua の関数のバインドも同じで、関数が何を返しても変わらない。Hyprland の `pass_event` と `auto_consuming`（実行の結果で渡すかを決める）には対応しない。
- 自動リピートと離したキーは、押したときの判定に従う。飲み込んだキーは、リピートも離したことも飲み込む。リピートで実行するのは `repeating` のバインドだけ、離したときに実行するのは `release` のバインドだけである。押している間にリロードしたら、その後のリピートと離したことは飲み込むが、何も実行しない。
- キーのバインドが働くのは、配置の対象のアプリが前面にあるときだけである（今までと同じ。[tiling.md](tiling.md#キーバインド)）。それ以外のときは、どのキーも飲み込まない。Hyprland と違い、`exec_cmd` などのバインドも、対象外のアプリが前面にあると動かない。押している間に前面が変わっても、押したキーは最後まで同じに扱う。
- コマンド（フォーカス、入れ替え、リサイズなど）は、タップからコアの受信箱へ直接渡す。Lua の関数、`exec_cmd`、`exit`、`reload_config` は、設定のスレッドへ渡して、そこで実行する。キーを押してからコマンドがコアに届くまでに、Lua は挟まらない。
- マウスは、今の submap で、そのボタンと修飾キーに `window.drag()` か `window.resize()` のバインドがあるときだけ、押下を飲み込む。前面のアプリによらない（今までと同じ）。

### submap

- `hl.define_submap(name, [reset,] function)` の中で登録したバインドは、その submap に入る。`reset` を付けると、その submap のバインドを実行した後に、その submap へ移る（Hyprland と同じ）。
- `hl.dsp.submap(name)` で入る。`"reset"` で既定の submap に戻る。バインドのない submap には入れない（エラーを記録する）。
- submap が変わると、`keybinds.submap` のイベントが発火する。リロードで、新しい設定にない submap にいたら、既定に戻る。

## 通知

`hl.notification.create(opts)` と `hl.notification.get()` は Hyprland 0.57.0 と同じである（[queries-layouts.md](../research/hyprland-lua-config/queries-layouts.md#通知)）。

- `text`（無ければエラーを出して空で作る）、`duration` / `timeout` / `time`（ms。この順で最初の数。無いか負ならエラーで `nil`。0 は 1 ms）、`icon`（0〜6 か名前。大文字小文字を区別しない）、`color`（`0xAARRGGBB` の数か色の文字列。0 はアイコンの色）、`font_size`（既定 13。0 以下はエラーで `nil`）。
- 返す `HL.Notification` は弱い参照で、`pause` / `resume` / `set_paused` / `is_paused`、`set_text` / `set_timeout` / `set_color` / `set_icon` / `set_font_size`、`dismiss`、`get_*`、`get_elapsed`、`get_elapsed_since_creation`、`is_alive` がある。消えた後は、読むものは `nil`（`is_alive` は false）、変えるものは何もしない。消えたものどうしは `==` で等しい。`pause` の保持は、そのハンドルが回収されると返る（リロードの後も）。
- 通知はリロードで消えない。時間が来るか `dismiss` で消える。`hl.notification.get()` は並んでいる順（古いもの、上から）に返す。Hyprland の `hyprctl notify` や、Lua の実行時エラーの通知は、MeguriWM にはない。
- 表示は、フォーカス中のディスプレイの右上（メニューバーの下）に、新しいものほど下へ並べる。暗い半透明の角丸の帯に、背景のぼかし、色の縦線、アイコンの記号（その色）、白い本文を描く。ディスプレイに入らない分は、上が消えるまで出さない。クリックは下のウィンドウへ通る。`meguriwm config check` は何も表示しない。

## 暗くする窓

`decoration.dim_special`、`dim_around`、通知は、`crates/meguriwm/src/decor/` が、メインスレッド（`NSApplication` を回すだけで空いている）で SkyLight の窓に Core Animation のレイヤーを載せて描く（`cgs` の `CgsWindow`、`WindowSurface`、`backdrop_blur`）。`NSWindow` ではないので、MeguriWM は `NSApplicationActivationPolicy::Prohibited` のままでよい。

- 窓はディスプレイごとに暗くする 2 枚（`dim_special` と `dim_around`）を、初めて要るときに作って残し、ディスプレイが変わったときに形だけを変える。消すときはフェードしてから順序の外へ出す。通知の窓は 1 枚で、並ぶ大きさに合わせて形を変える。Core Animation の窓は作るのが遅い（[calayer-overlays.md](../research/calayer-overlays.md)）。
- 重ね順: ウィンドウがレイヤーのサブレベル（タイル -20、浮動 0、スペシャルのタイル 2、スペシャルの浮動 3、ピン留め 4）を持つとき、`dim_special` の窓は、ほかのどのウィンドウも持たないサブレベル 1 に置く。スペシャルワークスペースの窓とそのボーダーより奥、番号のワークスペースの窓と範囲外のアプリの窓より前で、後から何が前に出ても変わらない。スペシャルのタイルと同じサブレベルの奥に置くと、前に出ない: macOS はフォーカスしたウィンドウを、それまで前面にあったウィンドウ（タイル、サブレベル -20）の上へ並べ、サブレベルの低いウィンドウを基準に並べたウィンドウは自分のサブレベルの奥へ行くので、スペシャルワークスペースのウィンドウが dim の後ろになった（2026-11-23、macOS 26。実機と自前の窓のプローブで確かめた）。サブレベルを持たないときは、サブレベル 0 で、スペシャルワークスペースのいちばん奥の窓のすぐ後ろに置く（空なら最前面）。`dim_around` の窓は、そのウィンドウのレベルとサブレベルで、すぐ後ろに置く。候補が 2 つ以上のときだけ、WindowServer の重ね順を読む。ウィンドウの順序が変わった（`restack`）ときと、フォーカスが移ったときに、置き直す。フォーカスしたウィンドウは、上のとおり自分のサブレベルの奥へ行くことがあり、その知らせは来ないためである。
- Space が変わると、窓をディスプレイが表示している Space へ移す。WindowServer が窓を作れないときは、一度だけ警告して、その表示をなくす。

## 問い合わせ

`hl.get_*` は Hyprland と同じ名前、引数、返り値で、MeguriWM の状態を読む（[queries-layouts.md](../research/hyprland-lua-config/queries-layouts.md)）。

```lua
hl.bind("SUPER + i", function()
    local w = hl.get_active_window()
    if w then print(w.class, w.title, w.workspace.id, w.at.x, w.size.x) end
    for _, m in ipairs(hl.get_monitors()) do
        print(m.id, m.name, m.active_workspace and m.active_workspace.id)
    end
end)
```

### 状態の読み方

- 状態はコアのスレッドにある。Lua の 1 回の呼び出し（バインド、タイマー、イベント、`hl.dispatch` の関数）の最初の問い合わせで、設定のスレッドがコアに `Snapshot` を頼み、答えを待つ。コアは、それより前に送られた入力（設定が送ったコマンドを含む）を処理したバッチの終わりに作って返す。頼まれなければ何も作らないので、問い合わせを使わない設定では、コアの仕事は増えない（フォーカスの履歴を 2 つの比較で更新するだけ）。
- 同じ呼び出しの中の問い合わせとオブジェクトのフィールドは、同じ `Snapshot` を読む。dispatcher（コマンド）を実行すると捨て、次の問い合わせでまた頼む。そのため、`hl.dispatch(hl.dsp.focus({ workspace = 2 }))` の後の `hl.get_active_workspace()` は 2 を返す。フォーカスなど、アプリが後から答えるものは、まだ変わっていないことがある。
- コアが動き始める前（起動時の設定の読み込み中）と `config check` では、何も見つからない（ウィンドウもモニタもない）。コアが 250ms 答えないときも同じで、警告を出す。コアを待った時間は、Lua の実行時間の制限（バインド 100ms、イベントとタイマー 50ms）に数えない。
- `hl.get_cursor_pos` と `hl.get_monitor_at_cursor` のポインタの位置は、設定のスレッドが CoreGraphics から読む。

### オブジェクト

- `HL.Window`、`HL.Workspace`、`HL.Monitor` は、それぞれウィンドウの番号、ワークスペース、ディスプレイの UUID を持つだけで、フィールドを読むたびにその時の `Snapshot` を引く（Hyprland の参照と同じ）。ウィンドウが閉じた、ワークスペースがなくなった、ディスプレイが外れたら、フィールドはすべて `nil`、`tostring` は `HL.Window(expired)` などになる。
- 書き込みはエラー（`attempt to modify read-only hl object`）として記録し、無視する。知らないキーは `nil`。`==` は同じものを指すかで比べる。Hyprland と違い、消えた別々のワークスペースどうしは等しくならず、種類の違うものと比べても Lua のエラーにしない。
- ワークスペースのオブジェクトは番号（か `special:<名前>`）で持つ。そのため、空になって消えたワークスペースにまたウィンドウが入ると、前に得たオブジェクトもまた読める（Hyprland の弱参照は消えたままになる）。
- `HL.Workspace` と `HL.Monitor` は、dispatcher のセレクタとして渡せる（`hl.dsp.focus({ monitor = m })` など）。ワークスペースはその番号か `special:<名前>`、ディスプレイはその UUID になる。`HL.Window` を渡すのは、ほかのウィンドウのセレクタと同じく、まだ外す。

### 何を返すか

| もの | MeguriWM での値 |
|---|---|
| ウィンドウ | 配置の対象のアプリの、ワークスペースのあるウィンドウ（タイル、浮動、ワークスペースから離れているもの）。順は開いた順（ウィンドウの番号の順）で、Hyprland の重ね順ではない |
| `mapped`、`visible`、`hidden` | 最小化した、アプリを隠した、別の Space にある、で離れているウィンドウは `mapped = false`、`hidden = true`。`hl.get_windows()` は既定で `mapped` のものだけを返し、`{ mapped = false }` で離れているものを返す。`get_window` などのセレクタも `mapped` のものだけを見る |
| `at`、`size` | タイルは配置の目標、隠れたワークスペースのウィンドウは戻ったときの位置、ほかは今の位置（整数に切り捨て）。表示中の Scrolling のタイルは、画面の外の列で隅に置いたものも、テープの上の位置（スクロールしたら見える所）。`mapped` と `visible` は、画面の外の列でも `true` のまま |
| `class`、`initial_class` | アプリのバンドル ID。なければアプリの名前（ウィンドウルールと同じ）。`initial_*` は今の値と同じ |
| `address`、`stable_id` | `0x` と 16 進のウィンドウ番号、`0x` のない 16 進。セレクタの `address:`、`stableid:` もこれで探す |
| `fullscreen` | macOS の全画面なら 2、ほかは 0 |
| `layout` | dwindle のタイルは `{ name = "dwindle" }`。Scrolling のタイルは Hyprland と同じく `{ name = "scrolling", column = { index, width, windows }, index_in_column }`。`index` と `index_in_column` は 0 から、`width` は `work` に対する列の幅の割合（1 つだけの列が `fullscreen_on_one_column` で広がっているときと `togglemax` の間は 1、アプリの最小の幅で広がっていれば実際の割合）、`windows` は列の `HL.Window` を上から順に。浮動と離れているものは `nil` |
| `hl.get_active_window`、`active` | フォーカスのあるウィンドウ。ウィンドウのないディスプレイへフォーカスを移した後（ポインタや `focus({ monitor })`）は、macOS のフォーカスが別のディスプレイのウィンドウに残っていても `nil`（Hyprland と、MeguriWM のコマンドの扱いと同じ）。セレクタの `active`、`floating`、`tiled` も同じ |
| `focus_history_id`、`hl.get_last_window` | コアがバッチごとに記録するフォーカスの順。一度もフォーカスしていないウィンドウは、開いた順でその後ろに続く（Hyprland の履歴と同じ） |
| `group`、`swallowing`、`tags`、`xdg_*`、`xwayland`、`inhibiting_idle`、`tearing_hint` など | ないもの。`nil`、空のテーブル、`false` |
| ワークスペース | Hyprland と同じく、表示中か、開いているか、ウィンドウがあるもの。番号の順、続いてスペシャルワークスペース。`name` と `addressable_name` は番号か `special:<名前>`、`tiled_layout` は、そのワークスペースのレイアウト（`"dwindle"` か `"scrolling"`。ウィンドウがなければ、最初のタイルが入ったときのもの） |
| `hl.get_last_workspace`、セレクタの `previous`・`prev`・`previous_per_monitor` | Hyprland と同じく、フォーカスのあるディスプレイに表示した番号のワークスペースの履歴（スペシャルワークスペースは入らない）で、今表示している番号より前のもの。モニタを渡すと（`previous_per_monitor` はフォーカスのあるディスプレイ）、そのディスプレイが表示している番号から数え、そのディスプレイで表示したものだけを見る |
| モニタ | 配置するディスプレイ。順はディスプレイの順（メインが先）で、`id` はその位置（セレクタの番号と同じ）。`name` と `description` は macOS の名前（`NSScreen.localizedName`）。セレクタは名前のほか UUID でも探す |
| `x`、`y`、`mode` | 左上の原点からのポイント。`mode` の幅と高さはポイント |
| `width`、`height`、`size`、`refresh_rate`、`physical_*`、`serial`、`transform` | CoreGraphics の今のモード（ピクセル）、パネルの寸法（mm）、回転。`available_modes` は今のモードだけ |
| `reserved` | メニューバーと Dock の分（`bounds` と `visibleFrame` の差） |
| `hl.get_urgent_window` | いつも `nil`（macOS のウィンドウに urgent の印はない） |
| `hl.get_layers`、`hl.get_devices`、`hl.get_loaded_plugins` | 空のテーブル。前の 2 つは効果なしと通知する |

- セレクタの文法は Hyprland と同じ（[binds.md](../research/hyprland-lua-config/binds.md#セレクタ)）。ウィンドウは `active`、`floating`、`tiled`、`class:`、`title:`、`initialclass:`、`initialtitle:`、`stableid:`、`address:`、`pid:`、接頭辞なし（class の正規表現）を読む。正規表現は全体に一致させる。`tag:` はどれにも当たらない。ワークスペースは、dispatcher と同じもの（1〜10、`+N`/`-N`、`r+N`/`r-N`/`r~N`、`special`、`special:<名前>`）と `previous` などで、フォーカスのあるディスプレイから数え、あるものだけを返す。モニタは dispatcher と同じ。
- 引数の誤りは Hyprland と同じく、エラーとして記録して `nil` を返す（`hl.get_window()` の引数なし、表でないフィルタなど）。`hl.get_monitor_at` に数でないものを渡したときだけ Lua のエラーになる。
- `HL.Monitor:set_workspace` と `set_special_workspace` は、効果なしと通知して何もしない。

## イベントとタイマー

- `hl.on(event, function)` は、Hyprland の 36 のイベントすべてを受け付ける。MeguriWM で発火するのは、次の 16 である。ほかのイベント（`window.title` など）を購読しても、効果なしの通知が出て、発火しない。
  - `hyprland.start`: コアが動き始め、最初にウィンドウを配置した後（最初の 1 回）。その中の問い合わせは、ウィンドウもモニタも読める
  - `hyprland.shutdown`: `exit()` で終えるとき
  - `config.reloaded`: 設定を読み込み終えたとき（起動時とリロードのたび）
  - `config.unload`: リロードか `exit()` で、今の設定を捨てる前
  - `keybinds.submap`: submap が変わったとき（引数は submap の名前。既定は `""`）
  - `monitor.focused`: コアのバッチ終了時に、前のバッチと異なるディスプレイにフォーカスがあるとき（引数は新しい `HL.Monitor`）。起動時に最初のディスプレイにフォーカスしたときも発火する
  - `monitor.added`: 配置するディスプレイが増えたとき（引数は `HL.Monitor`）
  - `monitor.removed`: 配置していたディスプレイが外れたとき（引数は `HL.Monitor`）。コールバックの中だけ、直前の `name` などを読める。外れたディスプレイからは CoreGraphics でハードウェアの情報を取れないので、`serial`、`refresh_rate`、`physical_*` などは空文字か `0` になる。終わると期限切れになる
  - `window.open`: ウィンドウを新たに管理し始めたとき（引数は `HL.Window`）。起動時に管理し始めたウィンドウでは発火しない。起動時に最小化・アプリの非表示・別の Space・ネイティブフルスクリーンで管理していなかったウィンドウは、後で初めて管理し始めたときに発火する
  - `window.close`: 管理していたウィンドウが閉じたか、管理から外れたとき（引数は `HL.Window`）。コールバックの中だけ、直前の `class` や `title` などを読める。終わると期限切れになる
  - `window.minimize`: ウィンドウが最小化されたか、アプリが隠れたか、別の Space へ離れたとき（`true`）と、戻ったとき（`false`）（引数は `HL.Window` と真偽値）。macOS のネイティブフルスクリーンになったウィンドウも管理から外れるので、`window.minimize(w, true)`（`mapped = false`）が出る。最小化や非表示と分けるなら、`w.fullscreen`（ネイティブフルスクリーンなら `2`）を見る
  - `window.move_to_workspace`: ウィンドウが別のワークスペースへ移ったとき（引数は `HL.Window` と `HL.Workspace`）
  - `window.pin`: ウィンドウのピン留めが変わったとき（引数は `HL.Window`）
  - `window.active`: フォーカスのある管理対象のウィンドウが変わったとき（引数は `HL.Window` か `nil` と、理由の整数。`1` はマウスに従うフォーカス、`0` はそれ以外）。理由はこの 2 つだけで、Hyprland のキーバインド（`2`）やクリック（`16`）などは分けない。ポップアップやシートがキーになると、`hl.get_active_window()` と同じく一時的に `nil` が出て、閉じると元のウィンドウで再び発火する
  - `workspace.active`: モニタが表示している番号のワークスペースが変わったとき（引数は `HL.Workspace`）。Hyprland と違い、フォーカスのあるモニタだけでなく、表示が変わったすべてのモニタについて出す（ディスプレイをつないだときや、ワークスペースを移した元のモニタも含む）
  - `workspace.special_active`: モニタのスペシャルワークスペースが開いたか閉じたとき（引数は `HL.Workspace` か `nil` と、`HL.Monitor`）。閉じたときは第 1 引数が `nil` になる。ディスプレイが外れて、開いていたスペシャルワークスペースが閉じたときも、`(nil, HL.Monitor)` が出る
- `window.*` のイベントの対象は、`hl.get_windows()` と同じく管理対象のウィンドウだけである。スコープの外（`--exclude`）、`ActivationPolicy::Regular` でないアプリ、子ウィンドウや通常のレベルでないウィンドウには出ない。
- `window.*` と `workspace.*` のイベントの名前と引数は、Hyprland 0.57.0 と同じである。`monitor.focused` と同じく、コアのバッチの終わりに、前のバッチの終わりと比べて出す。
- `hl.timer(function, { timeout = ms, type = "repeat" | "oneshot" })` は、設定のスレッドで時刻が来たら呼ぶ。返すハンドルの `set_enabled`、`is_enabled`、`set_timeout` が使える。
- イベントもタイマーも、設定のスレッドで動き、制限は 50ms である。

## リロード

- Hyprland と同じく、全部やり直す。新しい Lua のステートで設定を最初から実行し、値、曲線、バインド、タイマー、購読をすべて作り直す。差分は適用しない。
- 自動リロード: 主設定ファイルと、`require` で読み込んだファイルを kqueue で監視する（`EVFILT_VNODE`）。変更が 100ms 続けてなければ、1 回だけ読み直す。エディタの保存（書き込み、置き換え）でリロードが何度も走らないようにするためである。置き換えられたファイルは、読み直すときに開き直す。消えたファイルは、そのディレクトリを監視し、作り直されたら読み直す。`misc.disable_autoreload = true` なら監視しない。設定ファイルがなく、組み込みの設定で動いているときは監視しない。壊れた設定の代わりに組み込みの設定で動いているときは、壊れた設定のファイル（`require` したものを含む）を監視する。
- 手動: `hl.dsp.reload_config()` のバインドか、`hl.dispatch`。
- 新しい設定に構文エラーがあるか、読めないときは、前の設定をそのまま残す（Hyprland と同じ）。監視するファイルも、残した設定のまま（`misc.disable_autoreload` も残した設定に従う）。エラーがあってバインドが 1 つもないときは、組み込みの設定にする（[設定ファイル](#設定ファイル)）。
- リロードで当たり直すのは、隙間（タイルをすぐ配置し直す）、ボーダーの色とフェードの時間、ウィンドウの動きの時間と曲線と有無（`windowsMove`）、ワークスペースとスペシャルワークスペースの切り替えのアニメーション（時間、曲線、style、有無、`gaps_workspaces`、`workspace_wraparound`、ルールの `animation`）、不透明度のフェード（`fadeSwitch`）、`SUPER` の意味、バインドである。アニメーションを切る（`animations.enabled = false` や、使う葉をすべて無効にする）と、すぐにアニメーションなしと同じく置く（ドラッグ中は transform で見せる）。ボーダーの幅は、再起動まで変わらない（警告が出る）。設定でアニメーションを切って始めても、表示のフレームを受け取る仕組みは用意するので、リロードでアニメーションを入れれば動く。`--no-animations` で始めたときは、設定によらず、終わるまでアニメーションなしである。
- 新しい設定が入り終わるまで、コアは前の設定のまま動く（値が既定に戻った瞬間の配置は起きない）。起動の途中（Dock への注入を待つ間など）にリロードした設定は、コアが動き始めたときに当てる。
- 押しているキーの間にバインドが変わったとき: リロードなら、そのキーのリピートと離したことは飲み込むだけで、何も実行しない。設定の実行中の再登録（`hl.bind`、`remove`、`set_enabled`）なら、押したときに当たったバインドのうち、残っているものだけを実行する。

### 実行中の設定の変更

- 読み込んだ後（バインド、タイマー、イベントの中など）に `hl.config`、`hl.curve`、`hl.animation` を呼んで、MeguriWM が使う値が変わると、リロードを待たずにコアへ当てる。当たり直すものはリロードと同じである。ステートは作り直さず、バインド、タイマー、購読はそのまま残る。
- `meguriwm.super` が変われば、キーバインドも作り直す。`misc.disable_autoreload` が変われば、ファイルの監視を始めるか止める。
- ボーダーの幅と、アニメーションなしで始めたときにアニメーションを入れることは、リロードと同じく、再起動まで変わらない（警告が出る）。
- ワークスペースのモニタへの結び付け（ルールの `monitor`）が変わらないときは、ワークスペースを結び付けたディスプレイへ引き戻さない。手で別のディスプレイへ移したワークスペースは、隙間などを変えてもそのままである。リロードでも同じである。

## 使い方

```sh
cargo run --release -- run [--config <ファイル>] …   # 設定ファイルを指定して動かす
cargo run -- config check [--config <ファイル>]      # 設定を確かめる（何も実行しない）
```

- `config check` は、設定の Lua を実行して、設定値とバインドを集め、エラーと通知を出し、最後に `<ファイル>: <n> errors, <m> bindings` を出す。`hl.exec_cmd`、バインド、タイマー、イベントは実行しない。設定の Lua のコードそのもの（`os.execute`、`io` など）は実行する。エラーがあれば終了コード 1 で終わる。WindowServer にも Dock にも触らないので、権限なしで動く。
- `run --no-keys` でも設定は読む（隙間、ボーダー、アニメーション、タイマー、イベント）。キーとマウスのタップを作らないので、バインドも、マウスに従うフォーカスも働かない。
- `--commands-stdin` のコマンドは残す。文法は [tiling.md](tiling.md#使い方) にある。`resize` は `resize <x> <y> [wid]` で、向きは `window.resize({ x, y, relative = true })` と同じである。

Hyprland の `example/hyprland.lua`（`0767f6347`）を `config check` に通すと、16 個のエラーになった。どれも macOS の名前への書き直し（矢印、`mouse:272`/`mouse:273`、音量や明るさのキー）である。ウィンドウルールの `suppress_event`・`no_focus` と `xwayland`・`fullscreen` の照合、モニタ、ジェスチャー、`decoration` の値などは効果なし、`window.close`・`window.pseudo`・スクロールのバインドなどは外した、と通知される。残りの 28 個のバインド（`layout("togglesplit")`、`workspace.toggle_special("magic")` と `special:magic` へ移すものを含む）が動く。`dwindle.preserve_split = true` も効く。

## 実装で選んだこと

[hyprland-lua-config.md §6.2](../research/hyprland-lua-config.md#62-まだ決めていないこと) の項目は、実装で次のようにした。

| 項目 | 選んだこと |
|---|---|
| グローバルの名前と場所 | `hl`。場所は MeguriWM のもの（[設定ファイル](#設定ファイル)）。Hyprland の場所は読まない。ファイルがなければ組み込みの設定（今までのキー操作）を使い、書き出さない |
| Lua の版 | 5.5（mlua 0.12.2、`lua55`、`vendored`） |
| MeguriWM にない設定 | 408 キーすべてを型と範囲付きで登録して検証する。誤りはエラー、使わないキーは既定と違う値のときだけ効果なしの通知。関数も同じく、何もしないハンドルか `nil` を返す |
| 修飾キー | `SUPER` を Command にする設定は `meguriwm.super`。`ALT`/`MOD1` は Option。`CMD`/`COMMAND`、`OPT`/`OPTION` も受け付ける。`CAPS`/`MOD2`/`MOD3`/`MOD5` はエラー。左右付きの名前と、修飾キーそのもののトリガーは外す |
| ウィンドウルールの `class` | アプリのバンドル ID。バンドル ID のないアプリは、アプリの名前 |
| モニタの名前 | まだない（モニタの設定がないため、決めていない） |
| Lua のスレッド | 専用のスレッド。`hl.get_*` は、Lua の呼び出しごとに 1 回、コアに状態を頼む（[状態の読み方](#状態の読み方)）。カスタムレイアウトは、まだない |
| リロード | ステートを作り直す。kqueue で監視し、100ms まとめる |
| ワークスペース | 1〜10 の番号、`"+N"`/`"-N"`、`"special"`/`"special:<名前>"`。ほかの書き方（`e+1`、`name:`、`previous` など）は外す |
| 外からの操作 | `--commands-stdin` を残す。`hyprctl dispatch`/`eval` に当たるものは、まだない |
| Hyprland の不具合 | 再現しない。設定が頼る意味（後の `hl.config` が勝つ、部分適用、エラーの後も続ける）は合わせた |

## 確かめ方

- 単体テスト（`cargo test -p meguriwm config`）: 値の解析（色、整数、真偽値、隙間、グラデーション）、全 408 キーの表、組み込みの設定にエラーも通知もないこと、入れ子とドットのキー、エラーの位置（`ファイル:行`）、実行時のエラーの前に登録したものが残ること、構文エラーで何も登録しないこと、実行時間の制限、バインドの誤りと外すもの、submap、Lua の関数のバインドと `hl.dispatch`、実行中の再登録、ワークスペースルール（重ね方、エラー、読み込み後の切り替え）、ウィンドウルール（名前での重ね方、照合と効果の読み方、エラーと通知、読み込み後の切り替え）、タイマーとイベント、読み込んだ後の `hl.config`・`hl.curve`・`hl.animation` がコアに当たること、`require`、Lua 5.5 であること、キーの照合（修飾キー、リピート、離したとき、`non_consuming`、`catchall`、リロードを挟んだキー）、ファイルの監視によるリロード、壊れた設定で前の設定が残ること、問い合わせ（ウィンドウ、ワークスペース、モニタのセレクタとフィルタ、オブジェクトのフィールド、消えたオブジェクト、書き込みと引数の誤り、1 回の呼び出しで頼むのは dispatcher の前後で 1 回ずつであること、オブジェクトを dispatcher に渡すこと）。
- `Snapshot` の作り方（タイルは配置の目標、隠れたワークスペースのタイルは戻る位置、フォーカスとワークスペースの履歴）は `cargo test -p meguriwm query` で確かめた。コアとの実際のやり取り（`Input::Query`）は、2026-11-18 に実機（DELL S3422DWG の 1 台、ウィンドウ 5 枚、スペシャルワークスペースあり）で確かめた。組み込みの設定に、起動後のタイマーで問い合わせる設定を足して `run` し、モニタ（3440x1440、144Hz、メニューバーの 30pt の `reserved`）、ワークスペース、ウィンドウ（隠れたワークスペースのタイルが戻る位置を返すこと）、アドレスと PID のセレクタ、dispatcher の直後と次の呼び出しで切り替えが見えること、`get_last_workspace`、オブジェクトを dispatcher に渡して戻ることが、すべて期待どおりだった。警告は出ず、1 回の呼び出しで全ウィンドウを 200 回読んで CPU 2.1ms だった。
- 発火するイベント（起動時のウィンドウで `window.open` を出さないこと、閉じたウィンドウの直前の情報、最小化・ワークスペースの移動・ピン留め、マウスに従うフォーカスの理由、ワークスペースとスペシャルワークスペースの表示、`monitor.focused`、ディスプレイの抜き差しによる `monitor.added`・`monitor.removed`・`workspace.special_active`、`Attach` の前に届いたイベントを保留して後で配信すること）は `cargo test -p meguriwm tiler` で確かめた。結び付けの変わらない設定の変更で、移したワークスペースが戻らないことは `cargo test -p meguri-core monitor` で確かめた。実機ではまだ確かめていない。
- `config check` で、組み込みの設定（0 errors、36 bindings）と、Hyprland の `example/hyprland.lua`（上記）。
- E2E（`tools/fixture/tile_e2e.py`）は、組み込みの設定を `--config` で指して動かす（自分の設定ファイルで隙間やボーダーが変わらないように）。リサイズの手順は Hyprland の向きに書き直した。起動時に標準エラーへ出す `meguriwm: config: <パス>` の行は、警告として数えない。2026-11-15 に、アニメーションありで 2 回、`--no-animations` で 1 回実行し、全項目合格した（capabilities `0x7`、build `cbd6842bb058b8dd`）。ワークスペースルールは、E2E では確かめていない（組み込みの設定にはルールがない）。
- ワークスペースルールの条件の照合（`m[…]` のセレクタを含む）は `cargo test -p meguri-core rule::` で確かめた。`m[…]` については、`cargo test -p meguri-core monitor` で次を確かめた。ルールの隙間が変わること（ディスプレイを外してつなぎ直したとき、ワークスペースを別のディスプレイへ移したとき、`m[current]` と `m[+1]` でフォーカスが移ったとき）。スペシャルワークスペースに当たること。ウィンドウルールの `match.workspace` で、ウィンドウが入るワークスペースのディスプレイに当たること。設定から通知なしで読むことは `cargo test -p meguriwm rules_on_a_monitor` で確かめた。実機ではまだ確かめていない。
- ウィンドウルールの照合、式、重ね方は `cargo test -p meguri-core window_rule`、ウィンドウへの適用（浮かせる、タイルにする、ワークスペースへ送る・静かに送ってフォーカスを戻す（フォーカスが届く順序、後ろのアプリ、スペシャルワークスペースが開いているとき）、起動時のウィンドウ、セッションから引き継いだウィンドウ、大きさと位置、描く前の小さなウィンドウ、隠れたワークスペースから戻すときの位置、ピン留め）は `cargo test -p meguri-core tiling` の単体テストで確かめた。実機と E2E では、まだ確かめていない。
- 影は、`cargo test -p meguri-core shadow`（ルールの重ね方）、`cargo test -p meguriwm shadow`（設定の読み方、ウィンドウごとの決め方、変わったものだけを送ること、拒否されたウィンドウ、ブリッジのつなぎ直し）と、実機の `tools/fixture/shadow_e2e.py` で確かめた。E2E は、`decoration.shadow.enabled = false` で fixture のウィンドウすべての tags に bit 3 が立ち、フォーカス、ワークスペースの切り替えと戻り、リサイズの後も立ったままであること、フォーカスしたウィンドウのルールと 2 番のワークスペースのルールで、フォーカスしたウィンドウと 2 番のウィンドウだけに立ち、フォーカスが移ると入れ替わること、止めるとすべて下りることを確かめる。2026-11-18 に全項目合格した（capabilities `0x7f`）。影が見た目でも消えることは PoC 1 で確かめたもので、今回は目で見ていない。

## 既知の課題

- **起動時の設定の読み込み中は、問い合わせが何も見つけない。** コアがまだ動いていないためである。リロードの後と、バインド、タイマー、イベント（`hyprland.start` を含む）の中では読める。
- **問い合わせは、コアのバッチが終わるまで設定のスレッドを止める。** 普通は数ミリ秒だが、その間、設定のスレッドはほかのバインドの Lua の関数を実行しない。コアは設定のスレッドを待たないので、互いに待つことはない。

- **キーのバインドは、配置の対象のアプリが前面にあるときだけ働く。** `exec_cmd` のような、ウィンドウに関係ないバインドも同じである。Hyprland ではいつも働く。
- **ウィンドウルールは、ウィンドウを置く静的な効果だけが効く。** 不透明度、ボーダーの色や太さなどの動的な効果、`hl.exec_cmd` の第 2 引数のルール、`monitor`、`no_initial_focus` などは効果なしである。ルールを読むのは初めて管理するときだけなので、後から題が変わっても当て直さない（Hyprland の静的な効果と同じ）。
- **Hyprland の機能の多くがない。** ワークスペースルールの隙間と `animation` 以外のフィールド、モニタ、入力デバイス、ジェスチャー、カスタムレイアウト、グループ、全画面、閉じる操作など。バインドは外し、設定は効果なしと通知する。
- **ボーダーの幅は、リロードでも実行中の `hl.config` でも変わらない。アニメーションなしで始めたら、後からアニメーションを入れられない。**
- **設定ファイルを新しく作っても、読み込まない。** 組み込みの設定で動いている間は何も監視しないので、再起動が要る。
- **キーのタップは、設定のスレッドとロックを共有する。** タップのコールバックは、どのキーでも `Tap` の Mutex を取る。設定のスレッドがそれを持つのは、表を差し替えるとき、submap を変えるとき、`hl.get_current_submap()` で読むときだけで、短い。当たったキーでは、小さな `Vec` を確保する。
- **`code:N` は macOS の仮想キーコードで、Hyprland の番号（xkb のキーコード）とは違う。** Hyprland の設定の `code:10`〜`code:19`（数字の列）などは、エラーにならずに別のキー（`code:12` は Q）に当たる。名前でも、Hyprland の `Delete`（前方削除）は、macOS の `Delete`（後退）に当たる（前方削除は `ForwardDelete`）。
- **設定の読み込み中に `hl.dispatch(hl.dsp.submap(...))` で submap に入れない。** 読み込み中のバインドではなく、前の設定のバインドで submap の有無を確かめるためである（Hyprland は入れる）。バインドから入るのは問題ない。
- **`m[current]` や `m[+1]` のような、フォーカスから数えるワークスペースルールは、Hyprland より頻繁に当て直す。** 別のディスプレイのウィンドウへフォーカスが移ると、その場で配置し直すので、ディスプレイをまたいでクリックするたびに両方の隙間が変わりうる（Hyprland は、モニタのフォーカスが変わっただけでは配置を計算し直さない）。ウィンドウのないディスプレイへ `focus({ monitor })` したときだけは、次に配置するまで前のままである。`desc:` や名前、番号なら、フォーカスによらない。
- **実機での確認がまだ。** 実際のイベントタップでの submap、`release`、`non_consuming`、`SUPER` を Command にしたときの動作は、単体テストだけで確かめた。
