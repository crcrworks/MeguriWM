# Hyprland の scrolling レイアウト（調査）

- 調査日: 2026-11-17
- 対象: Hyprland [hyprwm/Hyprland](https://github.com/hyprwm/Hyprland) `f3e076844484255b77629acc5c75379817c405a8`（作成 2026-11-12、コミット 2026-11-16、「input: don't focus windows outside a popup grab」。v0.57.0 から 131 コミット後）。ローカルのクローン（`~/ghq/github.com/hyprwm/Hyprland`）に変更がないことを確かめ、`git pull --ff-only` で更新してから読んだ。
- wiki: [hyprwm/hyprland-wiki](https://github.com/hyprwm/hyprland-wiki) `323a4658d080f7b605cacb0cab0c97cceb4e1788`（2026-11-15）。`ghq get` で取ってきて、読むだけにした。主に読んだのは `content/configuring/layouts/scrolling-layout.md` である。ほかに `content/configuring/core/` の下の `dispatchers.md`、`rules/workspace-rules.md`、`rules/window-rules.md`、`binds/gestures.md`、`config-options.md` を見た。以下、wiki の頁はファイル名だけで書く。
- 仕様は wiki から、実際の動きはソースから取った。2 つが食い違うところはソースを正とし、[§13](#13-wiki-とソースの食い違い) にまとめた。作者の意図を確かめるために、Hyprland のテスト `hyprtester/src/tests/main/scroll.cpp`（以下 `scroll.cpp`）も読んだ。テストの設定は、1920×1080 のモニタ、`gaps_in` 5、`gaps_out` 20、ボーダー 2 である（`hyprtester/test.lua:21-45`）。
  - `test.lua` は、scrolling のキーを `129-140` で書いている。既定と違うのは、`follow_min_visible = 1`（既定 0.4）と `explicit_column_widths = "0.25, 0.333, 0.5, 0.667, 0.75, 1.0"` の 2 つである。`fullscreen_on_one_column = true`、`column_width = 0.5`、`focus_fit_method = 1`、`follow_focus = 1`、`wrap_focus = true`、`wrap_swapcol = true` も書いてあるが、既定と同じ値である。
  - ほかに、`misc.transaction_timeout = 0`（既定 50。`146`）と `general.border_size = 2`（既定 1。`45`）が既定と違う。`input.follow_mouse = 1`（`157`）も書いてあるが、既定と同じである。
  - 各テストは、この上で `follow_focus` などをさらに変えることがある（たとえば `follow_focus = false`）。
  - テストが確かめるのは、この設定での動きである。既定の設定では違う動きになることがある。とくに `follow_min_visible = 1` では、soft なフォーカスでテープが動くことは、ほぼない（[§4.3](#43-いつ動くか)）。この文書でテストを根拠にした主張は、この違いで変わらないかを見直し、変わるものはそう書いた。
- パスは Hyprland のリポジトリからの相対で、行番号はこのコミットのものである。`src/layout/algorithm/tiled/scrolling/` の下のファイル（`ScrollingAlgorithm.cpp`、`ScrollTapeController.cpp`、`ScrollingFullscreenHandler.cpp` と、その `.hpp`）は、ファイル名だけで書く。ほかのファイルは、節の中で初めて出るときにフルパスで書き、その後はファイル名だけにする。行番号だけのものは、直前に書いたファイルを指す。
- 「コードから読んだ」と書いた動きは、ソースを読んで導いただけで、テストにも wiki にも書かれていない。
- 目的: [niri の調査](niri-layout.md)の続き。PdM（MeguriWM の方針と要件を決める担当）は、スクロールするタイルを、niri ではなく Hyprland の scrolling レイアウトに合わせると決めた。この文書は Hyprland の動きを書くだけで、MeguriWM の設計はしない。MeguriWM で問題になりそうな点は、[§15](#15-meguriwm-で実現するときの論点) に問いの形で挙げる。niri と同じことは繰り返さず、niri の文書へリンクする。

## 0. 言葉

Hyprland は、Linux の画面表示の仕組みである Wayland の上で動くコンポジタ（ウィンドウを並べて、自分で画面に描くプログラム）である。この文書では、[niri の文書の言葉](niri-layout.md#0-言葉)に加えて、次の言葉を使う。

| 言葉 | 意味 |
|---|---|
| モニタ | ディスプレイ 1 枚（`CMonitor`）。niri の文書の「出力」にあたる |
| テープ（tape） | 列を一方向に並べた帯。Hyprland の言葉で、niri の「列の帯」にあたる。ずれと列の大きさは `CScrollTapeController` が持つ |
| 列 | テープに並ぶ単位。1 つ以上のウィンドウを積む。並びは `SColumnData`、大きさは `SStripData` が持つ（コードでは strip とも呼ぶ） |
| 主軸、副軸 | テープが伸びる向きが主軸、列の中でウィンドウを積む向きが副軸である。`direction` が `right` か `left` なら、主軸は横になる（[§2](#2-全体の形)） |
| 作業領域 | モニタから、バーなどが予約した帯を除き、さらに `gaps_out` を除いた矩形（`src/layout/space/Space.cpp:77-107` の `recheckWorkArea`）。コードでは `workArea`、`usableArea`（`ScrollingAlgorithm.cpp:1982-2000`） |
| ずれ（offset） | テープの始まりから、ビューの始まりまでの、主軸の長さ（px）。`m_offset`。niri の view offset とは基準が違う（[§4.1](#41-しくみ)） |
| ビュー | 作業領域の主軸の範囲に見えている、テープの一部 |
| target | Hyprland の配置の単位（`ITarget`）。ふつうはウィンドウ 1 枚で、グループならグループ 1 つである。この文書ではウィンドウと書く |
| グループ | Hyprland の、複数のウィンドウを 1 つの枠に重ね、タブで切り替える仕組み。どのレイアウトでも使える |
| dispatcher | Hyprland の操作。Lua では `hl.dsp.*` で、キーに付ける |
| layoutmsg | レイアウトに渡す文字列の命令。Lua では `hl.dsp.layout("…")`。フォーカスのあるモニタの、表示中のワークスペース（スペシャルワークスペースが開いていればそちら）のレイアウトに届く（`src/layout/LayoutManager.cpp:91-104`） |
| フォーカスの理由 | Hyprland がフォーカスを移すときに付ける理由（`src/desktop/state/FocusState.hpp:10-29` の `eFocusReason`）。キー、クリック、マウスに従うフォーカスなどがある。テープが動くかを決める（[§4.3](#43-いつ動くか)） |
| 再計算の理由 | 配置を計算し直すときに付ける理由（`eRecalculateReason`）。これもテープが動くかに関わる（[§4.3](#43-いつ動くか)） |
| hard、soft | フォーカスの理由と再計算の理由の分け方。hard な理由ではテープを必ず合わせ直し、soft な理由では条件つきで合わせる |

## 1. 経緯と選び方

- scrolling が入ったのは `723870337`（2026-02-21、「layout: rethonk layouts from the ground up (#12890)」）である。レイアウトの仕組みを作り直したコミットで、scrolling はこのとき加わった。コミットの説明に、前身の記述はない。最初に含んだ版は v0.54.0（`0002f148c`、2026-02-27）である。
- experimental（試験的な機能）の扱いではない。`experimental:` のキーには入っていない（`src/config/values/ConfigValues.cpp:839` は `experimental:wp_cm_1_2` だけ）。wiki でも、dwindle、master、monocle と同じ `content/configuring/layouts/` の頁である。
- 設定は Lua で書く（[hyprland-lua-config.md](hyprland-lua-config.md)）。キーは `hl.config({ scrolling = { column_width = 0.5 } })` のように書く。

その後の主な変更:

| コミット | 日付 | 内容 |
|---|---|---|
| `26e838b`、`0eca2d1`（wiki） | 2026-02-22 | layoutmsg の `movewindowto` と `movecoltoworkspace`（今の列を丸ごと別のワークスペースへ移す）を、wiki から外した。ソースにもない（[§6.1](#61-layoutmsg)） |
| `4c8c45d75` | 2026-05-07 | タッチパッドのジェスチャー `scroll_move`（[§9.3](#93-タッチパッドのジェスチャー)） |
| `50e7fdd1c` | 2026-07-11 | レイアウトに任せるフルスクリーン（`ScrollingFullscreenHandler.cpp`。[§7](#7-浮動フルスクリーン最大化)） |
| `7a44ee833` | 2026-11-10 | 配置のトランザクション（`misc:transaction_timeout`。レイアウトに共通。[§4.5](#45-アニメーション)） |
| `c819808a4` | 2026-11-15 | ずれを 0 以上に限った（`ScrollTapeController.cpp:41-47`）。列が作業領域より短いとき、中央ではなく始まりの端に寄るようになった（[§4.1](#41-しくみ)） |
| `12a0e833d` | 2026-11-15 | キーでのリサイズにアニメーションが付いた。それまでは、いつもすぐに置いていた |

MeguriWM の設定が合わせている `0767f6347`（2026-11-13、v0.57.0 から 87 コミット後。[hyprland-lua-config.md](hyprland-lua-config.md)）には、`c819808a4` と `12a0e833d` はまだない。`0767f6347` から今のコミットまでに scrolling に関わる変更は、ほかに `233333aa9` と `8dd811aa2`（フルスクリーンの後片付けの修正）、`be8e5c09f`（浮動の戻り先の大きさの修正）がある（Q26）。

### 選び方

- `general.layout = "scrolling"` で選ぶ（`ConfigValues.cpp:180`）。値は `dwindle`、`master`、`scrolling`、`monocle`、`lua:<名前>` で、既定は `dwindle` である（`src/layout/supplementary/WorkspaceAlgoMatcher.cpp:22`、`30-35`）。
- ワークスペースルールの `layout` が `general.layout` より先に効く（`tiledAlgoForWorkspace`、`WorkspaceAlgoMatcher.cpp:104-109`。wiki `workspace-rules.md:34`）。
- ワークスペースルールの `layout_opts = { direction = "…" }` で、ワークスペースごとに向きを変えられる（`getDynamicDirection`、`ScrollingAlgorithm.cpp:1958-1980`。wiki `scrolling-layout.md:28-38`、`workspace-rules.md:35`）。scrolling が `layout_opts` から読むのは `direction` だけである（master は `orientation` を読む。`src/layout/algorithm/tiled/master/MasterAlgorithm.cpp:942-943`）。
- レイアウトの名前が変わったワークスペースだけ、アルゴリズムを作り直し、ウィンドウを入れ直す（`updateWorkspaceLayouts`、`WorkspaceAlgoMatcher.cpp:115-145`。`src/layout/algorithm/Algorithm.cpp:196-221` の `updateTiledAlgo`）。そのため、別のレイアウトにして戻すと、列の幅、高さ、ずれは消える（コードから読んだ）。

```lua
hl.config({ general = { layout = "scrolling" } })
hl.workspace_rule({ workspace = "2", layout = "dwindle" })
hl.workspace_rule({ workspace = "3", layout_opts = { direction = "down" } })
```

## 2. 全体の形

```
CMonitor（モニタ）
└─ CWorkspace（ワークスペース。モニタに 1 つ表示し、スペシャルワークスペースを重ねられる）
   └─ CSpace（ワークスペースの配置の場。作業領域を持つ）
      └─ CAlgorithm
         ├─ タイルの側: CScrollingAlgorithm
         │  └─ SScrollingData
         │     ├─ CScrollTapeController（ずれと、列の大きさ SStripData）
         │     └─ SColumnData（列。主軸の向きに並ぶ）
         │        └─ SScrollingTargetData（ウィンドウ。副軸の向きに積む）
         └─ 浮動の側（レイアウトによらず共通）
```

出典: `src/layout/space/Space.cpp`、`src/layout/algorithm/Algorithm.cpp`、`ScrollingAlgorithm.hpp`、`ScrollTapeController.hpp`。

- テープはワークスペースごとに 1 本ある。ワークスペースごとに `CSpace` とアルゴリズムを持つためである。列もずれもワークスペースごとで、ほかのワークスペースへ切り替えても残る。切り替えた後のフォーカスは soft なので、`follow_focus` が 0 なら、ビューは動かない（`scroll.cpp:3034` の `testScrollingViewBehaviourWorkspaceChange`）。1 と 2 では、soft の条件で動くことがある（[§4.3](#43-いつ動くか)）。
- ワークスペースは Hyprland のふつうのものである（番号、名前、スペシャル）。scrolling はワークスペースの形を変えない。niri の「いつも空のワークスペースを 1 つ置く」規則（[niri §1](niri-layout.md#1-全体の形)）はない。
- テープには始まりがある。ずれは 0 より小さくならない（`setOffset`、`ScrollTapeController.cpp:41-47`）。終わりには決まった止まりがなく、`move +col` で最後の列の先まで進められる（[§6.1](#61-layoutmsg)）。
- 向きは `scrolling:direction`（既定 `right`）で決める。列の箱は `calculateStripBox`（`ScrollTapeController.cpp:158-192`）、列の中の箱は `calculateTargetBox`（`194-221`）が作る。

| 値 | 列の並び | 列の中のウィンドウ |
|---|---|---|
| `right` | 左から右へ | 上から下へ |
| `left` | 右から左へ（主軸を反転する） | 上から下へ |
| `down` | 上から下へ（列は横に長い行になる） | 左から右へ |
| `up` | 下から上へ | 左から右へ |

- 縦の向きでは、操作の方向も入れ替える。layoutmsg の `focus` は、`u`/`d` で列を移り、`l`/`r` で列の中を移る（`ScrollingAlgorithm.cpp:1474-1486`）。`movewindow` も、向きに合わせて方向を回す（`moveTargetTo` の `rotateDir`、`1049-1085`）。
- ただし、layoutmsg の `focus` と `swapcol` は、テープの上の前と後ろで動く。`movewindow` は、画面の上の向きで動く。そのため、`left` と `up` では、`focus l` や `focus u` が画面の反対の向きへ動く。縦と反転の向きには、ほかにも軸や向きを取り違えている所がある（[§12.1](#121-縦と反転の向き)）。

## 3. 列の幅と高さ

### 3.1 列の幅

- 幅は割合だけで持つ（`SStripData::size`）。作業領域の主軸の長さに対する割合で、固定の px の幅はない（`calculateStripSize`、`ScrollTapeController.cpp:146-156`）。列の箱は「作業領域 × 割合」で、ウィンドウはそこから左右の `gaps_in` を引いた大きさになる（[§10](#10-見た目の規則)）。たとえば 0.5 の列 2 つは、作業領域にちょうど収まる。
- 割合は、ふつう 0.05〜1 に収める（`MIN_COLUMN_WIDTH`、`MAX_COLUMN_WIDTH`、`ScrollingAlgorithm.cpp:38-41`）。キーとマウスでのリサイズ、`colresize` の多くの書き方、既定の幅、決まった幅の一覧が、この範囲を使う。ただし、範囲に収めない道がある。
  - `colresize all` と、ウィンドウルールの `scrolling_width` は、範囲に収めない（[§6.1](#61-layoutmsg)、下の段落）。1 より広くなりうる。
  - `fit expand` は、幅を 0〜1 に収めるだけである（`1358`）。幅が 0 になりうる。
  - `fit all`、`fit toend`、`fit tobeg`、`fit visible` は、幅を 1/n にする。列が 20 本を超えると、0.05 を下回る。
  - フルスクリーンの列は、1 より広い（[§7.3](#73-scrolling-のフルスクリーン)）。
- 既定の幅は `scrolling:column_width`（既定 0.5。設定の範囲は 0.1〜1.0）である。使うときに 0.05〜1 に収める（`defaultColumnWidth`、`2016-2019`）。
- ウィンドウルールの `scrolling_width` が先に効く（`newTarget`、`743`。`src/desktop/rule/windowRule/WindowRuleApplicator.cpp:529-531`）。この値は範囲に収めない（`src/desktop/rule/windowRule/WindowRule.cpp:321-326`）。効くのは、ウィンドウがテープに入るときである（開いたとき、浮動からタイルに戻したとき、別のワークスペースから移したとき）。マウスで落としたときは、ルールではなく既定の幅になる（[§9.1](#91-マウスでの移動)）。
- 決まった幅の一覧は `scrolling:explicit_column_widths`（既定 `"0.333, 0.5, 0.667, 1.0"`）である。カンマで区切って読み、各値を 0.05〜1 に収める。読めた値が 1 つもなければ、既定の一覧にする。設定を読み直すたびに読み直す（`610-622`、`636-644`）。
  - `colresize +conf`: 今の幅より大きい、最初の値にする。なければ、最初の値にする（`1268-1282`）。
  - `colresize -conf`: 今の幅より小さい、最後の値にする。なければ、最後の値にする（`1283-1300`）。
  - 一覧の何番目かは覚えない。今の幅と値を比べるだけである。
- `colresize` のほかの書き方と `fit` は [§6.1](#61-layoutmsg) にある。
- 幅を変えた列は、その幅を持ち続ける。浮動にしてから戻すと、既定の幅に戻る（[§7.1](#71-浮動)）。

### 3.2 列が 1 つのとき

- `scrolling:fullscreen_on_one_column`（既定 true）なら、ワークスペースの列が 1 つだけのとき、その列を作業領域の主軸いっぱいに広げる（`ScrollTapeController.cpp:118-119`、`139`、`152-153`）。名前に fullscreen とあるが、フルスクリーンの状態にはしない。隙間もバーも残る。
- このとき、列の割合は書き換えない。2 つ目の列ができると、1 つ目の列は自分の割合（既定なら 0.5）に戻る（コードから読んだ）。
- false なら、列は自分の幅で、テープの始まりの端（`right` なら左端）に置く。テープが作業領域より短いときの規則による（[§4.1](#41-しくみ)）。

### 3.3 列の中の高さ

- 高さも割合だけで持つ（`SStripData::targetSizes`）。作業領域の副軸の長さに対する割合で、列の中で和が 1 になる（`calculateTargetBox`、`ScrollTapeController.cpp:194-221`）。
- ウィンドウを列に足すと、新しいウィンドウを 1/(n+1) にし、前からのウィンドウを n/(n+1) 倍にする（`SColumnData::add`、`ScrollingAlgorithm.cpp:129-195`）。前の高さの比は保つ。
- ウィンドウを列から外すと、残りを和が 1 になるように割り直す。列が空になれば、列ごと消す（`remove`、`216-261`）。
- 高さを変えるのは、リサイズ（キーとマウス）だけである。ウィンドウと隣のウィンドウの境目を動かす。下の境目がふつうで、キーでのリサイズでは、いちばん上でないウィンドウは上の境目を動かす（`resizeTarget`、`924-958`）。割合は 0.1〜1 に収める（`MIN_ROW_HEIGHT`、`MAX_ROW_HEIGHT`、`38-41`）。
- niri の、自動（重み）、固定、プリセットの 3 種類の高さ（[niri §3](niri-layout.md#3-列の中のウィンドウの高さ)）はない。高さの決まった一覧も、高さを戻す操作もない。
- 列の中の並びは、`up`/`down`（`263-288`）で入れ替える。ほかの列から入るときの位置は、[§6.2](#62-ふつうの-dispatcher) の `movewindow` と [§9.1](#91-マウスでの移動) にある。

## 4. ビューとずれ

### 4.1 しくみ

- ずれは、テープの始まりから測った px である（`m_offset`）。列の主軸の位置は「テープの上の位置 − ずれ」になる（`calculateStripBox`、`ScrollTapeController.cpp:158-192`。`left` と `up` では反転してから足す）。
- niri のずれは、アクティブな列からの相対である（[niri §4.1](niri-layout.md#41-しくみ)）。Hyprland のずれは、テープの始まりからの絶対の位置である。そのため、ビューより始まりの側で列が増える、消える、幅が変わると、そのぶんアクティブな列も画面の上で動く。niri の「フォーカスのあるウィンドウは勝手に動かない」原則は成り立たない（コードから読んだ。その後でフォーカスの列が全部は見えなくなれば、hard な再計算のときに見せ直す。[§4.3](#43-いつ動くか)）。
- ずれは 0 以上である（`setOffset`、`41-47`）。上限はない。
- 全部の列の長さの和（`calculateMaxExtent`、`114-129`）が作業領域より短いとき、`calculateCameraOffset`（`223-241`）は中央に置くずれを求めるが、`setOffset` が 0 に切り上げる。結果として、列が 1 つでも 2 つ以上でも、テープは始まりの端（`right` なら左端）に寄る。`c819808a4` より前は中央に置いていた。テストの説明も、1 つの列の位置がこの計算で動くと書く（`scroll.cpp:3945` の `scrollMoveWindowToOtherMonitorRetilesSource`）。
  - この計算は、配置のたびに走る（`calculateStripBox` から呼ぶ、`164`）。そのため、短いテープでは、ずれを動かす操作（`move +col`、`move ±N`、ジェスチャー、`hl.set_scrolling_offset`）が効かない。ずれは、すぐ 0 に戻る（コードから読んだ）。
  - `fullscreen_on_one_column` で列が 1 つだけのときは、テープの長さが作業領域とちょうど等しい。「短い」にはあたらないので、ずれは 0 に戻らない（[§3.2](#32-列が-1-つのとき)）。
- リサイズのドラッグの間は、ずれを計算し直さない（`isBeingDragged`、`341-353`。`calculateCameraOffset` の `228-229`）。
- `inhibit_scroll` でずれを止めている間は、`setOffset` が止めたときの値を保つ（`41-47`、`2002-2014`）。

### 4.2 見せ方の 3 つの方法

列を見せる方法は `scrolling:focus_fit_method`（既定 1）で選ぶ（`centerOrFitCol`、`ScrollingAlgorithm.cpp:425-437`）。

| 値 | 名前 | 動き | 関数 |
|---|---|---|---|
| 0 | `center` | 列を作業領域の中央に置く。ずれは 0 未満にならないので、テープの始まりに近い列は中央に来ない。最後の列は中央に置くので、その先に空きが見える | `centerStrip`、`ScrollTapeController.cpp:252-261` |
| 1 | `fit` | 列が全部見えるように、いちばん小さく動かす。全部見えていれば動かない。列がビューより広いときは中央に置く | `fitStrip`、`263-282` |
| 2 | `clamped_center` | 中央に置くが、テープの両端より外は見せない（ずれを 0 と「全体の長さ − ビュー」の間に収める） | `clampedCenterStrip`、`284-298` |

- `fit` で揃える端には、余白を付けない。列の箱の端を作業領域の端に合わせる。見た目の余白は、作業領域の外の `gaps_out` と、列の中の `gaps_in` の和になる（[§10](#10-見た目の規則)）。niri の規則 2 のような余白（[niri §4.2](niri-layout.md#42-新しいずれの決め方)）はない。
- `clamped_center` は、ずれを `setOffset` を通さずに書く（`297`）。そのため、`inhibit_scroll` で止めていても動く（コードから読んだ）。
- layoutmsg の `center` は、設定によらず `centerStrip` を使う（`1668-1678`）。
- 新しい列を入れるときは、設定によらず `fitCol` を使う（`newTarget`、`748`、`786`、`791`）。その後で新しいウィンドウにフォーカスが移ると、hard な理由なので、設定の方法でもう一度見せる（[§4.3](#43-いつ動くか)）。
- 「全部見えている」は、列の箱の始まりと終わりがビューの中にあることである（`isStripVisible`、`ScrollTapeController.cpp:300-313`）。一部だけ見えているかの判定も同じ関数で行う。
- ビューの中央にある列は `getStripAtCenter`（`315-332`）が選ぶ。2px の余裕を持たせる。

### 4.3 いつ動くか

テープが動くきっかけは、次の 4 つである。

1. layoutmsg の命令の中で、列を見せ直す（[§6.1](#61-layoutmsg)）。
2. フォーカスが移ったときのコールバック（`window.active`、`ScrollingAlgorithm.cpp:654-684`）。
3. マウスのボタンを離したときのコールバック（`646-652`）。
4. 理由つきの再計算（`recalculate(reason)`、`963-985`）。

フォーカスのコールバックは、次の順で決める。

- ほかのワークスペースのウィンドウ、浮動のウィンドウなら、何もしない（`663-668`）。
- `scrolling:follow_focus` が 0 で、理由が hard でなければ、何もしない（`660-661`）。
- 理由が `CLICK_DOWN` なら、何もしない（`670-672`）。
- `follow_focus` が 0 でなく、理由が `DISPATCH_FOCUSWINDOW`、`GROUP_CURRENT_WINDOW_CHANGE`、`DISPATCH_MOVEWINDOWINTOGROUP`、`SWITCH_TO_WINDOW_SOFT` のどれかなら、hard として扱う（`674-681`）。
- それ以外は、理由が `CLICK_UP` ならクリック、hard な理由なら hard、ほかは soft として扱う（`683`）。

hard な理由は `NEW_WINDOW`、`KEYBIND`、`GHOSTS`、`DESKTOP_STATE_CHANGE`、`UNMAP_WINDOW_TILING`、`SWITCH_TO_WINDOW_HARD` と、`follow_focus` が 1 のときの `CLICK_UP` である（`isHardInputFocusReason`、`src/desktop/state/FocusState.cpp:325-331`）。ほかは soft である。マウスに従うフォーカス（`FFM`）、クリック（`CLICK`）、ワークスペースの切り替え（`WORKSPACE_CHANGE`）、浮動のウィンドウを閉じた後（`UNMAP_WINDOW_FLOATING`）、グループの中の次へ移るとき（`UNMAP_GROUPED_WINDOW`）などがある。

クリックの理由は 3 つあるが、出す所は限られる。

- ふつうのウィンドウをボタンで押すと、`refocus()` が呼ばれ（`src/managers/input/InputManager.cpp:893-905`）、理由は `CLICK` になる（`289`）。`CLICK_DOWN` でも `CLICK_UP` でもないので、`683` で soft として扱う。そのため、`follow_focus` が 1 か 2 で、`follow_min_visible` が既定の 0.4 なら、押しただけでテープが動くことがある（コードから読んだ）。
- `CLICK_DOWN` を出すのは、グループのタブバーだけである（`src/render/decorations/CHyprGroupBarDecoration.cpp:488`、`501`）。どちらも、押したときにだけ通る（`480` で、離したときは先に戻る）。
- `CLICK_UP` は、どこからも出ない。`683` と `FocusState.cpp:329` の `CLICK_UP` の扱いは、使われていないコードである。

ボタンを離したときは、`follow_focus` が 0 でなければ、フォーカスのあるウィンドウを、`follow_focus` が 1 ならクリック、それ以外なら soft として扱う（`646-652`）。どのボタンでも同じである。`follow_focus` は整数で読む。0 と 1 以外の値は、負の値も含めて、すべて 2 と同じに動く（`651`、`660`、`FocusState.cpp:329`）。

扱いが決まったら、`focusOnInput`（`696-733`）で動かすかを決める。

| 扱い | 動かさない条件 | 動かすとき |
|---|---|---|
| hard | なし | いつも、設定の見せ方（[§4.2](#42-見せ方の-3-つの方法)）を当てる。`center` なら、全部見えていても中央に置き直す |
| クリック | ウィンドウがポインタの下にない（`723-725`）か、列が全部見えている（`727-729`） | 見せ方を当てる |
| soft | 見えている長さが「モニタの主軸の長さ × `scrolling:follow_min_visible`」より短い（`706-721`）か、列が全部見えている | 見せ方を当てる |

- `follow_min_visible`（既定 0.4）の比べる相手は、ウィンドウの長さではなく、モニタの長さである（`719`）。1920px のモニタで既定の 0.4 なら、768px 以上見えていなければ動かない。
  - 見えている長さは、`target->position()` で測る。これは logicalBox を返す（`src/layout/target/Target.cpp:81-83`）。つまり、隙間を引く前の、列の箱の長さである。
  - たとえば、作業領域が 1880px なら、幅 1/3 の列の箱は 626px である。全部見えても 768px に届かないので、soft なフォーカスではいつまでも動かない（コードから読んだ）。
  - テストの設定（`follow_min_visible = 1`）では、1920px 以上見えていなければならない。ふつうの列では、soft なフォーカスで動くことはない。
  - 0 にすると、この判定を飛ばす。
- 見えている長さは、ウィンドウとモニタの重なりを `std::abs` で測る（`713-716`）。ウィンドウがモニタから完全に外れていると、重なりの代わりに離れている距離を測る。遠くのウィンドウほど判定を通る（コードから読んだ。不具合らしい）。

まとめると、次のようになる。「動く」は、上の表の条件で動くことである。

| きっかけ | 理由 | `follow_focus = 0` | `1`（既定） | `2` |
|---|---|---|---|---|
| layoutmsg（`focus`、`move ±col`、`colresize`、`swapcol`、`consume` など） | 命令の中で見せる | 動く | 動く | 動く |
| 新しいウィンドウにフォーカス | `NEW_WINDOW`（hard） | 動く | 動く | 動く |
| タイルを閉じた後のフォーカス | `UNMAP_WINDOW_TILING`（hard） | 動く | 動く | 動く |
| キーの操作の後のフォーカス（ワークスペースへ移す、`swapnext` など） | `KEYBIND`（hard） | 動く | 動く | 動く |
| `focus({ direction })`（旧名 `movefocus`） | `SWITCH_TO_WINDOW_SOFT` | 動かない | 動く（hard として） | 動く（hard として） |
| `focus({ window })`（旧名 `focuswindow`） | `DISPATCH_FOCUSWINDOW` | 動かない | 動く（hard として） | 動く（hard として） |
| ポインタの下へのフォーカス | `FFM`（soft） | 動かない | soft の条件で動く | soft の条件で動く |
| ボタンを離した | コールバック | 動かない | クリックの条件で動く | soft の条件で動く |
| 押した（ふつうのウィンドウ） | `CLICK`（soft） | 動かない | soft の条件で動く | soft の条件で動く |
| 押した（グループのタブバー） | `CLICK_DOWN` | 動かない | 動かない | 動かない |
| ワークスペースの切り替え | `WORKSPACE_CHANGE`（soft）。再計算も hard でない | 動かない | soft の条件で動く | soft の条件で動く |
| 浮動のウィンドウを閉じた後のフォーカス | `UNMAP_WINDOW_FLOATING`（soft） | 動かない | soft の条件で動く | soft の条件で動く |

- `CLICK_DOWN` を出すのはタブバーだけで、`CLICK_UP` はどこからも出ない（上の段落）。
- ワークスペースの切り替えでは、フォーカスを `src/output/Monitor.cpp:1394` で移す。浮動を閉じた後は、`src/desktop/view/window/Window.cpp:1740` で移す。
- `follow_focus = 0` で `focuswindow` と `movefocus` が動かないこと、1 で動くことは、テストで確かめられている（`scroll.cpp:2884-3457` の `testScrollingViewBehaviour…`）。
- ワークスペースの切り替えのテスト（`3034`）と、浮動を閉じるテスト（`2942`）は、`follow_focus = false` で動かしている。コメントは「regardless of follow_focus」と書くが、コードはそうなっていない。1 と 2 では、soft の条件を満たせば動く（コードから読んだ）。テストの設定の `follow_min_visible = 1` では、条件をほぼ満たさないので、テストは通る。
- クリックのテスト（`3615` の `scrollTapeWithMouseClick`、`3753` の `scrollTapeWithMouseClickUpDown`）は、離したときに動き、押したときには動かないことを確かめる。押したときに動かないのは、テストの設定が `follow_min_visible = 1` だからである。既定の 0.4 なら、押したときにも動くことがある。
- `movefocus` の理由は、前のウィンドウがフルスクリーン（レイアウトに任せないもの）なら `SWITCH_TO_WINDOW_HARD` になる（`src/config/shared/actions/ConfigActions.cpp:71-101` の `switchToWindow`）。

理由つきの再計算（`963-985`）では、フォーカスのあるウィンドウの列が全部は見えておらず、理由が hard なら、hard として見せ直す。hard でない再計算の理由は、`WORKSPACE_CHANGE`、`SPECIAL_WORKSPACE_TOGGLE`、フルスクリーンの切り替え（`TOGGLE_*_FULLSCREEN`）、`INVALIDATE_MONITOR_GEOMETRIES`、`RENDER_MONITOR` で、ほかはすべて hard である（`isHardRecalculateReason`、`src/layout/space/Space.cpp:196-200`。理由の分からない `UNKNOWN` も hard）。

### 4.4 列を足すとき、消すとき

| きっかけ | ずれの動き | 出典 |
|---|---|---|
| 新しい列を入れた | 新しい列を `fit` で見せる。その後、フォーカスが移れば、設定の見せ方で見せる | `newTarget`、`ScrollingAlgorithm.cpp:735-796` |
| 最後の列の、最後の 1 枚を外した | 外す前に、ずれをその列の幅だけ減らす。始まりの側の列が、終わりの側へ寄って見える | `removeTarget`、`812-818` |
| 列が消えた | ずれを 0 と「全体の長さ − ビュー」（1 より小さければ 1）の間に収める。テープの終わりの先に空きを残さない | `822-829` |
| ビューより始まりの側で、列が増えた、消えた、幅が変わった | ずれは変わらない。アクティブな列も画面の上で動く（[§4.1](#41-しくみ)） | コードから読んだ |
| タイルを閉じた後に、ほかのウィンドウへフォーカスが移った | hard なので、その列を見せる（[§12](#12-端の場合)） | `src/desktop/view/window/Window.cpp:1690-1790` |

niri の「すぐ右に開いた列を閉じたら、元の列とずれに戻す」（[niri §4.3](niri-layout.md#43-いつ動くか)）はない。閉じた後のフォーカスは、位置で選ぶ（[§12](#12-端の場合)）。

### 4.5 アニメーション

- ビューを動かす専用のアニメーションはない。ずれが変わると、各ウィンドウの目標の位置が変わり、それぞれが `windowsMove` の設定で動く（`src/desktop/view/window/WindowPresentation.cpp:570`。木は `src/config/shared/animation/AnimationTree.cpp:19-37`）。既定は `windows` を経て `global` を受け継ぐ。MeguriWM の [animation.md](../development/animation.md#曲線と長さ) と同じで、800ms の bezier である。
- そのため、スクロールは、テープの上のすべてのウィンドウが、それぞれの位置のアニメーションで動くことである。ビューの外のウィンドウも動く。
- 再計算のとき、`forceInstant` ならアニメーションせずにすぐに置く（`warpPositionSize`、`ScrollingAlgorithm.cpp:575-576`）。マウスでのリサイズは、`misc:animate_manual_resizes`（既定 false）でなければすぐに置く。キーでのリサイズはアニメーションする（`FORCEINSTANT`、`855`。`12a0e833d` から）。
- ジェスチャーの間も、テープの動きはアニメーションを通す（[§9.3](#93-タッチパッドのジェスチャー)）。
- 配置のトランザクション（`misc:transaction_timeout`、既定 50ms。`src/output/MonitorWindowTransaction.cpp`）は、レイアウトに共通の仕組みである。ウィンドウが新しい大きさで描くのを、最長 50ms 待ってから、新しい配置を見せる。niri のトランザクション（最長 300ms。[niri §13](niri-layout.md#13-端の場合)）にあたる。

## 5. 新しいウィンドウの置き方

ウィンドウがテープに入るとき（`newTarget`、`ScrollingAlgorithm.cpp:735-796`）:

1. 基準のウィンドウ（`droppingOn`）を、フォーカスのあるウィンドウにする。それが入るウィンドウ自身なら、ポインタの下のウィンドウにする（`736-739`）。
2. 基準のウィンドウがこのテープの列にいなければ（浮動、ほかのワークスペース、フォーカスなし）、テープの終わりに新しい列を作る（`745-748`）。
3. マウスでタイルを落としたときは、[§9.1](#91-マウスでの移動) の規則で入る（`750-786`）。
4. それ以外は、基準のウィンドウの列のすぐ後ろに、新しい列を作る（`787-792`）。
5. 新しい列の幅は、ルールの `scrolling_width`、なければ既定の幅である（`743`）。
6. 新しい列を `fit` で見せ、配置し直す（`748`、`791`、`795`）。

- 新しいウィンドウは、いつも新しい列になる。既存の列には入らない（マウスで落としたときを除く）。ここは niri と同じである（[niri §5.1](niri-layout.md#51-どこに入るか)）。
- 浮動から戻したとき（[§7.1](#71-浮動)）、別のワークスペースから移したとき（[§8](#8-複数のモニタとワークスペース)）も、同じ規則で入る（`movedTarget` も `newTarget` を呼ぶ。`798-800`）。
- どのワークスペースに入るか、浮動で開くかは、Hyprland のふつうのウィンドウルール（`workspace`、`float`、`tile` など）で決まる。scrolling だけの規則は `scrolling_width` だけである（wiki `window-rules.md:81`、`scrolling-layout.md:73-79`）。
- 開いたウィンドウには、ふつうフォーカスが移る（理由 `NEW_WINDOW`、hard）。そのため、新しい列がビューに入る（[§4.3](#43-いつ動くか)）。
- フルスクリーンのウィンドウがあるときに新しいタイルがフォーカスを求めると、`misc:on_focus_under_fullscreen`（既定 2）に従う。2 は、今のフルスクリーンを解く（`Window.cpp:1490-1560`）。これはレイアウトに共通の規則である。

## 6. 操作の一覧

### 6.1 layoutmsg

`hl.dsp.layout("<命令> <引数>")` で送る（`layoutMsg`、`ScrollingAlgorithm.cpp:1168-1715`）。引数は空白で区切る。フォーカスのあるウィンドウが要る命令で、ウィンドウがなければエラーを返すか、何もしない。

| 命令 | 引数 | 動き | 出典 |
|---|---|---|---|
| `move +col`、`move col` | なし | 次の列の最初のウィンドウにフォーカスし、見せ方で見せる。ポインタをそのウィンドウの中央へ移す。次の列がなければ、ずれを全体の長さにしてビューを空にし、フォーカスを外す。ただし、テープが作業領域より短いと、ずれは 0 に戻り、フォーカスが外れるだけになる（下の注） | `1176-1198` |
| `move -col` | なし | 前の列の最後のウィンドウにフォーカスし、見せ方で見せる。ポインタは、その列の最初のウィンドウの中央へ移す。前の列がなければ何もしない。フォーカスがない（`move +col` で空にした後など）ときは、最後の列を中央に置き、その最後のウィンドウにフォーカスする | `1199-1225` |
| `move ±N` | 数（px） | ずれを N だけ減らす（`right` では、`+200` で列が右へ 200px 動く）。その後、ビューの中央の列の最初のウィンドウにフォーカスする。そのフォーカスで、テープがもう一度動くことがある（下の注） | `1227-1237` |
| `colresize N` | 0.05〜1 | 今の列の幅を N にし、見せ方で見せる | `1310-1319`、`1258-1265` |
| `colresize ±d` | 割合 | 今の列の幅に d を足す。0.05〜1 に収め、見せ方で見せる | `1302-1309` |
| `colresize +conf`、`-conf` | なし | 決まった幅の一覧で、次（前）の幅にする（[§3.1](#31-列の幅)） | `1268-1300` |
| `colresize all N` | 割合 | すべての列の幅を N にする。範囲に収めず、ビューも合わせない | `1244-1256` |
| `fit active` | なし | 今の列の幅を 1 にし、その列の始まりにずれを合わせる | `1331-1346` |
| `fit expand` | なし | 今の列の幅を「1 − ほかの、一部でも見えている列の幅の和」にする。幅は 0〜1 に収めるだけなので、0 になりうる。ずれを 0 にしてから、見せ方で見せる。見せる列は、今の列か、見えていない列のうち最後のもの（[§13](#13-wiki-とソースの食い違い)）。幅が変わらなければ、何もしない（`1359`） | `1347-1366` |
| `fit all` | なし | すべての列を 1/n にし、ずれを 0 にする | `1367-1375` |
| `fit toend` | なし | 今の列から最後の列までを、等しい幅で作業領域に収める。ずれを、今の列の始まりに合わせる（`1397-1402`） | `1376-1403` |
| `fit tobeg` | なし | 最初の列から今の列までを、等しい幅で収め、ずれを 0 にする | `1404-1424` |
| `fit visible` | なし | 一部でも見えている、続いた列を、等しい幅で収める | `1425-1465` |
| `focus l`、`r` | 方向 | 前（後ろ）の列へ移る。移った列で、今のウィンドウと画面の y の範囲で重なるものを選ぶ（横の向きでは副軸にあたる）。その列で前にフォーカスしていたウィンドウが重なればそれ、なければ重なるもののうち最も上、重ならなければ最初のもの（`findBestNeighbor`、`1893-1923`）。縦の向きでは、いつも最初のものになる（[§12.1](#121-縦と反転の向き)）。見せ方で見せ、ポインタを移す。端は [§6.3](#63-端での動き) | `1514-1558` |
| `focus u`、`d`（`t`、`b` も） | 方向 | 列の中の上（下）のウィンドウへ移り、ポインタを移す。見せ直しは、フォーカスのコールバックに任せる | `1488-1513` |
| `focus` の引数 | | 引数の 1 文字目だけで決める（`1480`）。そのため、`left`、`down` などの単語も通る。ほかの文字なら、エラーにならず、何もしない | `1474-1486` |
| `promote` | なし | 今のウィンドウを、すぐ後ろの新しい列へ出す。新しい列は既定の幅である。1 枚だけの列でも行うので、列の幅が既定に戻る | `1576-1578`、`expelTarget`、`987-992` |
| `expel` | なし | 列の最後のウィンドウ（フォーカスのあるウィンドウとは限らない）を、すぐ後ろの新しい列へ出す。1 枚ならエラー | `1579-1588` |
| `consume` | なし | 次の列の最初のウィンドウを、今の列の最後に入れる。次の列がなければエラー | `1589-1594` |
| `consume_or_expel prev`、`next` | 向き | 列に 2 枚以上あれば、今のウィンドウを前（後ろ）の新しい列へ出す。1 枚なら、前（後ろ）の列の最後に入る。隣の列がなければエラー | `1595-1618` |
| `swapcol l`、`r` | 方向 | 今の列を、前（後ろ）の列と入れ替え、見せ方で見せる。回り込まない端でも、入れ替えずに見せ方だけをもう一度当てる。端は [§6.3](#63-端での動き) | `1621-1667` |
| `center` | なし | 今の列を中央に置く（`centerStrip`。0 未満にはならない） | `1668-1678` |
| `inhibit_scroll` | なし、`0`/`false`、ほか | このワークスペースのずれを止める。引数なしで切り替え、`0` か `false` で止めるのをやめる。ほかの値は、`off` なども含めて、すべて止める。引数を 2 つ以上書くとエラー（`too many args`）。ワークスペースごとに持つ | `1679-1693` |
| `fit_into_view` | なし | 今の列を見せ方で見せる | `1694-1708` |
| ほか | | エラー `no such layoutmsg for scrolling` | `1711-1712` |

- **`move ±N` の後のフォーカス。** 動かした後のフォーカスは、`focusTargetUpdate`（`1880-1891`）が、理由 `DESKTOP_STATE_CHANGE`（hard）で移す。`fullWindowFocus` に surface を渡さない。surface の既定は nullptr である（`src/desktop/state/FocusState.hpp:43-44`）。そのため、同じウィンドウへのフォーカスでも、早い戻りを通らず、`window.active` がもう一度出る。中央の列は、hard として、設定の見せ方でもう一度見せられる（[§4.3](#43-いつ動くか)）。
  - `center` では、中央の列が変わらなければ、その列を中央に置き直すので、元の位置へ戻る。
  - `fit` では、その列が全部見える位置へ寄る。全部見えていれば、そのまま残る。
  - つまり、動かした量がそのまま残るとは限らない（コードから読んだ。確かめるテストはない）。ジェスチャーで止まる点に合わせない場合も、同じことが起きうる（[§9.3](#93-タッチパッドのジェスチャー)）。
- **短いテープ。** 全部の列を合わせても作業領域より短いと、配置のたびに `calculateCameraOffset` がずれを 0 に戻す（`ScrollTapeController.cpp:231-233`。[§4.1](#41-しくみ)）。
  - そのため、最後の列での `move +col` は、ビューを空にしない。フォーカスが外れるだけである。
  - 同じ理由で、`move ±N` も効かない。
  - `fullscreen_on_one_column` で列が 1 本だけのときは、テープの長さが作業領域と等しいので、`move +col` でビューが空になる。
- 列ごとほかのワークスペースへ移す命令（`movecoltoworkspace`）はない（[§1](#1-経緯と選び方)）。
- `promote`、`expel` で出したウィンドウの列は、元の列の幅を受け継がず、既定の幅になる（`expelTarget` が幅なしで `add` を呼ぶ）。niri は受け継ぐ（[niri §6.3](niri-layout.md#63-列への出し入れ)）。
- `consume` と `expel` の向きは、niri の `consume-window-into-column` と `expel-window-from-column` と同じである。wiki の説明とは違う（[§13](#13-wiki-とソースの食い違い)）。
- dwindle の layoutmsg（`togglesplit` など）は、scrolling ではエラーになる。

### 6.2 ふつうの dispatcher

| dispatcher（Lua） | scrolling での動き | 出典 |
|---|---|---|
| `focus({ direction })`（旧名 `movefocus`） | 位置で探す。同じワークスペースのウィンドウを先に選ぶ。ビューの外の列のウィンドウも候補になる（ワークスペースが表示中かだけを見る）。なければ、その方向のモニタへ移る。それもなく、`general:no_focus_fallback` が false なら、反対の端から探し直す。テープの動きは [§4.3](#43-いつ動くか) | `ConfigActions.cpp:449-536`、`src/desktop/state/WindowQuery.cpp:49-138` |
| `window.move({ direction })`（旧名 `movewindow`） | 左右: 隣の列に入る。入る位置は、ポインタの高さで決める（下）。隣の列がなければ、その端に新しい列を作る（既定の幅）。ただし、端の列に 1 枚だけなら何もしない。上下: 列の中で入れ替える。何もしなかったときは、`binds:window_direction_monitor_fallback`（既定 true）なら、その方向のモニタへ移す。最後に、そのウィンドウにフォーカスする | `moveTargetTo`、`ScrollingAlgorithm.cpp:1038-1162` |
| `window.swap({ direction })`（旧名 `swapwindow`） | 位置で相手を探し、2 枚の入る場所を入れ替える。幅と高さは場所に残る。レイアウトはビューを動かさない | `ConfigActions.cpp:576-594`、`swapTargets`、`1022-1032` |
| `window.resize({ x, y, relative = true })`（旧名 `resizeactive`） | `x` で列の幅を、終わりの側の縁で変える。縁はビューの終わりを越えない。`y` で隣のウィンドウとの境目を動かす（[§3.3](#33-列の中の高さ)）。見せ直さない | `ConfigActions.cpp:681-700`、`resizeTarget`、`834-961` |
| `window.float({ action })`（旧名 `togglefloating`） | [§7.1](#71-浮動) | |
| `window.fullscreen(…)`、`window.fullscreen_state(…)` | [§7](#7-浮動フルスクリーン最大化) | |
| `window.move({ workspace, follow })`（旧名 `movetoworkspace`） | [§8](#8-複数のモニタとワークスペース) | |
| `window.move({ x, y })`（旧名 `moveactive`） | 浮動のウィンドウだけ | `ConfigActions.cpp:702-715` |
| `cyclenext`、`swapnext`（旧名） | ウィンドウの順で選ぶ。`swapnext` は場所を入れ替え、理由 `KEYBIND`（hard）でフォーカスする | `ConfigActions.cpp:750-761` |

- `movewindow` で隣の列に入るときの位置は、ポインタの y を使う（`idxForHeight`、`205-214`）。キーで動かしても同じである。ポインタより下に上端がある最初のウィンドウを探し、その 1 つ前の後ろに入れる。そのため、列のいちばん上には入らない（コードから読んだ）。
- `movewindow` は、1 枚だけの列でも、列を動かさない。そのウィンドウを隣の列へ入れる（元の列は消える）。列の順を入れ替えるのは `swapcol` である。この動きは、テストの例でも使われている（`scroll.cpp:3945` の、右へ 3 回動かして別のモニタへ移す手順）。
- フルスクリーンのウィンドウは `movewindow` で動かせない（「Can't move fullscreen window」、`ConfigActions.cpp:560-574`）。
- フルスクリーンのウィンドウにフォーカスがあるとき、`movefocus` は、ほかのモニタを探す。`binds:movefocus_cycles_fullscreen`（既定 false）を true にするか、layoutmsg の `focus` を使えば、テープの上で移れる（wiki `scrolling-layout.md:89-91`。`WindowQuery.cpp:111-125`）。

### 6.3 端での動き

| 操作 | 端での動き | 出典 |
|---|---|---|
| layoutmsg `focus l`/`r` | `general:no_focus_fallback`（既定 false）が true なら、今の列を見せ直すだけ。false なら、`scrolling:wrap_focus`（既定 true）で反対の端の列へ回る。`wrap_focus` が false なら、今の列に留まる。つまり、`no_focus_fallback` が true なら、`wrap_focus` は効かない | `ScrollingAlgorithm.cpp:1514-1558` |
| layoutmsg `focus u`/`d` | `no_focus_fallback` が false なら、列の反対の端へ回る。true ならエラー | `1488-1513` |
| layoutmsg `move +col` | ビューを空にし、フォーカスを外す。テープが作業領域より短いと、空にならない（[§6.1](#61-layoutmsg)） | `1182-1188` |
| layoutmsg `move -col` | 何もしない | `1213-1215` |
| layoutmsg `swapcol` | `scrolling:wrap_swapcol`（既定 true）なら、反対の端の列と入れ替える（全体を回すのではなく、2 本の入れ替え）。false なら何もしない | `1647-1664` |
| layoutmsg `consume`、`expel`、`consume_or_expel` | 相手がなければエラー | `1580-1612` |
| `movewindow` 左右 | 列に 2 枚以上なら、その端に新しい列を作る。1 枚なら、モニタへ移す（設定による） | `1093-1134`、`1143-1157` |
| `movewindow` 上下 | 列の端なら、モニタへ移す（設定による） | `1135-1138`、`1143-1157` |
| `movefocus` | 同じワークスペース、隣のモニタ、反対の端からの探し直し、の順 | `ConfigActions.cpp:449-536` |

回り込みの動きはテストで確かめられている（`scroll.cpp:118` の `scrollFocusWrapping`、`166` の `scrollSwapcolWrapping`）。

### 6.4 Lua の補助の関数

- `hl.get_scrolling_offset()` は、フォーカスのあるモニタの表示中のワークスペースの、ずれ（px）を返す。`hl.set_scrolling_offset(n)` は、0 以上の有限の数だけを受け付け、`moveTape` でその値まで動かす（`src/config/lua/bindings/LuaBindingsQuery.cpp:455-519`。登録は `548-549`。wiki `scrolling-layout.md:66-71`）。上限はない（`setOffset` は 0 未満だけを切る）。
- ウィンドウの `layout` の表には、レイアウトの名前、列の番号と幅、列の中のウィンドウがある（`src/config/lua/objects/LuaWindow.cpp:205-245`。[queries-layouts.md](hyprland-lua-config/queries-layouts.md)）。
- 動きはテストで確かめられている（`scroll.cpp:3934` の `getSetOffsetLuaHelpers`）。

## 7. 浮動、フルスクリーン、最大化

### 7.1 浮動

- 浮動のウィンドウはテープに入らない。レイアウトに共通の浮動の側が持つ（[§2](#2-全体の形)）。テープが動いても、浮動のウィンドウは動かない。
- フォーカスのコールバックは、浮動のウィンドウを無視する（`ScrollingAlgorithm.cpp:667`）。浮動のウィンドウへフォーカスが移っても、テープは動かない。
- タイルを浮動にすると、テープから外す（`removeTarget`、`802-832`）。フルスクリーンだったら、先に解く（`808-810`）。
- 浮動からタイルに戻すと、ふつうの新しいウィンドウと同じ規則で入る（[§5](#5-新しいウィンドウの置き方)）。フォーカスのある列のすぐ後ろ（なければ終わり）に、ルールか既定の幅で入る。前の列の位置も幅も覚えていない。niri と同じく、往復で元に戻るのは浮動の側だけである（[niri §7](niri-layout.md#7-浮動の層)）。

### 7.2 フルスクリーンの受け持ち

Hyprland のフルスクリーンには、受け持ちの仕組み（fullscreen handler）が 2 つある（wiki `dispatchers.md:256-270`）。

- どちらを使うかは `getFsHandler`（`src/managers/fullscreen/FullscreenController.cpp:603-623`）が決める。浮動のウィンドウは、いつも浮動用。タイルは、`layout_aware` が true（既定）でレイアウトが自分の受け持ちを持てばレイアウトの受け持ち、そうでなければ既定の受け持ちになる。
- Lua では `hl.dsp.window.fullscreen({ mode, action, layout_aware })` と `fullscreen_state({ internal, client, layout_aware })` で選ぶ（`src/config/lua/bindings/LuaBindingsDispatchers.cpp:708-758`、`744`、`790`。wiki `dispatchers.md:106-107`）。`mode` は `"fullscreen"` か `"maximized"` である。
- アプリからのフルスクリーンの要求は、`binds:client_requested_fs_uses_layout_handler`（既定 true）ならレイアウトの受け持ちになる（`src/desktop/view/window/Window.cpp:869-872`）。アプリからの最大化の要求は、この設定では決まらない。`883-893` が、レイアウトに任せるかどうかの引数を渡さないためである。そのため、`getFsHandler` の既定の選び方で決まる（`FullscreenController.cpp:611-618`）。すでにフルスクリーンや最大化なら、今の受け持ちのまま。そうでなければ、レイアウトが自分の受け持ちを持つかで決まり、scrolling ではレイアウトの受け持ちになる（コードから読んだ）。
- 既定の受け持ちのフルスクリーンは、Hyprland の昔からの全画面である。モニタを覆い、ほかを隠す。scrolling はその間、配置を既定の受け持ちに任せる（`ScrollingAlgorithm.cpp:469-478`）。

### 7.3 scrolling のフルスクリーン

レイアウトの受け持ちは `ScrollingFullscreenHandler.cpp` である。niri と同じく、フルスクリーンの列はテープのふつうの一員で、横へスクロールして離れられる（wiki `scrolling-layout.md:81-93`）。

始めるとき（`requestFullscreen`、`127-261`）:

1. 今の列の幅を覚える（`restoreColumnWidth`。最大化からなら、最大化の前の幅）。
2. 列に 2 枚以上あれば、そのウィンドウを、すぐ後ろの新しい列へ出す（`promote` と同じ。`151-160`）。
3. 列の幅を変える。フルスクリーンなら `max(1, モニタの幅 / 作業領域の幅)`（`fullscreenColumnWidth`、`734-749`）、最大化なら 1 である。
4. 見せ方で見せ、状態を付ける。

| 状態 | 列がビューを覆うとき | 覆わないとき（スクロールで離れた） |
|---|---|---|
| フルスクリーン | モニタ全体の箱。隙間なし（`ScrollingAlgorithm.cpp:523-530`） | テープの上の位置のまま、高さだけモニタ全体（`531-540`） |
| 最大化 | 作業領域の箱。左右の `gaps_in` は付く（`542-548`） | テープの上の位置のまま、高さだけ作業領域（`549-558`） |

- 「覆う」は、列がビューを ±1px の範囲で覆うことである（`columnCoversMonitor`、`ScrollingFullscreenHandler.cpp:751-778`）。
- フルスクリーンの列は 1 枚だけでなければならない（`isFullscreen`、`50-94`）。ほかのウィンドウが列に入ると（`consume`、`movewindow` など）、フルスクリーンを解く（`syncFullscreenTargets`、`456-551`）。この解除はテストで確かめられている（`scroll.cpp:718` の `consume`）。
- 覆っている間は、ほかのウィンドウと、layer-shell の top の層（バーなど）を隠す（`setNoMembersAboveFullscreen`、`329-454`）。その後で開いた浮動のウィンドウは、上に出せる。
- スクロールで覆う・覆わないが変わるたびに、`sScrollingDataRecalculateHelper`（`588-713`）が、ルール、飾り、直接の画面出力（direct scanout。合成せずにウィンドウの絵をそのまま画面に出すこと）、可変リフレッシュレート、フルスクリーンのフェード（`updateFullscreenFade`、`780-805`）を切り替える。覆っていない間は、ポインタの固定も外す。
- 戻すとき: 前がフルスクリーンなら、ずれを「モニタの x − 作業領域の x」だけ直す（モニタの箱は作業領域より広いため）。状態を外し、見せ方で見せる（`ScrollingFullscreenHandler.cpp:254-260`）。列の幅は、覚えておいた幅に戻す（`493-497`、`574-578`）。
- 閉じたり浮動にしたりすると、フルスクリーンを解いてから外す（`removeTarget`、`ScrollingAlgorithm.cpp:808-810`）。
- niri との違い: niri は、フルスクリーンの間、ずれを覚えて、戻すとそこへ戻す（[niri §4.3](niri-layout.md#43-いつ動くか)）。Hyprland は、戻すときに見せ方で見せ直すだけである。niri の「端までの最大化」（隙間もボーダーもない）に近いものは、最大化の状態である。ただし、作業領域の箱なので、隙間とボーダーは残る。niri のウィンドウの中のフルスクリーンにあたるものは、`fullscreen_state` の `internal = 0, client = 2` である（wiki `dispatchers.md:230-250`）。

## 8. 複数のモニタとワークスペース

- モニタは、それぞれ 1 つのワークスペースを表示する。テープはワークスペースごとにある（[§2](#2-全体の形)）。ワークスペースとモニタの結び付きは、Hyprland のふつうの規則である。
- 列の幅は作業領域に対する割合なので、ワークスペースが別のモニタへ移ると、そのモニタの作業領域で計算し直す。ずれは px のまま残る（コードから読んだ）。
- ウィンドウを別のワークスペースへ移すとき（`window.move({ workspace, follow })`、`ConfigActions.cpp:383-439`）は、フルスクリーンを解き、元のテープから外し、行き先のテープに `newTarget` で入れ、同じ受け持ちでフルスクリーンに戻す（`src/desktop/state/GlobalWindowController.cpp:38-83`）。
  - 行き先での位置は、[§5](#5-新しいウィンドウの置き方) の規則で決まる。移すウィンドウ自身にフォーカスがあるので、基準はポインタの下のウィンドウになる。それが行き先のテープにあればその列の後ろ、なければ終わりに入る。
  - 列の幅は、ルールか既定の幅に戻る。
  - `follow = true` なら、行き先のワークスペースを表示し、理由 `KEYBIND`（hard）でフォーカスする。行き先のテープは、その列を見せる。
  - `follow = false` なら、元のワークスペースで、ウィンドウがあった位置の下のウィンドウ（なければ最初のウィンドウ）に、理由 `KEYBIND` でフォーカスする（`402-415`）。行き先のテープも、`newTarget` の `fit` でその列を見せるように動く（コードから読んだ）。
- 列ごと移す操作はない（[§6.1](#61-layoutmsg)）。
- `movewindow` で端を越えると、その方向のモニタの表示中のワークスペースへ移す（`moveTargetTo`、`ScrollingAlgorithm.cpp:1143-1157`）。行き先では `newTarget` で入る（`movedTarget`、`798-800`。方向から求めた点は使わない）。元のテープは配置し直す（`scroll.cpp:3945`）。
- 描くのは、ワークスペースのモニタの上だけである（`src/render/Renderer.cpp:236-299` の `shouldRenderWindow`）。ビューの外の列が隣のモニタの範囲に入っても、そこには描かない（一部の移動のアニメーションを除く）。
- `movefocus` も、`binds:window_direction_monitor_fallback` でモニタをまたぐ（[§6.2](#62-ふつうの-dispatcher)）。layoutmsg の `focus` はモニタをまたがない。

## 9. マウスとタッチパッド

### 9.1 マウスでの移動

- タイルを動かし始めると、すぐに浮動にする。大きさは、今のタイルの箱の 0.8489 倍（最小の大きさより小さくしない）にする（`src/layout/supplementary/DragController.cpp:135-145`）。`binds:drag_threshold` は既定 0 で、動かし始める距離の閾値はない（`168`）。
- 浮かせたタイルは、`binds:drag_center_window`（既定 true。`ConfigValues.cpp:647`）なら、中心がポインタに来る位置に置く。false なら、つかんだ点の割合を保つ（`DragController.cpp:94-111`）。
- 運んでいる間、挿入の目印はなく、端でのスクロールもない。niri の 256px の閾値、挿入の目印、端のスクロール（[niri §10.1](niri-layout.md#101-マウスでの移動)）はない。
- 離すと、タイルに戻し（`dragEnd`、`252-351`）、`newTarget` が置き場所を決める（`ScrollingAlgorithm.cpp:750-786`）。
  - ポインタの下の、このテープのタイルを基準にする。なければ、テープの終わりに新しい列を作る。
  - ポインタが、基準のウィンドウの主軸の長さの始まりの 30% か終わりの 30% にあれば、その前か後ろに新しい列を作る（既定の幅。ルールの幅は使わない）。
  - それ以外は、基準のウィンドウの列に入る。ポインタが基準のウィンドウの中心より上ならその前、下なら後ろに入る。
  - 最後に、その列を `fit` で見せる。
  - 縦の向きでも、前か後ろかをポインタの y で決める（`771`）。縦の向きでは列の中が横に並ぶので、軸が合わない（[§12.1](#121-縦と反転の向き)）。
- 推測（確かめていない）: 落としたときの基準のウィンドウは、`newTarget` の `windowAt`（`ScrollingAlgorithm.cpp:739`）で探す。このとき、`ignoreWindow` を渡していない（`src/desktop/state/ViewHitTester.hpp:22`）。運んでいるウィンドウ自身に当たるおそれがある。当たれば、そのウィンドウはまだテープにないので、テープの終わりに新しい列として入る。
- 別のモニタのワークスペースに落とせるのは、Hyprland のふつうの動きである。

### 9.2 マウスでのリサイズ

- タイルの縁のドラッグは、`resizeTarget(差分, 角)` を呼ぶ（`DragController.cpp:492`、`ScrollingAlgorithm.cpp:834-961`）。
- どちらの縁かは、画面の左の縁か（縦の向きでは上の縁か）で決める（`edgeLeft`、`edgeTop`、`882`）。`right` と `down` では、これが始まりの側の縁になる。`left` と `up` では、終わりの側の縁になる（[§12.1](#121-縦と反転の向き)）。以下は `right` での動きである。
- 画面の左の縁を動かすと、列の幅を変え、右の縁が画面の上で動かないように、ずれを直す（`884-903`）。広げる量は、列の画面の上の始まりまでに限る。
- 右の縁を動かすと、列の幅だけを変える。縁はビューの終わりを越えない（`905-922`）。
- 副軸の縁は、隣のウィンドウとの境目を動かす（[§3.3](#33-列の中の高さ)）。
- `misc:animate_manual_resizes` でなければ、すぐに置く（[§4.5](#45-アニメーション)）。ドラッグの間は、ずれを計算し直さない（[§4.1](#41-しくみ)）。

### 9.3 タッチパッドのジェスチャー

`scroll_move` は、Hyprland の汎用のジェスチャーに付ける操作である（`src/managers/input/trackpad/gestures/ScrollMoveGesture.cpp`。wiki `gestures.md:73`）。

```lua
hl.gesture({ fingers = 3, direction = "horizontal", action = "scroll_move" })
```

- 指の本数（2〜9。wiki `gestures.md:34`）、向き、`scale` は、ほかのジェスチャーと同じく選べる。niri のように 3 本指に決まってはいない。`scale` は −10〜−0.1 か 0.1〜10 で（`src/config/lua/bindings/LuaBindingsConfigRules.cpp:865-880`）、負にすると向きが逆になる（`scroll.cpp:2840` の `scrollNegativeScaleGesture`）。
- 対象は、フォーカスのあるモニタの、スペシャルワークスペース（開いていれば）か表示中のワークスペースである（`ScrollMoveGesture.cpp:21-34`）。scrolling でなければ何もしない。
- 動かしている間（`update`、`66-101`）: 向きに合わせて x か y の動きに `scale` を掛け、その px だけテープを動かす（`moveTapeNormalized`）。毎回、配置し直し、各ウィンドウはアニメーションで新しい位置へ向かう。速さを、ビューの長さを単位にして、0.35 の割合でならしながら測る。
- 指を離したとき（`end`、`103-146`）:
  1. 行き着く位置を「今のずれ + 速さ / 4」で見積もる。足す量は、ビューの長さの ±2 倍までにする。取り消されたジェスチャーでは足さない。
  2. `gestures:scrolling:move_snap_to_grid`（既定 true）なら、止まる点を選ぶ（`snapToProjectedOffset`、`ScrollingAlgorithm.cpp:1737-1816`）。列ごとに候補を作る。見せ方が `fit` なら、その列を中央に置く位置と、端に揃える位置のうち、見積もりに近い方である。ほかの見せ方なら、中央に置く位置である。見積もりに最も近い候補を選ぶ。同じ近さなら、中心が近い列を選ぶ。
  3. 選んだ列が始めたときの列なら、ずれを始めたときの値に戻す。違う列なら、その列で前にフォーカスしていたウィンドウ（なければ最初のウィンドウ）にフォーカスする（`focusColumn`、`1818-1838`）。
  4. `move_snap_to_grid` が false なら、慣性の見積もりの量だけテープを動かし、ビューの中央の列の最初のウィンドウに、理由 `FFM` でフォーカスする。ただし、ビューの長さを単位にした量を px として渡している（`ScrollMoveGesture.cpp:130`）ので、慣性の分は 2px 以下しか動かない（コードから読んだ。不具合らしい）。指を動かしていた間の分は、ふつうに動いている。
     - そのフォーカス（`134`）は soft なので、`follow_focus` が 0 でなければ、テープがもう一度動くことがある（[§4.3](#43-いつ動くか)）。中央の列が、モニタの長さの 40%（既定）以上見えていて、全部は見えていなければ、見せ方（既定は `fit`）で寄る。動かした量がそのまま残るとは限らない（コードから読んだ。[§6.1](#61-layoutmsg) の `move ±N` と同じ）。
     - テープが作業領域より短いと、ずれは 0 に戻る（[§4.1](#41-しくみ)）。
  5. `gestures:scrolling:move_snap_cursor`（既定 true）なら、フォーカスが変わったとき、ポインタをそのウィンドウの中央へ移す。
- 止まる点は列の中央か端である。niri の止まる点（列の端が作業領域の端に揃う位置。[niri §10.3](niri-layout.md#103-ビューを手で動かす)）と近いが、ばねではなく、ふつうのアニメーションで動く。

### 9.4 マウスに従うフォーカスとホイール

- マウスに従うフォーカスは、Hyprland の既定で有効である（`input:follow_mouse` 1、`ConfigValues.cpp:382`）。ポインタの下のウィンドウへのフォーカスは soft なので、`follow_min_visible` の条件で、テープを動かす（[§4.3](#43-いつ動くか)）。niri の `max-scroll-amount`（[niri §10.5](niri-layout.md#105-マウスに従うフォーカス)）にあたるものはない。
- ホイールと中ボタンには、組み込みの動きはない。`mouse_up` などのバインドに layoutmsg（`move +col` など）を付けて使う。
- layoutmsg の `focus` と `move ±col` は、ポインタを新しいウィンドウの中央へ移す（`ScrollingAlgorithm.cpp:1196`、`1222`、`1500`、`1513`、`1534`、`1556`）。`cursor:no_warps` を true にすると移さない（`src/pointer/PointerController.cpp:16-30`）。

## 10. 見た目の規則

- 隙間は `targetBoxWithGaps`（`ScrollingAlgorithm.cpp:482-506`）が、作業領域の上で付ける。作業領域は、すでにモニタの端から `gaps_out` を引いてある（`Space.cpp:77-107`）。
  - `right`/`left` では、どのウィンドウにも左右に `gaps_in` を付ける。上下の `gaps_in` は、列の中のウィンドウの間にだけ付ける。
  - 既定（`gaps_in` 5、`gaps_out` 20）では、モニタの左右の端から最初の列のボーダーまでが 25px、上下の端までが 20px、列の間が 10px、列の中のウィンドウの間が 10px になる。
  - テストの期待値も、この規則と合う。1920×1080、ボーダー 2 で、幅 0.1 の列のウィンドウは 174×1036 である（`scroll.cpp:235` の `scrollWindowRule`。(1880 × 0.1 − 10 − 4) × (1040 − 4)）。
  - `down`/`up` では、横と縦を入れ替える。
  - `left`/`up` では、列の中の隙間の付く辺が、ウィンドウの順の反転に合わせて入れ替わる（`489-490`）。ところが、列の中の並びは反転しない（`calculateTargetBox`）。そのため、列の中の隙間がずれる（`482-506` から読んだ。不具合らしい）。
    - n 枚の列で、ウィンドウ i と i+1 の間の隙間は、`5 × (i > 0) + 5 × (i + 2 < n)` になる（`gaps_in` 5 のとき）。
    - 2 枚なら、間の隙間は 0 である。3 枚以上なら、端の組（i = 0 と i = n − 2）は 5、中の組は 10 になる。
    - 代わりに、列の外側の両端（`left` なら、最初のウィンドウの上と、最後のウィンドウの下）に `gaps_in` が付く（2 枚以上のとき）。
  - ワークスペースルールの `gaps_in`、`gaps_out` も効く（`467`、`Space.cpp:77-107`）。
- dwindle との違い: dwindle の外側の隙間は、どの辺も `gaps_out` である（MeguriWM の [tiling.md](../development/tiling.md) も 20）。scrolling は、左右だけ `gaps_out + gaps_in` になる（Q35）。
- ボーダーは Hyprland のふつうの飾りで、ウィンドウの箱の内側に収まる（`src/layout/target/WindowTarget.cpp` の `contentBox`）。niri のフォーカスリング（[niri §11](niri-layout.md#11-見た目の規則)）にあたるものはない。
- ビューの外の列も、テープの上の本当の位置に置く。画面の外の座標になるが、描くのはモニタの中の部分だけである（[§8](#8-複数のモニタとワークスペース)）。
- `misc:size_limits_tiled`（既定 false）を true にすると、タイルの大きさを最小・最大の大きさに収め、さらに位置を作業領域の中に収める（`WindowTarget.cpp:233-244`）。scrolling では、ビューの外の列も画面の中に引き戻されることになる（コードから読んだ）。
- `layout:single_window_aspect_ratio`（ウィンドウが 1 枚のときの縦横比）は、scrolling では効かない（`WindowTarget.cpp:153-197`。scrolling は見た目の箱を自分で渡すため）。

## 11. 設定キーと既定値

`scrolling` のキー（`ConfigValues.cpp:816-833`。wiki `scrolling-layout.md:12-26`）:

| キー（Lua） | 型 | 既定 | 範囲 | 内容 |
|---|---|---|---|---|
| `scrolling.fullscreen_on_one_column` | bool | true | | 列が 1 つなら、作業領域の主軸いっぱいに広げる（[§3.2](#32-列が-1-つのとき)） |
| `scrolling.column_width` | float | 0.5 | 0.1〜1.0 | 新しい列の幅。作業領域に対する割合（[§3.1](#31-列の幅)） |
| `scrolling.focus_fit_method` | int | 1 | 0〜2。文字列 `"center"`、`"fit"`、`"clamped_center"` も可 | 列の見せ方（[§4.2](#42-見せ方の-3-つの方法)） |
| `scrolling.follow_focus` | int | 1 | 指定なし | フォーカスでテープを動かすか。0、1、2（[§4.3](#43-いつ動くか)）。0 と 1 以外の値は、負の値も含めて、すべて 2 と同じ |
| `scrolling.follow_min_visible` | float | 0.4 | 0.0〜1.0 | soft なフォーカスで動かすのに要る、見えている長さ。モニタの長さに対する割合（[§4.3](#43-いつ動くか)） |
| `scrolling.explicit_column_widths` | string | `"0.333, 0.5, 0.667, 1.0"` | 各値 0.05〜1 | `colresize +conf`/`-conf` の幅の一覧 |
| `scrolling.direction` | string | `"right"` | `right`/`left`/`down`/`up`。ほかは `right` | テープの向き（[§2](#2-全体の形)） |
| `scrolling.wrap_focus` | bool | true | | layoutmsg `focus` で、端の列から反対の端へ回る |
| `scrolling.wrap_swapcol` | bool | true | | layoutmsg `swapcol` で、端の列を反対の端と入れ替える |

ジェスチャーのキー（`ConfigValues.cpp:499-500`。wiki `config-options.md:522-527`）:

| キー | 型 | 既定 | 内容 |
|---|---|---|---|
| `gestures.scrolling.move_snap_to_grid` | bool | true | 指を離したとき、列の止まる点に合わせる（[§9.3](#93-タッチパッドのジェスチャー)） |
| `gestures.scrolling.move_snap_cursor` | bool | true | 指を離してフォーカスが変わったとき、ポインタをそのウィンドウへ移す |

scrolling の動きに関わる、ほかのキー:

| キー | 既定 | scrolling での働き | 出典 |
|---|---|---|---|
| `general.layout` | `"dwindle"` | レイアウトを選ぶ | `ConfigValues.cpp:180` |
| `general.gaps_in`、`general.gaps_out` | 5、20 | 隙間（[§10](#10-見た目の規則)） | `170-171` |
| `general.border_size` | 1 | ボーダーの幅 | `169` |
| `general.no_focus_fallback` | false | layoutmsg `focus` と `movefocus` の端（[§6.3](#63-端での動き)） | `181` |
| `input.follow_mouse` | 1 | マウスに従うフォーカス（soft） | `382` |
| `input.focus_on_close` | 0 | 閉じた後のフォーカスの選び方（[§12](#12-端の場合)） | `386` |
| `misc.animate_manual_resizes` | false | マウスでのリサイズをアニメーションする | `578` |
| `misc.on_focus_under_fullscreen` | 2 | フルスクリーンの下のタイルがフォーカスを求めたとき | `591` |
| `misc.size_limits_tiled` | false | タイルの大きさと位置を収める（[§10](#10-見た目の規則)） | `608` |
| `misc.transaction_timeout` | 50 | 配置のトランザクションの待ち時間（ms） | `612` |
| `binds.movefocus_cycles_fullscreen` | false | フルスクリーンから `movefocus` でテープの上を移る | `638` |
| `binds.window_direction_monitor_fallback` | true | `movewindow` と `movefocus` で、端からモニタへ移る | `641` |
| `binds.client_requested_fs_uses_layout_handler` | true | アプリの要求のフルスクリーンも scrolling が受け持つ | `644` |
| `binds.drag_threshold` | 0 | マウスで動かし始める距離 | `645` |
| `binds.drag_center_window` | true | マウスで浮かせたタイルを、中心がポインタに来る位置に置く（[§9.1](#91-マウスでの移動)） | `647` |
| `cursor.no_warps` | false | ポインタを移さない（[§9.4](#94-マウスに従うフォーカスとホイール)） | `PointerController.cpp:16-30` |

ルール:

| ルール | 内容 | 出典 |
|---|---|---|
| ウィンドウルール `scrolling_width` | テープに入るときの列の幅。範囲に収めない | `src/config/lua/bindings/LuaBindingsInternal.hpp:67`、`WindowRule.cpp:321-326`。wiki `window-rules.md:81` |
| ワークスペースルール `layout` | ワークスペースのレイアウト | wiki `workspace-rules.md:34` |
| ワークスペースルール `layout_opts.direction` | ワークスペースの向き | `src/config/lua/bindings/LuaBindingsConfigRules.cpp:676-710`。wiki `workspace-rules.md:35`、`scrolling-layout.md:28-38` |

## 12. 端の場合

- **ウィンドウを閉じた後のフォーカス。** 先にテープから外して配置し直し（`removeTarget`）、それから次のウィンドウを選ぶ（`src/desktop/view/window/Window.cpp:1708-1745`）。
  - `input:focus_on_close` が 0（既定）なら、閉じたウィンドウの中心に最も近い箱のウィンドウ（`getNextCandidate` と `closestNode`、`ScrollingAlgorithm.cpp:994-1020`）。配置し直した後の箱で比べる。
  - 1 なら、ポインタの下のウィンドウを選ぶ（`Window.cpp:1720-1722`。浮動のウィンドウも候補になる）。閉じたのが浮動のウィンドウでも同じである。
  - 0 と 2 は、`getNextCandidate`（`src/layout/algorithm/Algorithm.cpp:231-271`）が選ぶ。2 なら最近使った順で選ぶ。0 でも、閉じたのが浮動のウィンドウなら、最近使った順になる。
  - 閉じたのがグループの中のウィンドウなら、グループの次のウィンドウへ移る。理由は `UNMAP_GROUPED_WINDOW`（soft）である（`1738`）。
  - 閉じたのがタイルなら、理由は `UNMAP_WINDOW_TILING`（hard）なので、選んだウィンドウの列を見せる。
  - 閉じたのが浮動のウィンドウなら、理由は `UNMAP_WINDOW_FLOATING`（soft）である（`1740`）。`follow_focus` が 0 なら、テープは動かない（`scroll.cpp:2942` の `testScrollingViewBehaviourFocusFallback`）。1 と 2 では、soft の条件で動く。テストのコメントは「regardless of follow_focus」と書くが、コードとは食い違う（[§4.3](#43-いつ動くか)）。
- **最後の列を閉じた。** ずれをその列の幅だけ減らし、テープの終わりの先に空きを残さない（[§4.4](#44-列を足すとき消すとき)）。
- **空のワークスペース。** 列がなければ、何も置かない。最後のウィンドウを閉じると、ずれは 0〜1 に収まり、ほぼ 0 に戻る（`removeTarget`、`827`）。次のウィンドウはテープの始まりに入る。
- **ビューを空にした。** 最後の列での `move +col` は、ビューを空にし、フォーカスを外す。`move -col` で戻れる。テープが作業領域より短いと、空にはならない（[§6.1](#61-layoutmsg)）。`center` でも最後の列の先に空きが見える（[§4.2](#42-見せ方の-3-つの方法)）。
- **ウィンドウの最小の大きさが、列より大きい。** レイアウトは最小の大きさを見ない（`misc:size_limits_tiled` が既定の false のとき）。列の箱はそのまま渡す。ウィンドウが箱より大きく描いたときの見え方は、このレイアウトのコードにはなく、調べていない。niri のように、実際の幅で隣の列とビューを決め直すこと（[niri §2](niri-layout.md#2-列の幅)）はない。
- **キーで、ビューの終わりにある列を広げる。** 終わりの側の縁はビューの終わりを越えないので、広がらない（`resizeTarget`、`916-918`）。見せ直しもしない（コードから読んだ）。
- **範囲の外の幅。** 0.05〜1 に収めない道がある（[§3.1](#31-列の幅)）。
- **`inhibit_scroll` と `clamped_center`。** [§4.2](#42-見せ方の-3-つの方法) を見よ。
- **フォーカスのあるウィンドウが浮動。** 新しいウィンドウはテープの終わりに入る（[§5](#5-新しいウィンドウの置き方)）。
- **列がビューより広い**（モニタの付け直しやスリープからの復帰の後など）。[§4.2](#42-見せ方の-3-つの方法) の `fit` を見よ（`ScrollTapeController.cpp:272-279`）。
- **スペシャルワークスペース。** 自分のテープを持つ。開いていれば、layoutmsg もジェスチャーもそちらに届く（[§0](#0-言葉)、[§9.3](#93-タッチパッドのジェスチャー)）。
- **グループ。** グループは列の 1 枠に入る。タブを替えると、理由 `GROUP_CURRENT_WINDOW_CHANGE` で見せ直す（[§4.3](#43-いつ動くか)。`scroll.cpp:2987`、`3155`、`3200`、`3238` のグループのテスト）。
- **レイアウトを切り替えた。** 列の幅、高さ、ずれは消える（[§1](#1-経緯と選び方)）。

### 12.1 縦と反転の向き

`right` 以外の向きでは、いくつかの所で、軸か向きを取り違えている。どれもコードから読んだもので、確かめるテストはない。

| 所 | 取り違え | 出典 |
|---|---|---|
| `fit active`、`fit toend`、`fit visible` | ずれを、主軸の長さでなく、いつも作業領域の幅 `USABLE.w` で計算する。縦の向きでは、ずれが合わない | `ScrollingAlgorithm.cpp:1342`、`1399`、`1455` |
| layoutmsg `focus` で列を移る（`findBestNeighbor`） | 重なりを、いつも `layoutBox.y` で見る。縦の向きでは、隣の行と y で重ならないので、列を移ると必ず先頭のウィンドウになる。前にフォーカスしていたウィンドウも使わない | `1897-1903` |
| `resizeTarget` | 縦の向きでは、主軸の差分を作業領域の幅で割り、副軸の差分を高さで割る。副軸の縁も、上と下の縁で見る | `857-859`、`942`、`952` |
| マウスで落としたとき、`movewindow` で隣の列に入るとき | 列の中の位置を、いつもポインタの y で決める（`TOP` と `idxForHeight`）。縦の向きでは、列の中は横に並ぶ | `771`、`1105`、`1128` |
| フルスクリーンを戻すときの補正 | ずれを「モニタの x − 作業領域の x」だけ直す。縦の向きでは y で直すべきところである | `ScrollingFullscreenHandler.cpp:255` |
| マウスでのリサイズの縁 | どちらの縁かを、画面の左（縦の向きでは上）の縁かで決める。`left` と `up` では、これが終わりの側の縁になる（[§9.2](#92-マウスでのリサイズ)） | `ScrollingAlgorithm.cpp:882` |
| 列の中の隙間 | `left` と `up` で、隙間の付く辺がずれる（[§10](#10-見た目の規則)） | `482-506` |

操作の向きも、操作によって基準が違う。

| 操作 | 基準 | `left` と `up` での動き | 出典 |
|---|---|---|---|
| layoutmsg `focus` | テープの上の前と後ろ（`l` と `u` は前、`r` と `d` は後ろ） | `focus l`（`left`）と `focus u`（`up`）は、画面の反対の向き（右、下）の列へ動く | `1474-1486` |
| layoutmsg `swapcol` | テープの上の前と後ろ | `swapcol l` は、画面の右の列と入れ替える | `1648-1657` |
| `movewindow` | 画面の上の向き（`rotateDir` で回す） | 画面の向きのとおりに動く | `1049-1085` |
| ジェスチャー `scroll_move` | 指の動きの符号を、そのままずれから引く | 指と逆の向きにテープが動く | `ScrollMoveGesture.cpp:66-101`、`ScrollingAlgorithm.cpp:1717-1723` |

- 同じ `left` の向きで、`focus l` と `movewindow l` が画面の反対の向きへ動く。
- 縦の向きは、wiki にも例があり（`scrolling-layout.md:28-38`）、ワークスペースルールで選べる。ただし、上のとおり、`right` と同じ細かさでは作られていない。

## 13. wiki とソースの食い違い

行番号のない wiki の頁は `scrolling-layout.md` である。

1. **`consume` の向き。** wiki（`48`）は「今のウィンドウを前の列へ入れる」と書く。ソースは、次の列の最初のウィンドウを、今の列の最後へ取り込む（`ScrollingAlgorithm.cpp:1569-1574`、`1589-1594`）。niri の `consume-window-into-column` と同じ向きである。
2. **`expel` の対象と向き。** wiki（`50`）は「今のウィンドウを自分の新しい列へ出す。画面の上半分にあれば後ろ向き、そうでなければ前向き」と書く。ソースは、列の最後のウィンドウを、すぐ後ろの新しい列へ出す。上半分かどうかは見ない（`1579-1588`）。
3. **`focus` は中央に置くか。** wiki（`53`）は「フォーカスを移し、レイアウトを中央に置く」と書く。ソースは、見せ方の設定（既定は `fit`）に従う（`1531`、`1553`）。wiki は同じ行で「隣のモニタへ移らず、回り込む（also wrapping）」とも書く。回り込みの条件は、wiki には書かれていない。ソースでは、列の間は `wrap_focus` と `general:no_focus_fallback` で決まり（15 を見よ）、列の中の上下は `no_focus_fallback` が false のときに回り込む（`1488-1513`）。
4. **`swapcol` の回り込み（食い違いではない）。** wiki（`57`）は「入れ替えは回り込む。最初の列を左へ入れ替えると最後へ動く」と書く。回り込みを切る `wrap_swapcol` は、wiki の `25` に書いてある。ソースも、`wrap_swapcol` が true のときだけ回り込む（`1647-1657`）。回り込みは、端の 2 本の入れ替えで、最初の列は最後へ動く。wiki の例とも合う。wiki の言い方が、全体を回すとも読める点で、曖昧なだけである。
5. **クリックと `follow_min_visible`。**
   - wiki（`22`）は「hard な入力（バインド、クリック）はいつも従う」と書く。ソースでは、ふつうのウィンドウを押したときの理由は `CLICK` で、soft として扱う（[§4.3](#43-いつ動くか)）。`follow_min_visible` の条件を満たさなければ動かず、満たせば押しただけで動く。
   - wiki（`21`）は、`follow_focus = 1` で「クリックはいつもテープを動かす」と書く。ソースでは、離したときのクリックの扱いでも、列が全部見えているとき、ポインタの下にないときは動かさない（`723-729`）。
   - `follow_focus = 2` では、離したときも soft として扱う（`646-652`）。wiki の `21` の 2 の説明とは合うが、`22` の「クリックはいつも従う」とは合わない。
   - 比べる相手も違う。wiki（`22`）は「ウィンドウのうち、決めた割合が見えていること」と書く。ソースは、見えている長さをモニタの長さと比べる（`713-719`）。また、モニタから完全に外れたウィンドウでは、距離を測ってしまう（[§4.3](#43-いつ動くか)）。
6. **`follow_focus = 0` の意味。** wiki（`21`）は「フォーカスでテープを動かさない」と書く。ソースでは、0 でも、新しいウィンドウ、タイルを閉じた後、キーの操作の後のフォーカスなど、hard な理由ではテープが動く（`660-661`、`FocusState.cpp:325-331`）。
7. **`follow_focus` の範囲。** wiki（`21`）は 0〜2 と書く。ソースのキーに範囲の指定はない（`ConfigValues.cpp:824-827`）。0 と 1 以外の値は、負の値も含めて、すべて 2 と同じに動く（`651`、`660`）。
8. **`fullscreen_on_one_column` の広さ。** wiki（`18`）は「画面全体に広げる」と書く。ソースの設定の説明も「entire screen」と書く（`ConfigValues.cpp:819`）。動きは作業領域の主軸いっぱいで、隙間とバーは残る（`ScrollTapeController.cpp:152-153`、`usableArea`）。
9. **`move` の書き方と端。** wiki（`55`）は、px と `+col`/`-col` だけを挙げ、「横に動かす」と書く。ソースは `col` も受け付け（`1176`）、縦の向きでは縦に動かす。`+col` を最後の列で使うとビューを空にしてフォーカスを外し、`-col` はフォーカスがないとき最後の列へ戻る（`1182-1188`、`1201-1211`）。ただし、テープが作業領域より短いと、ビューは空にならず、フォーカスが外れるだけである（[§6.1](#61-layoutmsg)）。wiki はこれらを書かない。
10. **幅の範囲（補足。食い違いではない）。** wiki（`19`）の 0.1〜1.0 は、`column_width` の設定の範囲で、ソースの設定の範囲と同じである。wiki は、ほかの幅の決め方の範囲を書かない。ソースでは、0.05〜1 に収めるもの（`explicit_column_widths`、`colresize`、既定の幅。`616`、`1261`、`2018`）、収めないもの（`colresize all`、`scrolling_width`。`1251`、`WindowRule.cpp:321-326`）、0〜1 に収めるだけのもの（`fit expand`、`1358`）、1/n にするもの（`fit all` など）がある（[§3.1](#31-列の幅)）。
11. **`center` と、短いテープ。** wiki（`20`）は、見せ方 0 を「中央に置く」とだけ書く。`c819808a4`（2026-11-15）から、ずれは 0 未満にならない。そのため、始まりに近い列は中央に来ず、作業領域より短いテープは始まりの端に寄る（`ScrollTapeController.cpp:41-47`、`223-241`）。wiki はこれを書かない。
12. **`fit expand` の動き。** wiki（`51`）は「今のウィンドウを、モニタの残りの空きいっぱいに広げる」と書く。ソースは、一部でも見えているほかの列の幅を 1 から引く（`1351-1358`。`visible` の既定は一部でよい、`ScrollingAlgorithm.hpp:80`）。その後でずれを 0 にし、見せる列は、今の列か、見えていない列のうち最後のものになる（`1350-1364`。コードから読んだ）。
13. **`scrolling_width` の効くとき。** wiki（`window-rules.md:81`）は「scrolling のワークスペースで開くとき」と書く。ソースでは、テープに入るたびに効く（浮動から戻すとき、別のワークスペースから移すときも。`newTarget`、`743`）。マウスで落として新しい列になるときは効かない（`779-781`）。
14. **ジェスチャーの `scale` の範囲。** wiki（`gestures.md:37`）は 0.1〜10.0 と書く。ソースは −10〜−0.1 と 0.1〜10 を受け付け、負の値で向きを逆にする（`LuaBindingsConfigRules.cpp:865-880`。`scroll.cpp:2840`）。
15. **`wrap_focus` と `no_focus_fallback`。** wiki（`24`）は「`focus l/r` を、始まりと終わりで回り込ませる」とだけ書く。ソースでは、`general:no_focus_fallback` が true なら、端で今の列を見せ直すだけで、`wrap_focus` は効かない（`1518-1525`、`1540-1547`。[§6.3](#63-端での動き)）。
16. **`inhibit_scroll` の引数。** wiki（`54`）は、引数を「空で切り替え、`bool` で明示的に入れる、切る」と書く。ソースは bool として読まない。`0` と `false` だけが止めるのをやめ、ほかの値は、`off` なども含めて、すべて止める。引数を 2 つ以上書くとエラーになる（`1679-1693`）。

## 14. niri との比べ

### 14.1 項目ごとの表

niri の欄は [niri-layout.md](niri-layout.md) による。

| 項目 | niri | Hyprland の scrolling |
|---|---|---|
| 帯の単位 | ワークスペースごと（[niri §1](niri-layout.md#1-全体の形)） | ワークスペースごと（[§2](#2-全体の形)） |
| ワークスペース | 出力ごとに縦に並び、増減する。いつも空が 1 つ | Hyprland のふつうのもの（番号、名前、スペシャル） |
| 向き | 横（左から右）だけ | `right`/`left`/`down`/`up`。ワークスペースごとに変えられる |
| 列の幅の書き方 | 割合か固定の px（[niri §2](niri-layout.md#2-列の幅)） | 割合だけ（[§3.1](#31-列の幅)） |
| 幅の上限 | 作業領域より広くできる | ふつうは 0.05〜1（作業領域まで）。`colresize all`、ルールの `scrolling_width`、フルスクリーンは 1 を超えうる（[§3.1](#31-列の幅)） |
| 既定の幅、決まった幅 | 0.5。1/3、1/2、2/3 | 0.5。0.333、0.5、0.667、1.0 |
| 列が 1 つのとき | 自分の幅。`always-center-single-column` で中央 | 既定で作業領域いっぱい。切ると始まりの端（[§3.2](#32-列が-1-つのとき)） |
| 列の中の高さ | 自動（重み）、固定、プリセット。最小の大きさを考える（[niri §3](niri-layout.md#3-列の中のウィンドウの高さ)） | 割合だけ。足すと等分に寄せ、リサイズで境目を動かす（[§3.3](#33-列の中の高さ)） |
| ずれの基準 | アクティブな列からの相対。アクティブな列は動かない（[niri §4.1](niri-layout.md#41-しくみ)） | テープの始まりからの絶対。始まりの側の変化でアクティブな列も動く（[§4.1](#41-しくみ)） |
| 見せ方 | 隙間の余白つきで最小の動き。`center-focused-column` で `always`/`on-overflow`（[niri §4.2](niri-layout.md#42-新しいずれの決め方)） | `center`/`fit`/`clamped_center`。`fit` は余白なし（[§4.2](#42-見せ方の-3-つの方法)） |
| いつ動くか | フォーカスの変化、commit のたびの見直し（[niri §4.3](niri-layout.md#43-いつ動くか)） | フォーカスの理由（hard/soft/クリック）、`follow_focus`、`follow_min_visible`、hard な再計算（[§4.3](#43-いつ動くか)）。commit では動かない |
| 閉じた後 | 右隣、すぐ右に開いた列なら元の列とずれへ戻る | 位置で最も近いウィンドウ。最後の列ならずれを戻す（[§12](#12-端の場合)） |
| アニメーション | ばね。ビュー専用の `horizontal-view-movement`（[niri §4.4](niri-layout.md#44-アニメーション)） | 各ウィンドウの `windowsMove`（既定 800ms の bezier）。ビュー専用の葉はない（[§4.5](#45-アニメーション)） |
| 新しいウィンドウ | アクティブな列のすぐ右に新しい列（[niri §5.1](niri-layout.md#51-どこに入るか)） | フォーカスのある列のすぐ後ろに新しい列。フォーカスがテープになければ終わり（[§5](#5-新しいウィンドウの置き方)） |
| 出し入れ | `consume-or-expel-window-left/right`、`consume-window-into-column`、`expel-window-from-column`。出した列は幅を受け継ぐ（[niri §6.3](niri-layout.md#63-列への出し入れ)） | `consume`、`expel`、`promote`、`consume_or_expel prev/next`。向きは niri と同じ。出した列は既定の幅（[§6.1](#61-layoutmsg)） |
| 列の移動 | `move-column-left/right`、`-to-first/-last/-to-index` | `swapcol l/r` だけ。端で回り込む |
| ウィンドウの移動 | `move-window-up/down`、`swap-window-left/right` | `movewindow`（左右は隣の列へ入る）、`swapwindow`（位置で入れ替え）（[§6.2](#62-ふつうの-dispatcher)） |
| フォーカスの端 | 何もしない。`-or-first` などの版で回る、`-or-monitor` の版で出力へ | layoutmsg は `wrap_focus` で回る（既定）。`movefocus` はモニタへ、次に反対の端から（[§6.3](#63-端での動き)） |
| タブの列 | ある | ない。Hyprland のグループを列の 1 枠に入れられる |
| Overview | ある | ない |
| フルスクリーン | 列の状態。離れても残る。隙間もボーダーもない。ずれを覚えて戻す（[niri §8](niri-layout.md#8-フルスクリーンと最大化)） | `layout_aware` で同じく列の状態。覆っている間だけバーなどを隠す。戻すときは見せ直すだけ（[§7.3](#73-scrolling-のフルスクリーン)） |
| 最大化 | 列の最大化（割合 1.0）と、端までの最大化（親の領域） | `fit active`・`colresize 1`（幅 1）と、最大化の状態（作業領域） |
| 浮動 | 層。往復で列の幅が浮動の幅になる（[niri §7](niri-layout.md#7-浮動の層)） | 層。戻すと、フォーカスのある列の後ろに既定の幅で（[§7.1](#71-浮動)） |
| マウスでの移動 | 256px で外す。挿入の目印。端でスクロール | すぐ浮かせて 0.8489 倍。目印も端のスクロールもない。離すと 30% の規則（[§9.1](#91-マウスでの移動)） |
| マウスでのリサイズ | 幅と高さ。ダブルクリックで戻す・広げる | 幅と高さ。始まりの側の縁では、終わりの側の縁を保つ（[§9.2](#92-マウスでのリサイズ)） |
| ジェスチャー | 3 本指。慣性とばね。止まる点は列の端（[niri §10.3](niri-layout.md#103-ビューを手で動かす)） | `scroll_move` を好きな本数と向きに付ける。速さ / 4（最大 2 画面分）を見積もり、列の中央か端に止まる（[§9.3](#93-タッチパッドのジェスチャー)） |
| ホイール、中ボタン | 既定の設定で Mod + ホイール、Mod + 中ボタンのドラッグ | 組み込みはない（バインドで layoutmsg を呼ぶ） |
| マウスに従うフォーカス | 既定で無効。`max-scroll-amount` | 既定で有効。`follow_min_visible`（モニタの長さに対する割合） |
| 隙間 | 1 つの値。端は規則 2 の余白（[niri §11](niri-layout.md#11-見た目の規則)） | `gaps_in` と `gaps_out`。左右の端は 25、上下は 20、列の間は 10（[§10](#10-見た目の規則)） |
| struts | ある | ない（モニタの予約とワークスペースルールの `gaps_out` で代わる） |
| 飾り | フォーカスリング、ボーダー、影、タブの表示、挿入の目印 | ボーダー（ほかは Hyprland の共通の飾り） |
| 複数の出力 | ワークスペースが出力に属し、抜き差しで移って戻る（[niri §9](niri-layout.md#9-複数の出力)） | Hyprland のふつうの規則。タイルは自分のモニタにだけ描く（[§8](#8-複数のモニタとワークスペース)） |
| 列ごと移す | ワークスペースへも出力へも | ない |
| 設定の上書き | 出力ごと、名前のワークスペースごとの `layout` | ワークスペースルールの `layout` と `layout_opts.direction` |

### 14.2 niri にあって Hyprland にないもの

- タブの列（Hyprland ではグループで代わる）。
- Overview。
- いつも空のワークスペースを 1 つ置く規則、増減するワークスペース。
- `center-focused-column` の `on-overflow`、`always-center-single-column`。
- アクティブな列からの相対のずれ（アクティブな列が動かない原則）。閉じた後に、元の列とずれへ戻ること。
- 固定の px の幅、ふつうの操作で作業領域より広くする列（Hyprland で 1 を超えるのは、範囲に収めない `colresize all` とルールの幅、フルスクリーンだけ）、`expand-column-to-available-width` の細かい規則。
- 高さの種類（自動の重み、固定、プリセット）、高さを戻す操作。
- `focus-column-first/last/N`、`move-column-to-first/last/index`、ワークスペースや出力への列ごとの移動。
- マウスでの移動の閾値、挿入の目印、端のスクロール、ほかのアプリのドラッグ・アンド・ドロップでの端のスクロール。
- struts、フォーカスリング、影、タブの表示。
- ウィンドウの実際の幅で、隣の列とビューを決め直すこと。
- ばねのアニメーションと、ビュー専用のアニメーションの設定。

### 14.3 Hyprland にあって niri にないもの

- 4 つの向きと、ワークスペースごとの向き。
- ワークスペースごとのレイアウト（同じモニタで dwindle と scrolling を混ぜられる）。
- `fullscreen_on_one_column`。
- `fit all`、`fit toend`、`fit tobeg`、`fit visible`。
- `move ±N`（px でテープを動かす）と、`move +col` でビューを空にすること。
- `inhibit_scroll`。
- `follow_focus`、`follow_min_visible`、フォーカスの理由による細かい分け方。
- `clamped_center`。
- Lua の `hl.get_scrolling_offset`、`hl.set_scrolling_offset`。
- `layout_aware` で、フルスクリーンの受け持ちを選べること（昔からの全画面も選べる）。
- フォーカスを移すときに、ポインタを移すこと（`cursor:no_warps` で切れる）。

## 15. MeguriWM で実現するときの論点

ここでは決めない。前提の文書と言葉（fixture、`MOVE`、`UPDATE`）は [niri の文書の §15](niri-layout.md#15-meguriwm-で実現するときの論点) と同じである。fixture は、MeguriWM が検証に使う試験用のアプリ（`tools/fixture/`）である。Q1〜Q25 は、その節の問いの番号を指す。

### 15.1 既存の問いへの影響

Hyprland に合わせると決めたことで、答えか重みが変わる問いを挙げる。問いの文は変えない。

| 問い | Hyprland に合わせると | 重み |
|---|---|---|
| Q1 ビューの外の列の置き場所 | Hyprland もテープの上の本当の位置に置き、モニタの外を描かないだけである（[§10](#10-見た目の規則)）。問いは同じ。列はふつう作業領域より広くならないので、一部だけ見える列は、多くて始まりの側と終わりの側に 1 本ずつである（例外は [§3.1](#31-列の幅)）。`direction` の縦を作るなら、上の辺でも確かめる（Q32） | 変わらない |
| Q2 隣のディスプレイ | Hyprland も自分のモニタにだけ描く（[§8](#8-複数のモニタとワークスペース)）。問いは同じ | 変わらない |
| Q3 毎フレーム動かせる枚数 | Hyprland のスクロールは、テープのすべてのウィンドウが、それぞれ 800ms の bezier で動く（[§4.5](#45-アニメーション)）。niri のばねより長く、フォーカスを続けて移すと、動きの途中で目標が変わることが多い。ジェスチャーでは、イベントのたびに全部の目標を変え直す | 変わらない |
| Q4 frame をいつ動かすか | 同じ。ジェスチャーの間も、Hyprland は配置し直してアニメーションで追う（[§9.3](#93-タッチパッドのジェスチャー)）。イベントのたびに `MOVE` を送るかが加わる | 変わらない |
| Q5 ばね | Hyprland の既定は bezier で、MeguriWM の今のアニメーションと同じである（[animation.md](../development/animation.md#曲線と長さ)）。ばねが要るのは、利用者の設定がばねを使うときだけになる | 下がる |
| Q6 アプリの最小サイズ | Hyprland のレイアウトも最小の大きさを見ず、実際の幅で置き直さない（[§12](#12-端の場合)）。niri に合わせるための「実際の幅で列を置き直すか」は要らなくなる。重なる問題は、今の dwindle と同じく残る | 下がる |
| Q7 揃えて変えるか | Hyprland にも、レイアウトに共通の配置のトランザクション（最長 50ms）がある（[§4.5](#45-アニメーション)）。揃えて見せる対象は、列の中だけでなく、dwindle を含むすべての配置になる | 変わらない |
| Q10 ワークスペースの形 | Hyprland の scrolling はワークスペースの形を変えない。テープはワークスペースごとである（[§2](#2-全体の形)）。MeguriWM の 1〜10 の番号のワークスペースのままでよいことになる。残るのは、ワークスペースごとのレイアウト（Q34） | 大きく下がる |
| Q11 名前 | PdM が Hyprland に合わせると決めたので、名前は Hyprland の `scrolling.*`（9 個）と `gestures.scrolling.*`（2 個）、layoutmsg の命令になる（[§11](#11-設定キーと既定値)、[§6.1](#61-layoutmsg)）。残るのは、wiki とソースのどちらの動きに合わせるか（Q27）と、どの版か（Q26） | 大きく下がる |
| Q12 フルスクリーン | 作るものは、Hyprland の 2 つの受け持ちになる（[§7](#7-浮動フルスクリーン最大化)）。scrolling の受け持ちでは、覆っている間はモニタ全体（メニューバーの帯を含む）の箱で、覆わなくなればテープの上の位置に戻る。スクロールのたびに「バーなどを隠す、出す」が切り替わる。macOS では、メニューバーと Dock をそのたびにどうするかが加わる | 上がる |
| Q13 アプリの最大化の要求 | 受ける先は、scrolling の最大化の状態（幅 1、覆うと作業領域）になる（[§7.2](#72-フルスクリーンの受け持ち)）。緑のボタン（ネイティブのフルスクリーン）をレイアウトの受け持ちとして受けるかも、同じ問いに入る | 変わらない |
| Q14 作業領域 | Hyprland は、テープも最大化も作業領域（モニタ − 予約 − `gaps_out`）を使い、フルスクリーンだけがモニタ全体を使う。niri の親の領域と struts の区別はない。今の MeguriWM（可視領域 − 隙間）に近い | 下がる |
| Q15 スワイプ | Hyprland は `scroll_move` を、好きな本数のジェスチャーに付ける（[§9.3](#93-タッチパッドのジェスチャー)）。MeguriWM の `hl.gesture` は今は効果がない（[config.md](../development/config.md)）。受け取れるかの問いは同じ。止まる点の選び方は短く、移すのは易しい | 変わらない |
| Q16 ホイールと中ボタン | Hyprland には組み込みがなく、`mouse_up` などのバインドで layoutmsg を呼ぶ。問いは「スクロールのバインドを受けるか」に変わる。MeguriWM は今、スクロールのバインドを外している（[config.md](../development/config.md#キー文字列)） | 下がる |
| Q17 マウスでの移動 | Hyprland の動き（浮かせて運ぶ、中心をポインタに置く、目印なし、端のスクロールなし）は、今の MeguriWM と形が近い（[tiling.md](../development/tiling.md#マウスでの移動)）。違いは 2 つある。Hyprland は、押してすぐ始め（`drag_threshold` 0）、タイルの箱の 0.8489 倍に縮める（[§9.1](#91-マウスでの移動)）。MeguriWM は、3pt 動くまで始めず、ウィンドウの大きさを変えない。scrolling で足すのは、離したときの 30% の規則である。挿入の目印の確かめは要らなくなる | 大きく下がる |
| Q18 マウスに従うフォーカスでスクロールするか | Hyprland の答えは「soft として、`follow_min_visible` の条件で動かす」である（[§4.3](#43-いつ動くか)）。残るのは、モニタの長さと比べること、`abs` の扱いを真似るか（Q27） | 下がる |
| Q19 macOS が動かしたフォーカス | Hyprland は、フォーカスの理由ごとに動かすかを決める。macOS の知らせを、どの理由とみなすかの対応が要る（Q28） | 上がる |
| Q20 最小化などで外れた列 | Hyprland には最小化がない。外れたウィンドウはテープから外れ（列は消える）、戻ると新しいウィンドウと同じく、フォーカスのある列の後ろに入る（[§5](#5-新しいウィンドウの置き方)）。今の MeguriWM の戻し方（最後にフォーカスしたウィンドウの隣）と近い | 下がる |
| Q21 タブの列 | Hyprland の scrolling にはない。MeguriWM にはグループもない（[config.md](../development/config.md#ワークスペースルール)） | ほぼなくなる |
| Q22 Overview | Hyprland にない | ほぼなくなる |
| Q23 フォーカスリング | Hyprland にはボーダーしかない。今のボーダーで足りる | ほぼなくなる |
| Q24 複数のディスプレイ | Hyprland のふつうの規則で、dwindle と同じ問いになる | 変わらない |
| Q25 見直しのきっかけ | Hyprland のきっかけは commit ではなく、フォーカスの変化と、hard な再計算である（[§4.3](#43-いつ動くか)）。MeguriWM の観測とコマンドに対応させやすい。対応は Q28 で決める | 下がる |

Q8（新しいウィンドウの最初の大きさ）と Q9（閉じるアニメーション）は、Hyprland でも同じ問いで、重みも変わらない。

### 15.2 新しい問い

番号は Q25 の続きにした。

**Q26. どの版の Hyprland に合わせるか。**

- Hyprland: `0767f6347` から今のコミットまでの 3 日で、列が 1 つのときの置き方（中央から始まりの端へ。`c819808a4`）と、キーでのリサイズのアニメーション（`12a0e833d`）が変わった（[§1](#1-経緯と選び方)）。
- MeguriWM: 設定と dwindle は `0767f6347` に合わせ、`hl.version()` は `"0.57.0"` を返す（[config.md](../development/config.md)）。
- 問い: scrolling を `0767f6347` に合わせるか、新しい版に合わせるか。その後の変更を、いつ追うか。
- 確かめ方: 実機は要らない。`git log 0767f6347..<版> -- src/layout/algorithm/tiled/scrolling src/managers/input/trackpad/gestures/ScrollMoveGesture.cpp src/layout/target src/layout/space` の差分を読み、動きの違いを表にする。今は 5 コミット（`c819808a4`、`12a0e833d`、`233333aa9`、`8dd811aa2`、`be8e5c09f`）である。

**Q27. wiki とソースが食い違う動き、不具合らしい動きを、どう扱うか。**

- Hyprland: §13 の食い違いと、「不具合らしい」と書いた動きがある。`follow_min_visible` の `abs`（[§4.3](#43-いつ動くか)）、`fit expand` の見せる列（§13 の 12）、`clamped_center` が止めたずれを動かすこと（[§4.2](#42-見せ方の-3-つの方法)）、`left`/`up` の列の中の隙間（[§10](#10-見た目の規則)）、ジェスチャーの合わせない版（[§9.3](#93-タッチパッドのジェスチャー)）、キーでビューの終わりの列を広げられないこと、`movewindow` で列のいちばん上に入らないこと（[§6.2](#62-ふつうの-dispatcher)）、縦と反転の向きでの軸と向きの取り違え（[§12.1](#121-縦と反転の向き)）。
- テストのコメントとコードが食い違う動きもある。ワークスペースを切り替えた後と、浮動のウィンドウを閉じた後のフォーカスは soft なので、`follow_focus` が 1 か 2 なら、soft の条件で動く。テストのコメントは「follow_focus によらず動かない」と書く（`scroll.cpp:2942`、`3034`。[§4.3](#43-いつ動くか)）。テストは `follow_focus = false` で動かしているので、この食い違いを確かめていない。
- 推測の段階のものもある。マウスで落とすときの `windowAt` に、運んでいるウィンドウ自身が当たるおそれ（[§9.1](#91-マウスでの移動)）。
- 問い: ソースどおりにするか、wiki か、意図らしい動きにするか。ソースが後で直ったら追うか。
- 確かめ方: 実機は要らない。`scroll.cpp` が固定している動きを洗い出す。テストの設定は既定と違う（冒頭。`follow_min_visible = 1` など）ので、テストが固定するのはその設定での動きである。テストのある動きは、作者の意図とみなせる（`consume` は、フルスクリーンの解除の確かめに使われている。`scroll.cpp:718`）。テストのない動きは、Hyprland の issue と PR を探す。

**Q28. macOS のフォーカスの変化を、Hyprland のフォーカスの理由のどれとみなすか。**

- Hyprland: テープが動くかは、理由が hard か soft かクリックかで決まる（[§4.3](#43-いつ動くか)）。
- MeguriWM: フォーカスが動く道は、MeguriWM のコマンド、マウスに従うフォーカス、クリック、Cmd-Tab、Dock、アプリが自分で前に出すこと、新しいウィンドウ、閉じた後に macOS が選ぶウィンドウなどである。知らせは数十 ms 遅れて届き、MeguriWM が頼んだものは `focus_asked` で見分ける（[tiling.md](../development/tiling.md#マウスに従うフォーカス)、[workspace.md](../development/workspace.md#フォーカス)）。
- 問い: それぞれを hard、soft、クリックのどれとみなすか。見分けられない知らせ（クリックか、アプリが自分で前に出したか）をどう扱うか。
- 確かめ方: fixture で、フォーカスの道ごとに、届く知らせとその順を記録する。fixture が自分で前に出る場合、MeguriWM が頼んだ場合、fixture のウィンドウを閉じた場合を比べ、知らせだけで区別できるかを見る。Cmd-Tab と Dock のクリックは、利用者に操作してもらう必要がある。

**Q29. ボタンを離したときに、ポインタの下の列をビューに入れるか。**

- Hyprland: `follow_focus = 1` なら、どのボタンでも、離したときに、ポインタの下のフォーカスのあるウィンドウの列を見せる（[§4.3](#43-いつ動くか)。`ScrollingAlgorithm.cpp:646-652`）。列が全部見えていれば動かさない。`follow_focus = 2` なら、離したときも soft として扱う。
- 押したときも、動かないとは限らない。ふつうのウィンドウを押してフォーカスが移ると、理由は `CLICK` で、soft として扱う（`InputManager.cpp:289`、`ScrollingAlgorithm.cpp:683`）。`follow_min_visible`（既定 0.4）を満たし、列が全部は見えていなければ、押しただけでテープが動く。テスト（`scroll.cpp:3753`）で押したときに動かないのは、テストの設定が `follow_min_visible = 1` だからである。
- MeguriWM: マウスのタップが飲み込むのは Option 付きのドラッグだけで、左ボタンの状態は配置の保留に使っている（[tiling.md](../development/tiling.md#再送)）。クリックしたウィンドウへのフォーカスは、押したときに macOS が移す。
- 問い: ボタンの離しをタップで受け、離した時点のフォーカスで列を見せるか。押したときのフォーカスの変化を soft として扱い、押しただけで動くことも真似るか。アプリのドラッグ（テキストの選択など）の最後にビューが動いてよいか。
- 確かめ方: 聞くだけのイベントタップに、左右のボタンの離し（`kCGEventLeftMouseUp`、`kCGEventRightMouseUp`）を加える。fixture の一部だけ見えるウィンドウをクリックし、離しが届く時刻と、フォーカスの知らせが届く時刻の順を記録する。

**Q30. キーでフォーカスを移したとき、ポインタも動かすか。**

- Hyprland: layoutmsg の `focus` と `move ±col`、ジェスチャーの後は、ポインタを新しいウィンドウの中央へ移す。`cursor:no_warps` で止められる（[§9.4](#94-マウスに従うフォーカスとホイール)）。layoutmsg だけではない。ふつうの dispatcher の `movefocus`、`focuswindow`、`movewindow`、`swapwindow`、`follow` ありの `movetoworkspace` も、`warpCursor` でポインタを移す（`src/config/shared/actions/ConfigActions.cpp:71-101` の `switchToWindow`、`383-439`、`449-536`、`538-558`、`560-594`）。
- MeguriWM: ポインタは動かさない（`cursor.no_warps = true` と同じ）。キーでフォーカスを移した後にポインタを少しでも動かすと、ポインタの下のウィンドウにフォーカスが戻る（[tiling.md](../development/tiling.md#既知の課題)）。scrolling では、戻ったフォーカスが soft として、テープを元へ動かすことがある。
- 問い: scrolling で、ポインタを移すか。`cursor.no_warps` を読むか。
- 確かめ方: fixture のウィンドウの上へ `CGWarpMouseCursorPosition` で移し、その後にイベントタップへ移動のイベントが届くか、マウスに従うフォーカスが働くかを記録する。利用者のポインタを動かすので、PdM の許可を得て、利用者のいるときに行う。

**Q31. ビューが空になったとき、何を見せ、キー入力をどこへ渡すか。**

- Hyprland: `move +col` を最後の列で使うと、ビューを空にし、フォーカスを外す。テープが作業領域より短いときは、フォーカスを外すだけである（[§6.1](#61-layoutmsg)）。見せ方 `center` でも、最後の列の先に空きが見える。
- MeguriWM: 空いた所には、デスクトップと、隠れたワークスペースのウィンドウの隅の 1pt が見える。フォーカスを外す方法はまだなく、空のワークスペースでは、フォーカスが隠したウィンドウに残る（[workspace.md](../development/workspace.md#既知の課題)）。
- 問い: `move +col` の「フォーカスを外す」をどう作るか（デスクトップへ移す、今のウィンドウに残す）。作らずに、最後の列で止めるか。
- 確かめ方: 実機は要らない。今のフォーカスの道（`process::focus_window`）に、どのウィンドウにもフォーカスしない要求を足せるかを読む。rift のように Finder のデスクトップへ移す方法を試すなら、fixture で、デスクトップへ移した後のキー入力がどこへ行くかを記録する。

**Q32. 縦の向き（`direction = "down"`、`"up"`）を作るか。**

- Hyprland: 4 つの向きがあり、ワークスペースルールで変えられる（[§2](#2-全体の形)）。
- macOS: WindowServer がウィンドウを右下隅へ動かすと、アプリ（AppKit）は、タイトルバーが画面に入るように、ウィンドウを上へ動かす（fixture のウィンドウが 31pt 上がった例。[workspace.md](../development/workspace.md#アプリが持ち上げる)）。上の辺からはみ出した行は、引き戻されるおそれがある。下の辺には Dock がある。
- Hyprland の縦と反転の向きには、軸と向きの取り違えがある（[§12.1](#121-縦と反転の向き)）。たとえば、`left` と `up` では、layoutmsg の `focus l`、`focus u` とジェスチャーが画面の反対へ動き、縦の向きでは `fit active` などのずれが合わない。
- 問い: 縦の向きを作るか。作るなら、ビューの外の行をどこに置くか（Q1 の縦の版）。縦と反転の向き（`left`、`down`、`up`）を、取り違えも含めてどこまで Hyprland どおりにするか。
- 確かめ方: Q1 の確かめ方を、上と下の辺に広げる。fixture のウィンドウを、上の辺から高さの 50%、90% だけ外へ出した位置へ `MOVE` で置き、0.1〜1 秒後の WindowServer と AppKit の frame を読む。メニューバーを自動で隠す設定と、Dock が下にある設定でも試す。

**Q33. 方向のフォーカスと入れ替えの候補を、何の位置で探すか。**

- Hyprland: `movefocus` と `swapwindow` は、ウィンドウの位置で探し、ビューの外の列のウィンドウも候補にする（[§6.2](#62-ふつうの-dispatcher)。`WindowQuery.cpp:99`）。ビューの外のウィンドウも、テープの上の本当の位置にあるためである。
- MeguriWM: Q1 でビューの外の列を隅に置くと、frame はテープの上の位置を表さない。
- 問い: 候補を、frame ではなく、配置（テープの上の位置）で探すか。
- 確かめ方: 実機は要らない。`meguri-core` の方向の探し方が、何の矩形を使っているかを読む。単体テストで、ビューの外の列へ `focus({ direction = "right" })` が届くことと、隅に置いたウィンドウが候補を乱さないことを確かめる。

**Q34. ワークスペースごとのレイアウトと、切り替えで状態を捨てることを、どこまで合わせるか。**

- Hyprland: `general.layout` とワークスペースルールの `layout` で、ワークスペースごとにレイアウトを選べる。切り替えると、列の幅、高さ、ずれは消える（[§1](#1-経緯と選び方)）。
- MeguriWM: `general.layout` は `dwindle` だけが効き、ワークスペースルールの `layout` と `layout_opts` は効果なしと通知する（[config.md](../development/config.md#設定値)、[config.md](../development/config.md#ワークスペースルール)）。停止と起動で、木の形を保存して戻す（[workspace.md](../development/workspace.md)）。
- 問い: ワークスペースごとのレイアウトを受けるか。切り替えで状態を捨てるのを真似るか。保存と復元に、テープ（列の順と幅、列の中の高さ、ずれ）を入れるか。
- 確かめ方: 実機は要らない。保存の形式に、テープを足せるかを読む。単体テストで、保存して読み直したテープが同じ配置になるかを確かめる。

**Q35. 左右の外側の隙間を、dwindle と違う値にするか。**

- Hyprland: scrolling では、左右の端の隙間が `gaps_out + gaps_in`（既定 25）、上下が `gaps_out`（20）になる（[§10](#10-見た目の規則)）。dwindle はどの辺も `gaps_out` である。
- MeguriWM: dwindle の外側の隙間は、どの辺も 20 である（[tiling.md](../development/tiling.md)）。
- 問い: scrolling で、Hyprland と同じ隙間にするか（同じ設定で、レイアウトを切り替えると左右の端が 5 だけ動く）。`left`/`up` の列の中の隙間の不具合らしい動き（Q27）も真似るか。
- 確かめ方: 実機は要らない。Hyprland のテストの期待値（`scroll.cpp:235` の 174×1036 など。テストの設定は `hyprtester/test.lua:21-45`）を、同じ設定で MeguriWM の単体テストに写し、同じ数になるかを比べる。
