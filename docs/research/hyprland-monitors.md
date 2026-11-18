# Hyprland の複数モニタの扱い（調査）

- 調査日: 2026-11-18
- 対象: Hyprland [hyprwm/Hyprland](https://github.com/hyprwm/Hyprland) `4d9a4720d24da84b540fdf8a6aa917abe564d0a2`（コミット 2026-11-17）。ローカルのクローンは 1 コミット遅れていたので、`git pull --ff-only` で上げてから読んだ。
- wiki: [hyprwm/hyprland-wiki](https://github.com/hyprwm/hyprland-wiki) `323a4658d080f7b605cacb0cab0c97cceb4e1788`（2026-11-15。origin と同じ）。読んだのは `content/configuring/core/monitors/` の全頁、`rules/workspace-rules.md`、`dispatchers.md`、`config-options.md`、`content/configuring/selectors.md` である。
- 仕様は wiki から取り、実際の動きはソースで確かめた。パスは Hyprland のリポジトリからの相対で、行番号はこのコミットのものである。「コードから読んだ」と書いたものは、テストや wiki に書かれておらず、ソースから導いただけである。
- この文書は Hyprland の動きを書くだけで、MeguriWM の設計はしない。MeguriWM で問題になりそうな点は [§10](#10-meguriwm-で実現するときの論点) に問いの形で挙げる。scrolling レイアウトに固有の話は [scrolling の調査の §8](hyprland-scrolling.md#8-複数のモニタとワークスペース) にあり、ここでは繰り返さない。
- 解像度、スケール、回転、色、HDR、VRR、ミラーなどの出力の設定は、macOS では OS が受け持つので、[§1](#1-モニタの設定) で一覧するだけにした。

## 0. 要点

1. **モニタとワークスペースは 1 対多で、モニタは常に 1 つのワークスペースを表示する。** ワークスペースはどれか 1 つのモニタに属する（`m_monitor`）。スペシャルワークスペース（スクラッチパッド）は、その上にもう 1 枚重ねて出せる。
2. **ワークスペースの番号はモニタをまたいで共通である。** ワークスペース 3 は全体で 1 つしかない。別のモニタにあるワークスペース 3 に切り替えると、表示が持ってこられるのではなく、**フォーカスがそのモニタへ移る**。持ってきたいときは `on_current_monitor = true` を使う。
3. **新しいワークスペースは、ルールで結び付けたモニタか、なければフォーカス中のモニタに作られる。**
4. **フォーカス中のモニタは 1 つで、マウスが入ると移る**（`misc:mouse_move_focuses_monitor`、既定で有効）。新しいウィンドウは、ルールがなければフォーカス中のモニタの表示中のワークスペースに開く。
5. **方向のフォーカスや移動は、モニタの端を越えると隣のモニタへ進む**（`binds:window_direction_monitor_fallback`、既定で有効）。隣のモニタは、辺が接していて、接する長さが最も長いものである。
6. **モニタを抜くと、そのワークスペースは全部ほかのモニタへ退避し、挿し直すと元のモニタへ戻る。** 抜く前に表示していたワークスペースも、戻ったときにまた表示する。

## 1. モニタの設定

`hl.monitor({ output = ..., ... })` で 1 枚ずつ設定する（wiki `monitors/_index.md`）。

| キー | 意味 | 既定 |
|---|---|---|
| `output` | ポート名（`DP-1`）か、`desc:` で始まる説明の前方一致。空文字にすると、どのルールにも当たらないモニタの既定になる | 必須 |
| `disabled` | モニタを配置から外す。ウィンドウとワークスペースは残りのモニタへ移る | `false` |
| `mode`、`scale`、`transform` | 解像度とリフレッシュレート、スケール、回転 | `preferred`、`auto`、0 |
| `position` | 仮想の画面の上の位置。論理ピクセル（スケールと回転を当てた後）で書く。`auto`、`auto-right/left/up/down`、`auto-center-*` も書ける | `auto` |
| `mirror` | 別のモニタを写す | 空 |
| `reserved_area` | タイルのウィンドウを置かない帯。バーが予約した帯に足される | 0 |
| `bitdepth`、`cm`、`sdr_*`、`vrr`、`icc` など | 色と表示の設定 | — |

- モニタは重ねられない。重なると警告を出し、登録しない（wiki `positioning.md`）。
- `position = "auto"` は、既存のモニタの右に並べる。最初のモニタに方向付きの `auto-*` を書いても無視され、(0,0) に置く。
- モニタの選び方（セレクタ）は、モニタのオブジェクト、ID、ポート名、`desc:...`、方向（`l`/`r`/`u`/`d`）、`current`、相対の `+N`/`-N` である（wiki `selectors.md`）。ソースでは `src/state/MonitorQueryCore.cpp:190-262` の `fromConfigString`。
  - `+N`/`-N` は、モニタの一覧の並び（つないだ順）で数え、端で回り込む（`205-238`）。
  - 方向は [§5.1](#51-隣のモニタの決め方) の規則で引く。
  - 名前は完全一致で、`desc:` は説明の前方一致である（`src/output/Monitor.cpp:1151-1161`）。

## 2. モニタとワークスペースの結び付き

### 2.1 形

- ワークスペースは、どれか 1 つのモニタに属する（`CHLWorkspace::m_monitor`）。モニタは、表示中の通常のワークスペース 1 つ（`m_activeWorkspace`）と、表示中のスペシャルワークスペース 0 か 1 つ（`m_activeSpecialWorkspace`）を持つ。
- ウィンドウは、属するワークスペースと、そのワークスペースのモニタを持つ（`m_workspace`、`m_monitor`）。ワークスペースが別のモニタへ移ると、中のウィンドウの `m_monitor` も書き換わる（[§4.1](#41-ワークスペースを別のモニタへ移す)）。
- 番号のワークスペースは、全体で番号ごとに 1 つである。名前のワークスペース（`name:foo`）も、名前ごとに 1 つである。
- スペシャルワークスペースは名前ごとに 1 つで、どのモニタでも開ける。別のモニタで開くと、元のモニタからは閉じて、開いたモニタへ移る（`Monitor.cpp:1447-` の `setSpecialWorkspace`、`1506` の「close if open elsewhere」）。

### 2.2 ワークスペースのルール

`hl.workspace_rule({ workspace = ..., monitor = ..., default = ..., persistent = ... })`（wiki `workspace-rules.md`）。

| キー | 意味 |
|---|---|
| `monitor` | そのワークスペースをモニタに結び付ける |
| `default` | そのモニタをつないだとき最初に出すワークスペースにする |
| `persistent` | 空で表示していなくても消さない |

`monitor` は次の 3 か所で効く。

1. **作るとき。** 番号、名前、スペシャルのどのワークスペースも、作るときに結び付いたモニタがあれば、そこに作る。なければ渡されたモニタ（ふつうはフォーカス中のモニタ）に作る（`src/state/workspace/State.cpp:95-153`。`getBoundMonitorForWS(...).value_or(monitor)`）。
2. **モニタをつないだとき、設定を読み直したとき。** 結び付いたモニタにないワークスペースを、そこへ移す（`src/state/workspace/PlacementController.cpp:142-163` の `ensureWorkspacesOnAssignedMonitors`。`Monitor.cpp:124-129` で、つないだ後に呼ぶ）。persistent のワークスペースは、まだなければ作る（`PlacementController.cpp:37-140`）。結び付いたモニタがまだないものは、そのモニタが来るまで何もしない（`61-62`）。
3. **空き番号を探すとき。** 「次の空いた番号」を探す処理は、ほかのモニタに結び付いた番号を飛ばす（`PlacementController.cpp:307-311`、`src/state/workspace/Resolver.cpp:158-177` の `empty`、`203-234` の `r`）。

結び付きは「そこへ戻す」力であり、移すことを禁じはしない。結び付いたワークスペースを、dispatcher で別のモニタへ移すことはできる（`moveWorkspaceToMonitor` はルールを見ない。コードから読んだ）。次にモニタをつなぐか設定を読み直すと、元へ戻る。

### 2.3 ワークスペースの寿命

- persistent でないワークスペースは、ウィンドウがなく、どのモニタでも表示していないと消える。消すのは参照の数による（persistent のときだけ自分への強い参照を持つ。`src/workspace/RegularWorkspace.cpp:36-46`。コードから読んだ）。
- したがって、モニタ A でワークスペース 1 から 2 へ移ると、1 が空なら 1 は消える。モニタごとに「空のワークスペースが並んで残る」ことはない。

## 3. フォーカス中のモニタ

### 3.1 フォーカスが移るとき

フォーカス中のモニタは全体で 1 つ（`Desktop::focusState()->monitor()`）で、次のときに移る。

| きっかけ | 処理 |
|---|---|
| マウスが別のモニタに入る | `misc:mouse_move_focuses_monitor`（既定 `true`）が有効なら、そのモニタにする（`src/managers/input/InputManager.cpp:322`）。どのモニタかは、カーソルの点を含むモニタ。どれにも入らなければ、いちばん近いモニタ（`MonitorQueryCore.cpp:96-128` の `closestTo`） |
| クリック | 上の設定が無効でも、クリックによる再フォーカス（`refocus`）では移る（同じ行の `|| refocus`） |
| 別のモニタのウィンドウにフォーカスする | `switchToWindow` の最後で、そのウィンドウのモニタにする（`src/config/shared/actions/ConfigActions.cpp:97-100`） |
| 別のモニタのワークスペースに切り替える | [§4.2](#42-別のモニタにあるワークスペースへ切り替える) |
| `hl.dsp.focus({ monitor })` | [§3.2](#32-モニタへフォーカスする) |
| 方向のフォーカスで端を越える | [§5](#5-方向の操作とモニタの端) |
| フォーカス中のモニタを抜く | 残ったモニタのうち一覧の最初のもの（`Monitor.cpp:411-416`、`466-467`） |
| 起動して最初のモニタが来る | そのモニタ（`Monitor.cpp:353-354`）。`cursor:default_monitor` で、起動時のカーソルのモニタを選べる |

### 3.2 モニタへフォーカスする

`hl.dsp.focus({ monitor = sel })` は `tryMoveFocusToMonitor` を呼ぶ（`ConfigActions.cpp:105-139`）。

1. 行き先のモニタで、スペシャルワークスペースを開いていればそれ、なければ表示中のワークスペースから、フォーカスの候補（ふつうは最後にフォーカスしたウィンドウ）を選ぶ。
2. 候補があれば、そのウィンドウにフォーカスし、カーソルをそのウィンドウへ移す（`warpCursor`）。なければ、ウィンドウのフォーカスを外し、カーソルをモニタの中央へ移す。
3. フォーカス中のモニタを行き先にする。

ワークスペースは切り替えない。行き先が今のモニタなら何もしない。

### 3.3 カーソルを動かす設定

| キー | 既定 | 意味 |
|---|---|---|
| `cursor:warp_on_monitor_change` | `-1` | 別のモニタへフォーカスが移ったとき、最後にフォーカスしたウィンドウへカーソルを移す。`-1` は `warp_on_change_workspace` に従う |
| `cursor:warp_on_change_workspace` | `0` | ワークスペースを切り替えたとき、同じことをする |
| `binds:workspace_center_on` | `1` | 別のモニタのワークスペースへ切り替えたとき、カーソルを置く先。`0` はモニタの中央、`1` は最後のウィンドウの中央 |
| `cursor:no_warps` | `false` | カーソルを動かさない |

## 4. ワークスペースとモニタの操作

### 4.1 ワークスペースを別のモニタへ移す

`hl.dsp.workspace.move({ workspace?, monitor })`。`workspace` を省くと、フォーカス中のモニタの表示中のワークスペースを移す（`LuaBindingsDispatchers.cpp:1242-1250`）。中身は `moveWorkspaceToMonitor`（`PlacementController.cpp:261-390`）である。

1. 移すワークスペースが元のモニタで表示中なら、元のモニタに代わりを出す。代わりは、元のモニタにある別の通常のワークスペースのうち一覧の最初のもの。なければ、空いた最小の番号（ほかのモニタに結び付いた番号は飛ばす）で新しく作る（`281-314`）。**元のモニタが空になることはない。**
2. ワークスペースの `m_monitor` を書き換え、作業領域を計算し直す（`317-319`）。
3. 中のウィンドウの `m_monitor` を書き換える。浮動のウィンドウは、2 つのモニタの原点の差だけずらす（**モニタ内の相対位置を保つ**）。フルスクリーンのウィンドウは、新しいモニタ全体に合わせる（`321-346`）。ピン留めのウィンドウは移さず、元のモニタの代わりのワークスペースに残す（`323-326`）。
4. 移したワークスペースが表示中で、元のモニタにフォーカスがあったなら、行き先のモニタでそれを表示し、フォーカスもそちらへ移し、カーソルを行き先のモニタの中央へ移す（`348-378`）。行き先で表示していたワークスペースは隠れるだけで、移らない。
5. 両方のモニタでレイアウトを計算し直す（`381-390`）。
6. 表示中でないワークスペースを移したときは、行き先でも表示しない（裏に置くだけ）。
7. スペシャルワークスペースで、元のモニタで開いているものは、行き先のモニタで開き直すだけにする（`273-276`）。

### 4.2 別のモニタにあるワークスペースへ切り替える

`hl.dsp.focus({ workspace = sel })` は `changeWorkspace` を呼ぶ（`ConfigActions.cpp:1027-1098`）。

- 行き先のワークスペースが今のモニタ以外にあるなら、**フォーカスをそのモニタへ移し、そのモニタでそのワークスペースを表示する**（`1046-1056`）。今のモニタの表示は変わらない。カーソルは、そのモニタのフォーカス候補のウィンドウの中央か、モニタの中央へ移す（`1063-1074`、`workspace_center_on`）。
- 行き先のワークスペースがまだなければ、[§2.2](#22-ワークスペースのルール) の規則で作る。結び付いたモニタがなければ、フォーカス中のモニタに作る（`ConfigActions.cpp:151-163`）。
- 行き先がスペシャルワークスペースなら、フォーカス中のモニタで開く（`1040-1044`）。
- `binds:workspace_back_and_forth` で、今のワークスペースを指定したとき前のワークスペースへ戻る。`1` は全体の履歴、`2` はモニタごとの履歴で前を引く（`ConfigActions.cpp:170-198`）。

### 4.3 今のモニタへ持ってきて切り替える

`hl.dsp.focus({ workspace = sel, on_current_monitor = true })` は `changeWorkspaceOnCurrentMonitor`（`ConfigActions.cpp:1140-1162`）。xmonad の「greedy view」にあたる。

- 行き先が別のモニタで**表示中**なら、2 つのモニタの表示中のワークスペースを入れ替える（`swapActiveWorkspaces`。[§4.4](#44-2-つのモニタの表示を入れ替える)）。
- 別のモニタの**裏**にあるなら、今のモニタへ移してから（[§4.1](#41-ワークスペースを別のモニタへ移す)）、切り替える。
- 今のモニタにあるなら、ふつうの切り替えと同じである。

### 4.4 2 つのモニタの表示を入れ替える

`hl.dsp.workspace.swap_monitors({ monitor1, monitor2 })` は `swapActiveWorkspaces`（`PlacementController.cpp:165-259`）。表示中のワークスペースどうしを入れ替える。浮動とフルスクリーンのウィンドウは [§4.1](#41-ワークスペースを別のモニタへ移す) と同じに直し、ピン留めのウィンドウはモニタに残す。フォーカス中のモニタが片方なら、そのモニタに来たワークスペースの最後のウィンドウ（なければカーソルの下のウィンドウ）にフォーカスする。

### 4.5 ウィンドウを別のモニタへ移す

`hl.dsp.window.move({ window?, monitor, follow? })` は、**行き先のモニタの表示中のワークスペースへ移す**のと同じである（`LuaBindingsDispatchers.cpp:479-486`。`moveToWorkspace(mon->m_activeWorkspace, silent)`）。

- `follow` を省くか `true` なら、行き先のモニタへフォーカスし、ウィンドウにフォーカスし、カーソルをウィンドウへ移す（`ConfigActions.cpp:416-437`）。
- `follow = false` なら、ウィンドウだけを移す。元のモニタでは、ウィンドウがあった位置の下のウィンドウ、なければ元のワークスペースの最初のウィンドウにフォーカスする（`400-415`）。
- 行き先のモニタでスペシャルワークスペースを開いていても、行き先は通常のワークスペースである（`m_activeWorkspace` を渡す）。

### 4.6 ワークスペースのセレクタのうち、モニタに関わるもの

wiki `selectors.md` と `Resolver.cpp:150-300`。

| 書き方 | 意味 |
|---|---|
| `m+1`、`m-1`、`m~3` | 今のモニタにあるワークスペースの中で、次、前、3 番目。端で回り込む |
| `e+1`、`e-1` | 全モニタのワークスペースの中で、次、前 |
| `r+1`、`r-1`、`r~3` | 今のモニタで、まだないものも含めて数える。ほかのモニタにある番号と、ほかのモニタに結び付いた番号は飛ばす |
| `empty`、`emptym`、`emptyn`、`emptynm` | 空のワークスペース。`m` を付けると今のモニタで使える番号だけ、`n` を付けると今の番号より後 |
| `previous`、`previous_per_monitor` | 前のワークスペース。全体の履歴か、モニタごとの履歴か |

ワークスペースのフィルタ（ルールで使う）には `m[monitor]` もある。

## 5. 方向の操作とモニタの端

### 5.1 隣のモニタの決め方

`MonitorQueryCore.cpp:130-188` の `directionLookup`。

- 左なら、自分の左辺と相手の右辺が 2px 未満で接しているモニタだけを候補にする（`STICKS`）。ほかの向きも同じ。
- 候補のうち、接する辺の長さ（縦か横の重なり）が最も長いものを選ぶ。重なりが 0 でも、辺が接していれば候補になる。
- **離れているモニタや、斜めにしか接していないモニタは選ばない。回り込みもしない。**

### 5.2 方向のフォーカス

`hl.dsp.focus({ direction })` は `moveFocus`（`ConfigActions.cpp:449-536`）。

1. 方向にあるウィンドウを探す（`src/desktop/state/WindowQuery.cpp:23-`）。探す範囲は、**表示中のワークスペースにある、全モニタのウィンドウ**である。同じモニタの別のワークスペース（裏のもの）は除く（`106-107`）。辺が接しているか、短い辺の半分まで重なっているものを候補にする（`64-90`）。同じワークスペースのウィンドウを先に選ぶ（`133-138`。scrolling のためだとコメントにある）。
   - `binds:window_direction_monitor_fallback = false` なら、別のモニタのウィンドウを候補にしない（`124-125`）。
2. 見つかれば、そのウィンドウにフォーカスし、モニタが違えばフォーカス中のモニタも移す。
3. 見つからず、`window_direction_monitor_fallback`（既定 `true`）なら、その方向の隣のモニタへフォーカスする（[§3.2](#32-モニタへフォーカスする) と同じ処理。`493-494`）。
4. それもなく、`general:no_focus_fallback`（既定 `false`）が無効なら、**同じモニタの反対側の端から**、その方向に探し直す。つまり端で回り込む（`499-533`）。ウィンドウがモニタいっぱいなら何もしない（`505-510`）。
5. フォーカス中のウィンドウがないときは、隣のモニタへフォーカスするだけである（`457-461`）。

### 5.3 方向の移動

`hl.dsp.window.move({ direction })` は、レイアウトの `moveTargetInDirection` に任せる（`ConfigActions.cpp:560-574`、`src/layout/LayoutManager.cpp:136-147`）。フルスクリーンのウィンドウは動かせない。

- dwindle: 動かす向きの先の点（focal point）を求め、その点を含むモニタが別なら、そのモニタの表示中のワークスペースへ、その点を目安に入れる（`src/layout/algorithm/tiled/dwindle/DwindleAlgorithm.cpp:558-599`）。`window_direction_monitor_fallback` が無効なら、モニタをまたぐ移動は何もしない（`571-572`）。
- scrolling: 端を越えると、その方向のモニタの表示中のワークスペースへ移す（[scrolling の調査の §8](hyprland-scrolling.md#8-複数のモニタとワークスペース)）。
- 浮動: 作業領域の端へ寄せるだけで、モニタはまたがない（`src/layout/algorithm/floating/default/DefaultFloatingAlgorithm.cpp:243-258`）。

`hl.dsp.window.swap({ direction })` も、方向のウィンドウを [§5.2](#52-方向のフォーカス) の規則で探すので、別のモニタのウィンドウと入れ替わることがある（`ConfigActions.cpp:576-594`）。

## 6. 新しいウィンドウの置き場所

`CWindow::mapWindow`（`src/desktop/view/window/Window.cpp:1150-1420`）。

1. 既定は、**フォーカス中のモニタ**の、スペシャルワークスペースを開いていればそれ、なければ表示中のワークスペースである（`1161-1172`）。
2. `misc:initial_workspace_tracking`（既定 `1`）が有効なら、起動したときのワークスペースへ戻す（環境変数 `HL_INITIAL_WORKSPACE_TOKEN`。`1186-1213`）。起動の後でモニタを移っても、起動したワークスペースに開く。`1` は 1 回だけ、`2` はその後に開く子のウィンドウにも効く。
3. ウィンドウのルールの `monitor` があれば、そのモニタの表示中のワークスペースに置く。`silent` を付けなければ、そのモニタへフォーカスを移す（`1243-1270`）。
4. ウィンドウのルールの `workspace` があれば、そのワークスペースに置く。なければ作る。ワークスペースのモニタがウィンドウのモニタになる。`silent` でなければ、そのワークスペースに切り替える（`1356-1395`）。行き先のモニタでスペシャルワークスペースを開いていれば、`silent` と同じに扱う（`1380-1381`）。
5. クライアントが特定のモニタでのフルスクリーンを求めたときは、そのモニタの表示中のワークスペースに置き、フォーカスを移す（`1400-1415`）。ルールの `monitor` か `workspace`、または `suppress_event = fullscreenoutput` があると、この要求は無視する。

## 7. マウスでモニタをまたぐ

- 浮動のウィンドウをドラッグすると、**ウィンドウの中心を含むモニタ**の表示中のワークスペース（スペシャルを開いていればそれ）へ、その場で移す（`src/layout/supplementary/DragController.cpp:500-509`）。タイルのウィンドウのリサイズでは移さない。
- タイルのウィンドウのドラッグは、離した位置のモニタのワークスペースに入る（ドラッグの扱いはレイアウトによる。[scrolling の調査の §9.1](hyprland-scrolling.md#91-マウスでの移動)）。
- 描くのはワークスペースのモニタの上だけで、ウィンドウが隣のモニタにはみ出しても、そこには描かない（`src/render/Renderer.cpp` の `shouldRenderWindow`。scrolling の調査で確かめた）。

## 8. モニタを抜く、挿す

### 8.1 抜いたとき

`CMonitor::onDisconnect`（`Monitor.cpp:385-485`）と、ワークスペースの方針 `CMonitorLifecyclePolicy::monitorDisconnected`（`src/state/workspace/LifecyclePolicy.cpp:95-119`）。

1. 抜くモニタで表示していたワークスペースを、モニタの名前に結び付けて覚える（`m_rememberedActiveWorkspaces`）。
2. 抜くモニタにあったワークスペースを全部、残ったモニタのうち一覧の最初のもの（BACKUP）へ移す。表示中のものも裏のものも移す。それぞれ「戻る先」として抜いたモニタの名前を覚える（`m_returnMonitors`）。移すときは表示を入れ替えない（`replace = false`）ので、BACKUP の表示は変わらない。
3. カーソルを BACKUP の中央へ移す。フォーカス中のモニタだったなら、BACKUP をフォーカス中にする。
4. ほかのモニタがなければ、フォーカスを全部外す。ワークスペースはどのモニタにも属さないまま残る。

### 8.2 挿したとき

`CMonitor::onConnect`（`Monitor.cpp:117-383`）と `CMonitorLifecyclePolicy::monitorConnected`（`LifecyclePolicy.cpp:39-93`）。

1. モニタのルールを当て、モニタの配置を決め直す（`State::monitorLayoutController()->arrange()`）。配置を決めてからワークスペースを戻す。浮動のウィンドウを原点の差でずらすので、位置が決まる前に戻すと画面の外に出るためである（`Monitor.cpp:339-343` のコメント。テスト `hyprtester/src/tests/main/monitor_reconnect.cpp` で確かめている）。
2. 「戻る先」がこのモニタのワークスペースを、ここへ戻す。どのモニタにも属さないワークスペースも、実モニタがこれ 1 つなら、ここへ集める。
3. このモニタで前に表示していたワークスペースがまだあれば、ここへ移して表示する。
4. それもなく、何も表示していなければ、既定のワークスペースを出す。既定は、ルールの `default = true` のもの。なければ、空いた最小の番号（ほかのモニタに結び付いた番号は飛ばす）で作る（`LifecyclePolicy.cpp:17-37`、`LifecyclePolicyAdapter.cpp:90-127`）。
5. あとで、persistent のワークスペースを作り、ルールで結び付いたワークスペースをここへ移す（`Monitor.cpp:124-129`）。
6. 抜いたモニタと挿したモニタは、名前（`m_name`、ポート名）で突き合わせる。説明（`desc:`）では突き合わせない（`monitorSnapshot` の `address = m_name`。コードから読んだ）。

### 8.3 IPC のイベント

`monitoradded`、`monitoraddedv2`（`id,name,description`）、`monitorremoved`、`monitorremovedv2`、`focusedmon`、`moveworkspace`、`moveworkspacev2` などを socket2 に出す（`Monitor.cpp:380-381`、`390-391`、`focusedmon` は `src/desktop/state/FocusState.cpp`、`PlacementController.cpp:251-254`、`385-386`）。

## 9. 設定キーの一覧

| キー | 既定 | 節 |
|---|---|---|
| `misc:mouse_move_focuses_monitor` | `true` | [§3.1](#31-フォーカスが移るとき) |
| `binds:window_direction_monitor_fallback` | `true` | [§5](#5-方向の操作とモニタの端) |
| `general:no_focus_fallback` | `false` | [§5.2](#52-方向のフォーカス) |
| `binds:workspace_back_and_forth` | `0`（`2` でモニタごと） | [§4.2](#42-別のモニタにあるワークスペースへ切り替える) |
| `binds:workspace_center_on` | `1` | [§3.3](#33-カーソルを動かす設定) |
| `binds:hide_special_on_workspace_change` | `false` | ワークスペースを切り替えたとき、そのモニタのスペシャルを閉じる |
| `cursor:warp_on_monitor_change` | `-1` | [§3.3](#33-カーソルを動かす設定) |
| `cursor:warp_on_change_workspace` | `0` | [§3.3](#33-カーソルを動かす設定) |
| `cursor:default_monitor` | 空 | [§3.1](#31-フォーカスが移るとき) |
| `misc:initial_workspace_tracking` | `1` | [§6](#6-新しいウィンドウの置き場所) |

既定値は `src/config/values/ConfigValues.cpp:181`、`585`、`595`、`630-641`、`708-714` で確かめた。

## 10. MeguriWM で実現するときの論点

macOS の前提として、「ディスプレイごとに個別の操作スペース」が有効なら、Space はディスプレイごとにある。MeguriWM のワークスペースは Space ごとにある（[workspace.md](../development/workspace.md)）。

2026-11-18 に、1 は「全体で共通にする」、5 は「元へ戻す。ディスプレイは UUID で見分ける」と決めた。2 と 5 の macOS 側の動きは、[実機の検証](multi-display-probe.md)で確かめた。

1. **ワークスペースの番号を全体で共通にするか。** Hyprland では番号は全体で 1 つで、別のモニタの番号を選ぶとフォーカスがそちらへ飛ぶ。MeguriWM でも同じにするか、ディスプレイごとに 1〜N を持つか。
2. **ワークスペースを別のディスプレイへ移す操作（[§4.1](#41-ワークスペースを別のモニタへ移す)、[§4.3](#43-今のモニタへ持ってきて切り替える)、[§4.4](#44-2-つのモニタの表示を入れ替える)）を作れるか。** MeguriWM のワークスペースが Space に乗っているなら、中のウィンドウを全部、別のディスプレイの Space へ移すことになる。SkyLight でウィンドウを別のディスプレイの Space へ移す方法と、その速さを確かめる必要がある。
3. **フォーカス中のディスプレイを、マウスで移すか。** macOS にも「アクティブなディスプレイ」はあるが、メニューバーの位置などは OS が決める。MeguriWM が持つ「フォーカス中のモニタ」と OS の考えがずれたときにどうするか。
4. **方向のフォーカスでディスプレイをまたぐか、隣をどう決めるか。** Hyprland は辺が 2px 未満で接するものだけを隣とする。macOS の配置は「ディスプレイ」設定で自由に置けるので、少し離れて置かれることはないか。
5. **ディスプレイを抜き差ししたときに、ワークスペースを元へ戻すか。** macOS は抜いたディスプレイのウィンドウを自分で残りのディスプレイへ移す。MeguriWM が覚えておいて戻すなら、突き合わせに何を使うか（Hyprland はポート名。macOS では `CGDirectDisplayID` か UUID）。
6. **新しいウィンドウを、フォーカス中のディスプレイに開くか。** macOS のアプリは、開く位置を自分で決めることが多い。Hyprland のように、置き場所を必ず MeguriWM が決めるか。`initial_workspace_tracking` にあたる「起動したワークスペースに開く」を作るか。
7. **ディスプレイごとにリフレッシュレートが違うとき、ループをどう回すか。** 要件はディスプレイのリフレッシュレート以上のループである。Hyprland はモニタごとにフレームを回す（`CMonitorFrameScheduler`）。
