# Scrolling レイアウト設計（Hyprland × Niri 融合）

2026-11-24 作成（設計レビュー反映版）。対象仕様は Hyprland `CScrollingAlgorithm`（`hyprwm/Hyprland` `f3e07684`）および Niri（`niri-wm/niri` `689c1e91`）。

MeguriWM に無限横スクロール型タイリングレイアウト（Scrolling）を導入するための設計をまとめる。Hyprland の設定・Lua API・`layoutmsg` 互換を外殻として維持しつつ、Niri の相対カメラモデル・統一ギャップ式・1 本のカメラ物理バネ・直感的な列操作・トラックパッド 1:1 横スクロールを中核に据え、macOS の WindowServer 制約に対して既存の `SLSTransactionSetWindowGlobalClipShape`（`MG_CAP_CLIP`）・閉形式 `Spring`・`Placer` `Held` / `Sliding` 経路を活かした 3 状態配置モデルで実装する。

- 調査資料: [hyprland-scrolling.md](../research/hyprland-scrolling.md)、[niri-layout.md](../research/niri-layout.md)、[resize-clip-probe.md](../research/resize-clip-probe.md)、[multi-display-probe.md](../research/multi-display-probe.md)、[queries-layouts.md](../research/hyprland-lua-config/queries-layouts.md)
- 関連設計書: [dwindle-vertical-split.md](dwindle-vertical-split.md)、[non-stretch-resize.md](non-stretch-resize.md)、[ipc.md](ipc.md)
- 既存実装: [layout.rs](../../crates/meguri-core/src/layout.rs)、[tiling/mod.rs](../../crates/meguri-core/src/tiling/mod.rs)、[workspace.rs](../../crates/meguri-core/src/workspace.rs)、[session.rs](../../crates/meguri-core/src/session.rs)、[animation.rs](../../crates/meguri-core/src/animation.rs)、[place/mod.rs](../../crates/meguriwm/src/place/mod.rs)、[place/motion.rs](../../crates/meguriwm/src/place/motion.rs)、[place/frame.rs](../../crates/meguriwm/src/place/frame.rs)、[place/clip.rs](../../crates/meguriwm/src/place/clip.rs)、[place/schedule.rs](../../crates/meguriwm/src/place/schedule.rs)、[border/mod.rs](../../crates/meguriwm/src/border/mod.rs)、[payload.m](../../crates/meguri-dock/native/payload.m)、[clip.h](../../crates/meguri-dock/native/clip.h)

---

## 1. 目的・融合方針・スコープ

### 1.1 融合の基本原則

**「入口は Hyprland、中核は Niri、表現は macOS / MeguriWM 最適化」**を基本方針とする。

| 層 | 採用元 | 設計要点 |
|---|---|---|
| 設定・API・コマンド | **Hyprland 互換＋MeguriWM 拡張** | `general.layout = "scrolling"`、`workspace_rule.layout`、`scrolling.*` 9 キー、`gestures.scrolling.*` 2 キー、`window_rule.scrolling_width`、`hl.dsp.layout(...)`、`hl.get/set_scrolling_offset`、`win.layout` / `ws.tiled_layout`。Niri 融合拡張は自動生成の [options.rs](../../crates/meguriwm/src/config/options.rs) を変更せず [value.rs](../../crates/meguriwm/src/config/value.rs#L46-L53) の `MEGURIWM`（`meguriwm.scrolling.*`）へ置く |
| 幾何・カメラ・操作モデル | **Niri 中核** | アクティブ列基準の相対 `view_offset`（左側変化でアクティブ列が動かない不変条件）、Niri 統一式ギャップと `struts`、`on_overflow` 既定カメラワーク、`restore_on_close`（閉鎖時の元列＋カメラ復帰）、列移動と消費／排出の明快な分離、1 本の物理スカラーカメラバネ（pt/s）、実アプリ最小幅への即時追従（`observed_min_width`） |
| 描画・アニメーション・入力 | **macOS / MeguriWM 最適化** | `Placer` の能力フラグ分離（`can_transform` / `can_clip` / `animate`）、自ディスプレイ過半内包不変条件と静止時 Case B 禁止による Space 付け替え・IME 位置ずれ防止、ボーダーの自プロセス AppKit クリップ、`SUPER + 2 本指トラックパッド` 1:1 連続横スクロール＋慣性スナップ |

### 1.2 確定済みの設計決定

1. **水平方向の外側余白（Hyprland Q35）**: **Niri 統一式**を採用する。4 辺すべて `gaps_out`（既定 20pt、`dwindle` と完全一致）、列間・行間は `2 * gaps_in`（既定 10pt）。割合幅 `p` は `(work.w + col_gap) * p - col_gap` で算出し、0.5 列×2 が綺麗に収まる。隣接列を常時少し覗かせる用途は任意設定 `struts`（Phase 2）で実現する。
2. **`window.move({ direction = "left" / "right" })`**: **Niri 寄り**を採用する。1 枚列では列ごと左右移動、複数枚列では指定側へ排出して新列化（上下は列内入替）とし、列への統合・排出は `consume` / `expel` / `consume_or_expel` で明示操作する。
3. **既定のカメラワーク・初期体験**: **最初から Niri 寄りの体験**を既定とする。`focus_fit` は MeguriWM 既定で `on_overflow`、`restore_prev_on_close = true`、`respect_min_width = true`、`center` は先頭列も真に中央配置する（端クランプは `clamped_center` に分離）。ユーザーが Hyprland の `scrolling.focus_fit_method` を明示設定した場合はそちらを優先する。
4. **スクロール方向と末尾挙動**: **まずは `direction = "right"` のみ実装**する（内部数式は将来の `left` / `up` / `down` へ展開しやすい軸分離構造を維持）。末尾列での `move +col` は空ビュー化せず（macOS は無フォーカス状態を作れないため）、末尾で停止または `wrap_focus` に従い折り返す。
5. **トラックパッド横スクロール最優先**: **`SUPER + 2 本指トラックパッド連続横スワイプ`**（144Hz 1:1 追従＋離上時の慣性予測＋1D カメラ `Spring` グリッドスナップ）と **`SUPER + マウスホイール`**（列送り）を Phase 1b としてコア直後に実装する。
6. **アニメーション OFF 時の縮退と Hyprland 細部互換（レビュー反映決定）**:
   - `Placer` の能力フラグを `can_transform` / `can_clip` / `animate` に分離し、**`animations.enabled = false` でも Dock がクリップ対応なら `GlobalClip` を効かせる**。
   - `inhibit_scroll` は `0` / `false` / `off`（解除）・`1` / `true` / `on`（有効）・省略／`toggle`（トグル）を受理、`promote` は 1 枚列では no-op、`expel` は Niri 寄り（指定側へ排出・幅継承）として Hyprland との意図的差異表（§2.8）に明記する。

### 1.3 用語の厳密な定義

本設計書ではディスプレイ座標系の 3 種類の矩形を明確に区別する。

| 用語 | 定義 | 主な用途 |
|---|---|---|
| **`bounds`** | ディスプレイ全体の論理矩形（`Display::bounds`） | ディスプレイ境界の可視／見切れ判定、隣接ディスプレイ辺の判定、`GlobalClip` の切断矩形 |
| **`area`** | メニューバー・Dock・IPC `MonitorReserve` 控除後のディスプレイ有効領域（`Tiling::surfaces` が渡す矩形） | タイル配置・`gaps_out` 控除の基準 |
| **`work`** | `area` から `gaps_out`（4 辺）および水平 `struts`（左右）を控除したテープ作業領域 | 列幅計算、カメラ整列（`Fit` / `Center` / `OnOverflow`）、`visible_ratio` 判定 |

### 1.4 段階的スコープと非目標

| Phase | 内容 | 完了条件 |
|---|---|---|
| **Phase 0（実装前検証）** | 実機プローブ 4 件（§6）: 画面端はみ出し `MOVE` と Space 付け替え（隣接あり／なし × Separate Spaces on/off）、`GlobalClip` 外クリック透過＋退避窓 transform 引出し＋transform 窓のメニュー／クリック、`ScrollWheel` tap（修飾キー離上継続・軸ロック・ナチュラル方向）＋クリック／フォーカス順序、30〜60 窓 144Hz 性能＆`animations=false`/`--no-clip` 確認 | 3 状態配置の境界値・Trackpad 引出し方式・性能余裕度が実機確定 |
| **Phase 1a（コア実装）** | `meguri-core::scrolling`、`CameraSpring`（1D 物理バネ）、`WorkspaceLayout` 抽象、`parked` 分離＆終了時 `unparked` 対応、`Placer` 能力分離＋3 状態配置＋Display `GlobalClip`＋AppKit ボーダークリップ、設定・ルール・`layoutmsg`・`hl.get/set_scrolling_offset`・IPC・stdin・セッション v4・即時 `observed_min_width` | `dwindle` 全既存テスト維持＋Scrolling 単体/結合/E2E 全通過 |
| **Phase 1b（トラックパッド & ホイール）** | `meguri-sys` scroll tap（ディスプレイ矩形照合・軸ロック・修飾離上継続 swallow）、`Follow::Scroll` 144Hz 追従、回帰速度推定＋慣性予測＋1D カメラ `Spring` グリッドスナップ、`SUPER + ホイール` 列送り | トラックパッド横スワイプで 1:1 追従→滑らかスナップ・フォーカス追従が実機動作 |
| **Phase 2（UX 磨き込み）** | 左右 `struts`、Core Animation `insert-hint`、ドラッグ端オートスクロール、レイアウト認識最大化／フルスクリーン、`centervisible`・`rowresize` 等 | 日常運用での編集・ドラッグ・覗き見体験の完成 |
| **Phase 3（将来拡張）** | 3 本指独立ジェスチャ（`hl.gesture`）、`direction = left / up / down`、タブ列（`tabbed`）、俯瞰 Overview モード | 本設計書の拡張点に沿って追加可能 |

**非目標（本設計のスコープ外）**:
- 末尾列の先にある「空ビュー」（macOS では管理ウィンドウを全非フォーカスにする操作が不安定なため）。
- `master` / `monocle` レイアウトの実装（引き続き `UnsupportedLayoutMsg::OtherLayout` 扱い）。
- macOS アプリや Space 管理と衝突する極端な画面外座標への常駐配置。
- Niri の複数ワークスペース縦連結スクロール（MeguriWM のワークスペース切替・特殊ワークスペース機構をそのまま活かす）。

---

## 2. Hyprland・Niri 仕様の融合設計（挙動仕様）

### 2.1 隙間・作業領域・`struts`（Niri 統一式）

`area`、ワークスペースの `gaps`、`struts`（Phase 2、既定 `0.0`）から `work` を定義する。

```text
work.x = area.x + gaps.outer.left + struts.left
work.y = area.y + gaps.outer.top
work.w = (area.w - gaps.outer.left - gaps.outer.right - struts.left - struts.right).max(1.0)
work.h = (area.h - gaps.outer.top - gaps.outer.bottom).max(1.0)

col_gap = gaps.inner.left + gaps.inner.right   // 既定 5 + 5 = 10pt
row_gap = gaps.inner.top  + gaps.inner.bottom  // 既定 5 + 5 = 10pt
```

- **外周 4 辺**: `struts = 0` のとき左右端・上下端のすべてが `gaps_out` となり、`dwindle` と完全に一致する。
- **`struts`（Phase 2）**: `struts.left` / `struts.right` を正値にすると `work` が内側へ縮み、左右の `struts` 帯に隣列が常時覗く。クリップ境界は `bounds` であり `work` ではないため、覗き見部分が自然に描画される。
- **列幅の解決**:
  - `ColumnWidth::Proportion(p)`: `((work.w + col_gap) * p - col_gap).max(MIN_COL_PX)`
    - 検算: `work.w = 1400, col_gap = 10, p = 0.5` → `695`。2 列合計 `695 + 10 + 695 = 1400 == work.w`。`p = 1.0` → `1400 == work.w`。
  - `ColumnWidth::Fixed(px)`: `px.max(MIN_COL_PX)`（`work.w` より大きい固定幅も許容。表示時は左揃え）。
  - `ColumnWidth::Maximized`（`maximized_restore.is_some()`）: `work.w`。
  - 下限定数: `MIN_COL_RATIO = 0.05`、`MIN_COL_PX = 100.0`（`reserve::MIN_WIDTH` 整合）。
  - **実アプリ最小幅の反映（§2.4）**: `respect_min_width = true`（既定）のとき、列内全タイルの `observed_min_width` の最大値 `req_min` を取り、`effective_width = resolved_width.max(req_min)` とする。
- **列内の縦方向高さ**:
  - 列に `m` 枚のタイルがあるとき、`avail_h = (work.h - row_gap * (m - 1) as f64).max(1.0)`。
  - 各タイル `j` は `height_weight: f64`（初期値 `1.0`、下限 `0.05`）を持ち、`h_j = avail_h * (w_j / sum_w)`（末尾タイルで丸め誤差吸収）。列が 1 枚に戻ったら `height_weight = 1.0` に正規化する（Niri §3 準拠）。
- **ボーダー控除**: 既存の `push_tiles`（[tiling/mod.rs](../../crates/meguri-core/src/tiling/mod.rs#L396-L401)）と同じく、算出した各タイルの論理矩形から 4 辺を `self.settings.border` だけ内側へ控除して最終フレームを得る。`gaps_out < border_size` で `Visible` ウィンドウのボーダーが `bounds` 外へはみ出す場合も、§3.3 の AppKit ボーダークリップにより `bounds` 内で安全に切断される。

### 2.2 相対カメラモデルと不変条件（Niri 中核）

テープ上の各列 `i`（`0..cols.len()`）の左端座標 `col_x(i)` と総幅 `total_w` を定義する。

```text
col_x(0)   = 0.0
col_x(i+1) = col_x(i) + effective_width(i) + col_gap
total_w    = cols.is_empty() ? 0.0 : col_x(n-1) + effective_width(n-1)
```

スクロールカメラの状態はアクティブ列基準の相対オフセットで保持する（符号規約は Niri と同一）。

```text
camera_x    = col_x(active_col) + view_offset
screen_x(i) = work.x + col_x(i) - camera_x
            = work.x + (col_x(i) - col_x(active_col)) - view_offset
```

- `view_offset == 0.0`: アクティブ列の左端が `work.x` に一致（左揃え）。
- `view_offset == -(work.w - active_w) / 2.0`（負値）: アクティブ列が `work` の水平中央。
- `view_offset == active_w - work.w`（負値）: アクティブ列の右端が `work.x + work.w` に一致（右揃え）。
- **不変条件（Niri 原則 2）**: `active_col` より左にある列が開く・閉じる・リサイズされても、`active_col` インデックスだけを追従させ `view_offset` を変えない。するとアクティブ列および右側の列の画面上 X 座標は一切動かない。
- **アクティブ列切替時のアンカー変換**: `active_col` を `old` から `new` へ移す際、まずカメラ位置を保ったまま基準を付け替える:
  ```text
  view_offset_anchored = view_offset + (col_x(old) - col_x(new))
  ```
  その上で §2.3 のカメラワーク規則により新しい目標 `view_offset` を計算する。
- **作業領域変更・モニタ移動・抜き差し時の再整列（`area_changed`）**:
  - ワークスペースが紐づくディスプレイの `work.w` が前回配置時の `last_work_w` から変化した場合（モニタ解像度変更・予約領域変更・別モニタへの移動・抜き差し復帰）:
    - macOS のディスプレイ構成遷移中（[multi-display-probe.md](../research/multi-display-probe.md) の約 1.6 秒の安定待ち中）はカメラ再計算を遅延し、構成確定後に 1 回だけ `area_changed(old_w, new_w, cfg)` を適用する。
    - `area_changed`: `Proportion` 列幅は新 `work.w` から再解決し、`Fixed` 列幅はそのまま維持する。`view_offset` は `view_offset * (new_w / old_w)` を初期値として `Fit`（1 列単独時は 1 列単独規則）で `active_col` が画面内へ収まるよう再整列する。
- **`inhibit_scroll` の扱い**: `inhibit_scroll == true` のとき、フォーカス変更・挿入・削除に伴う自動カメラ計算（`clamped_center` のクランプ含む）をすべて抑止し、`view_offset_anchored` のみ更新する（Hyprland §12.4 バグ修正）。明示操作（`center` / `fit_into_view` / `move ±N` / トラックパッドスワイプ）は有効とする。
- **特殊ワークスペース優先**: フォーカス中モニタに特殊ワークスペースが開いている場合、`hl.get/set_scrolling_offset`・`layoutmsg`・トラックパッドスワイプは（それが Scrolling であれば）特殊ワークスペースのテープを対象とする（Hyprland 準拠）。

### 2.3 カメラワーク（`FocusFitMethod`）と 1 列単独時の挙動

#### 1 列単独時の特例

`cols.len() == 1` のとき:
1. `fullscreen_on_one_column == true`（Hyprland 既定 `true`）: 実効幅を一時的に `work.w` とみなし（保存 `ColumnWidth` は保持）、`view_offset = 0.0`。2 列目が開いた瞬間に元の `ColumnWidth` に戻る。
2. `fullscreen_on_one_column == false` かつ `center_single_column == true`: `view_offset = -(work.w - w) / 2.0`。
3. `fullscreen_on_one_column == false` かつ `center_single_column == false`: `view_offset = 0.0`。

#### 2 列以上での `FocusFitMethod`

作業領域より広い列（`w >= work.w`）はどのモードでも `view_offset = 0.0`（左揃え）とする。それ以外（`w < work.w`）は次の 4 モードに従う。

| モード | 設定値 | `view_offset` 決定規則 |
|---|---|---|
| **`OnOverflow`**（MeguriWM 既定） | `meguriwm.scrolling.focus_fit = "on_overflow"` | ① `target` 全体が現在の `[camera_x, camera_x + work.w]` 内に完全収容されていればカメラ不動（`view_offset_anchored`）。② 収まっておらず `from_col = Some(prev)` が与えられたとき、移動元側の隣接列 `neighbor`（`prev < target` なら `target - 1`、`prev > target` なら `target + 1`、Niri 実ソース `scrolling.rs:679-707` / [niri-layout.md](../research/niri-layout.md#L136) 準拠）を取り、`w + effective_width(neighbor) + col_gap <= work.w` なら `Fit`（最小移動で端揃え）、収まらなければ `Center`。③ `from_col = None`（削除フォールバック等）のときは `Fit`（収まらなければ最小移動） |
| **`Fit`** | `scrolling.focus_fit_method = "fit"` (`1`) | ① `target` が現在の表示範囲内に完全収容されていればカメラ不動。② 左にはみ出していれば左揃え（`0.0`）、右にはみ出していれば右揃え（`w - work.w`） |
| **`Center`** | `scrolling.focus_fit_method = "center"` (`0`) | 常に `-(work.w - w) / 2.0`（先頭列・末尾列でも真の中央、`camera_x < 0` 許容） |
| **`ClampedCenter`** | `scrolling.focus_fit_method = "clamped_center"` (`2`) | `ideal = col_x(target) - (work.w - w) / 2.0`。`total_w > work.w` なら `ideal.clamp(0.0, total_w - work.w)`、`total_w <= work.w` なら `0.0` とし、`view_offset = clamped - col_x(target)` |

- **各操作における `from_col` の定義**:
  - フォーカス移動（`focus l/r/first/last/col N`, `window.focus`）: `from_col = Some(old_active_col)`。
  - 新規列挿入（`old_active_col + 1` へ挿入してアクティブ化）: `from_col = Some(old_active_col)`（元列と新列が 2 列で収まるなら並べて `Fit`、溢れるなら新列を `Center`）。
  - アクティブ列削除後のフォールバック（`restore_on_close` 不発時）: `from_col = None`（`Fit` で最小移動し不要な画面飛びを防ぐ）。
- **設定優先順位（Hyprland 互換 × Niri 既定）**:
  1. `store.is_set("meguriwm.scrolling.focus_fit")` が `true` → その値。
  2. それ以外で `store.is_set("scrolling.focus_fit_method")` が `true` → Hyprland の値（`0=Center`, `1=Fit`, `2=ClampedCenter`）。
  3. どちらも未指定 → **`FocusFitMethod::OnOverflow`**。

### 2.4 ウィンドウ挿入・削除・`away` 復帰・`restore_on_close`・最小幅耐性

#### 挿入規則

1. 新規タイルウィンドウは、常に **アクティブ列のすぐ右（`active_col + 1`）に新しい 1 枚列として挿入** する（空ワークスペースでは index `0`）。
2. 列幅の決定優先順:
   - ウィンドウルール `scrolling_width` 一致時 → `ColumnWidth::Proportion(w.clamp(MIN_COL_RATIO, 1.0))`（Hyprland はクランプしないが、MeguriWM は配置破綻防止のため `MIN_COL_RATIO..=1.0` に丸める、§2.8 に明記）。
   - それ以外 → `scrolling.column_width`（既定 `0.5`）。
3. **`restore_on_close` の記録と忘却条件**:
   - `restore_prev_on_close == true`（既定）かつ空でないワークスペースで、アクティブ列のすぐ右に新規列を挿入してアクティブにしたとき、`restore_on_close = Some(RestorePrev { prev_col: old_active, prev_view_offset: old_view_offset })` を記録する。
   - **忘却条件（全網羅）**: 次のいずれかが起きたら即座に `restore_on_close = None` とする。
     1. 別の列へフォーカスを移した（キーボード・マウス・IPC・外部フォーカス）。
     2. `active_col` より左の列が挿入または削除された。
     3. 手動でカメラを動かした（`move ±N`、トラックパッドスワイプ、`hl.set_scrolling_offset`）。
     4. 列構成を変更する操作を行った（`swapcol`、`movecol`、`consume`、`expel`、`consume_or_expel`、ドラッグ移動）。
   - ※ 例外: 1 枚列を `consume_or_expel left` で左隣列へ合流したときは、`restore_on_close` を参照して元列のカメラ位置を復元した直後にクリアする（Niri §4.3 準拠）。

#### 削除規則とフォーカス復帰

- **列に他タイルが残る場合**: 列内の次タイル（なければ前タイル）を列内アクティブとし、残り 1 枚になったら `height_weight = 1.0` に正規化。カメラ不動。
- **列が空になり列ごと削除する場合**:
  - 非アクティブ列の削除: `idx < active_col` なら `active_col -= 1`、`view_offset` 不変、`restore_on_close = None`。`idx > active_col` なら `active_col`・`view_offset` とも不変。
  - アクティブ列の削除:
    - `restore_on_close = Some(r)` かつ `r.prev_col < new_len` なら `active_col = r.prev_col`, `view_offset = r.prev_view_offset` へ復元し、元列幅変化時のみ `Fit` 補正。
    - それ以外は右隣（同じ `active_col`）または新末尾（`new_len - 1`）へ移し、`from_col = None` で `Fit` 補正。残り 0 列なら `active_col = 0, view_offset = 0.0`。

#### 最小化・`Cmd+H`・別 Space（`is_away`）の列位置記憶

ウィンドウが最小化・アプリ非表示（`Cmd+H`）・別 macOS Space 移動で `away` になったとき、単純削除すると復帰時に毎回 `active_col + 1` へ押し出され列構造が壊れる（Niri Q20）。そこで `Scrolling` に `away_slots: BTreeMap<WindowId, AwaySlot>`（`col_anchor: Option<WindowId>`（同列の生存兄弟）, `col_idx: usize`, `tile_idx: usize`, `width: ColumnWidth`, `height_weight: f64`）を保持する。
- `away` 突入時: 元の位置情報を `away_slots` に退避してから列から抜く（列が空になれば列も縮退）。
- 復帰時: `away_slots.remove(&id)` が存在すれば、まず `col_anchor` が属する列があればそこへ `tile_idx` 位置に再合流、なければ `col_idx.min(cols.len())` 位置に保存 `width` で列を再作成して戻す。ウィンドウが完全に閉じられたとき（`world` から消滅）に `away_slots` から掃除する。

#### 実アプリ最小幅への即時追従（`observed_min_width`）

macOS アプリは事前の厳密な最小サイズ契約を持たないため、2 段構えで列同士の重なりを即座に解消する。

1. **事前取得（`AXMinimumSize`）**: ウィンドウ発見時に Accessibility 属性 `AXMinimumSize`（取得可能なアプリ）を読み取り、初期の `observed_min_width` へ設定する（初回から重なりゼロ）。
2. **初回 AX リサイズ応答での即時検出**: `Placer::schedule` ではなく、AX リサイズ応答ハンドラ（[place/mod.rs](../../crates/meguriwm/src/place/mod.rs) の `Reply::Resized` 処理）で **1 回目の応答到着時（通常 5〜30ms、従来の `GaveUp` 1.5 秒を待たない）** に次を検査する:
   - そのリサイズが `Placer` から発出した縮小要求（`requested_w < before_w`）であり、かつドラッグ中でもアプリ自発リサイズでもないこと。
   - 応答後の実測幅 `actual_w > requested_w + 2.0` であること。
   - 条件を満たせば即座に `Tiling::report_min_width(id, actual_w + 2.0 * border)` を呼び、`ScrollTile.observed_min_width` を更新して `Effect::Relayout` を発火させる。
3. **リセット規則**: 記録された `observed_min_width` は、ユーザーが明示的に `colresize` / `fit` で現在幅より狭い幅を指示したときに 1 回だけクリアして狭い幅を試し直す（再拒否されたら再度記録）。
4. **永続化**: `observed_min_width` はセッション v4 には保存しない（アプリ側の状態変化で古い最小幅が固着するのを防ぎ、`AXMinimumSize` と初回応答で再学習する）。`meguriwm.scrolling.respect_min_width = false` で無効化可能。

### 2.5 フォーカス追従（Hard / Soft / Click 3 段階）とクリック識別

外部要因やホバーでフォーカスが移ったときのスクロール追従を 3 段階で定義する。

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusTrigger {
    /// キーバインド・layoutmsg・IPC・新規ウィンドウ・Cmd+Tab/Dock/focuswindow による選択
    Hard,
    /// focus_follows_mouse（ポインタ移動によるホバーフォーカス）
    Soft,
    /// 見切れウィンドウ上の非ドラッグクリック離上
    Click,
}
```

ウィンドウ `w` の論理水平区間 `[wl, wr]`（幅 `ww = wr - wl`）に対する可視率（**作業領域 `work` 内でのウィンドウ自身の幅比**）:

```text
visible_w     = (wr.min(work.right()) - wl.max(work.left())).max(0.0)
visible_ratio = if ww > 0.0 { visible_w / ww } else { 1.0 }
```

| `FocusTrigger` | `scrolling.follow_focus`（`<=0`: Off, `1`: Conditional, `>=2`: Always） | 挙動 |
|---|---|---|
| **`Hard`** | 常に追従（`inhibit_scroll` 除く） | `active_col` を更新し、`FocusFitMethod` でカメラを動かす。非表示ワークスペースの Offscreen ウィンドウへ `Cmd+Tab` / `focuswindow` で移る場合は、**ワークスペース切替スライドを開始する前にカメラ位置を確定**し、目標ウィンドウが画面内に収まった状態でスライドインさせる（※ `follow_focus = 0` でも `Cmd+Tab` で追従するのは Hyprland との意図的差異、§2.8 に明記） |
| **`Soft`**（FFM） | `<= 0`（Off） | カメラ不動（`active_col` のみアンカー変換して更新） |
| **`Soft`**（FFM） | `1`（既定・Conditional） | `visible_ratio >= scrolling.follow_min_visible`（既定 `0.4`）のときのみ `Fit` で画面内へ収める |
| **`Soft`**（FFM） | `>= 2`（Always） | `visible_ratio > 0.0` なら常に追従 |
| **`Click`** | `<= 0` でも有効（`inhibit_scroll` 除く） | 非ドラッグの `LeftMouseUp` で確定した見切れウィンドウを `FocusFitMethod` で画面内へ収める |

- **外部フォーカス（Hard）とクリック（Click）の識別ロジック**:
  - macOS は `LeftMouseDown` 時点で即座にフォーカスを移すため、`Tiler` には先に `AXFocusedWindowChanged` が届く。
  - **保留規則**: `LeftMouseDown` を検知してから `LeftMouseUp` までの間（`pointer_down_at: Option<Point>` が `Some` の間）、`Peeking` 状態のウィンドウに対する `AXFocusedWindowChanged` は `active_col` のアンカー変換のみ行い、**スクロール発火を `pending_click_scroll: Option<WindowId>` へ保留**する。
  - **`LeftMouseUp` 到着時**: 移動距離が既存の `DRAG_SLOP`（`3.0pt`、[meguri-sys/src/input.rs](../../crates/meguri-sys/src/input.rs#L205)）以下であれば `FocusTrigger::Click` として保留中ウィンドウへスクロールを実行する。`> DRAG_SLOP` であればドラッグとみなし保留を破棄する（ドラッグ中に画面が勝手に飛ぶ事故を防ぐ）。
  - `Offscreen` ウィンドウへの `AXFocusedWindowChanged`（`Cmd+Tab` や Dock クリック等）はマウスで直接押せないため保留せず即座に `FocusTrigger::Hard` としてスクロール復帰させる。
- **カメラアニメーション中の FFM 抑止**:
  - 既存の FFM（[tiler/pointer.rs](../../crates/meguriwm/src/core/tiler/pointer.rs#L32-L49)）はポインタ移動イベント到着時に走る。スクロール中にユーザーがわずかに指を動かすと通過中の別列へフォーカスが奪われるため、`Tiler` は `camera_animating()` が `true` の間（および着地後 100ms のクールダウン中）`Hover` による FFM フォーカス発行を抑止する。

### 2.6 操作体系（`layoutmsg`・通常 dispatcher・ドラッグ）

#### A. `layoutmsg`（`hl.dsp.layout(...)` / IPC `"layout"` / stdin `layoutmsg`）

| コマンド | 引数 | 挙動（`direction = "right"`） | 由来 |
|---|---|---|---|
| `focus` | `l` / `r` / `u` / `d` / `first` / `last` / `begin` / `end` / `col <N>` | 列間（左右・先頭・末尾・1-based N 列目）または列内（上下）のフォーカス移動。**パース順は完全語（`first`/`last`/`begin`/`end`/`col`）を先頭 1 文字（`l`/`r`/`u`/`d`）より先に照合**し、`focus last` が `l`（左）に誤爆しないようにする。左右端は `scrolling.wrap_focus` に従う | Hyprland + Niri |
| `move` | `+col` / `-col` / `<±px>` / `<±ratio>w` | `+col` / `-col`: 次・前の列へ送りフォーカス更新（末尾は空ビュー化せず停止、または `wrap_focus` で折り返し）。`<±px>`: 論理 px だけテープを移動（Hyprland 符号規約に準拠: **`+N` はテープを右へ寄せる＝カメラ `camera_x` を `-N`、`-N` はテープを左へ送る＝カメラ `camera_x` を `+N`**）。`<±ratio>w`: 接尾辞 `w` 付きで `work.w * ratio` 移動（Hyprland の `move 1`（1px）との衝突を完全回避） | Hyprland（`w` 拡張） |
| `colresize` | `<ratio>` / `±<delta>` / `+conf` / `-conf` / `<N>px` / `±<N>px` / `all <val>` | アクティブ列（`all` 時は全列）の幅を変更。`+conf` / `-conf` は `scrolling.explicit_column_widths` を昇順／降順巡回。変更後に `Fit` でアクティブ列を収める | Hyprland + Niri |
| `togglemax` | （なし） | アクティブ列を `work.w` ⇔ 変更前 `ColumnWidth` でトグル | Niri |
| `fit` | `active` / `all` / `toend` / `tobeg` / `visible` / `expand` | `active`: アクティブ列を `work.w` へ。`all`: 全列を均等幅へ（`MIN_COL_PX` 下限）。`toend` / `tobeg`: アクティブ列〜末尾／先頭を画面へ。`visible`: 可視列群を画面へ。`expand`: **Niri 安全版**（残余空き領域のみ拡張し隣列を押し潰さない） | Hyprland + Niri |
| `swapcol` | `l` / `r` | アクティブ列と左／右隣列を入替（端は `scrolling.wrap_swapcol`） | Hyprland |
| `movecol` | `l` / `r` / `first` / `last` / `<N>` | アクティブ列を指定位置へ移動（`l`/`r` は端停止） | Niri |
| `movecoltoworkspace` | `<ws> [silent]` | アクティブ列の全ウィンドウを一括で指定ワークスペースへ移動（列幅・高さ比維持） | Niri |
| `movecoltomonitor` | `<mon> [silent]` | アクティブ列の全ウィンドウを一括で指定モニタの表示中ワークスペースへ移動 | Niri |
| `promote` | （なし） | 複数枚列からアクティブウィンドウを切り離し、右隣に新しい 1 枚列として昇格（1 枚列では no-op、§2.8） | Hyprland（一部差異） |
| `expel` | `[l\|r]`（既定 `r`） | 複数枚列からアクティブウィンドウを指定側へ排出し、元の列幅を継承する新列を作成（1 枚列は no-op、§2.8） | Niri 寄り |
| `consume` | `[l\|r]`（既定 `r`） | 指定側の隣列の先頭ウィンドウを現在の列の末尾へ取り込む（フォーカス維持） | Hyprland + Niri |
| `consume_or_expel` | `l` / `r` / `prev` / `next` | 2 枚以上の列なら指定側へ排出（新列作成）、1 枚列なら指定側の隣列の末尾へ合流（`l`/`prev` = 左、`r`/`next` = 右） | Niri + Hyprland |
| `center` | （なし） | アクティブ列を `work` の水平中央へ移動（`inhibit_scroll` 上書き） | Hyprland + Niri |
| `centervisible` | （なし） | 現在完全に見えている列群のまとまりを `work` の水平中央へ配置（Phase 2） | Niri |
| `fit_into_view` | （なし） | アクティブ列を `Fit` で画面内へ収める（`inhibit_scroll` 上書き） | Hyprland |
| `inhibit_scroll` | `[toggle\|on\|off\|1\|0\|true\|false]` | 自動スクロール抑止切替。省略/`toggle` で反転、`0`/`false`/`off` で解除、`1`/`true`/`on` で有効化 | Hyprland + 拡張 |
| `rowresize` | `<±delta>` / `+conf` / `-conf` | 複数枚列でアクティブウィンドウの高さ比率を変更（Phase 2） | Niri |
| `resetheight` | （なし） | アクティブ列の全タイルの `height_weight` を `1.0` に戻す | Niri |

- **対象ワークスペースの解決（浮動窓・空画面時）**: `layoutmsg` 実行時、対象ウィンドウが浮動中またはフォーカス中ウィンドウがない場合でも、`Command::Layout(LayoutCommand::Scrolling(_))` はフォーカス中モニタのアクティブワークスペース（特殊ワークスペースが開いていればそちら優先）を対象としてカメラ操作（`move`, `focus`, `center`, `fit_into_view`, `inhibit_scroll` 等）を実行できる。

#### B. 既存 dispatcher の Scrolling 挙動

| 既存 dispatcher | Scrolling ワークスペースでの挙動 |
|---|---|
| `window.focus({ direction })` | `Left`/`Right`: 隣列の前回アクティブウィンドウへ（端は `binds.window_direction_monitor_fallback` → `scrolling.wrap_focus`）。`Up`/`Down`: 列内上下移動（端は上下モニタへフォールバック）。カメラ変化時は `Effect::FocusAndRelayout` を返す（§4.2） |
| `window.move({ direction })` | **Niri 寄り（確定方針 2）**: `Left`/`Right` は 1 枚列なら列ごと左／右隣と入替（端は隣接モニタへ移出）、複数枚列なら指定側へ排出して新列化（元列幅継承）。`Up`/`Down` は列内入替（端は隣接モニタへ移出） |
| `window.swap({ direction })` | `Left`/`Right`: アクティブウィンドウと隣列のアクティブウィンドウを入替（双方 1 枚列なら `swapcol` と同値）。`Up`/`Down`: 列内入替 |
| `window.resize({ x, y })` | `x`: アクティブ列の幅を `x` pt 増減（右端超過してもクランプせず拡大し `Fit` で追従）。`y`: 複数枚列の `height_weight` 増減 |
| `window.float` / `window.pin` | 既存フローティング層へ移動・復帰（復帰時はアクティブ列の右に新列挿入） |
| `window.move_to_workspace` | 移動先が Scrolling なら移動先アクティブ列の右に新列挿入、Dwindle なら既存 `Dwindle::insert` |

#### C. マウスドラッグ操作

- **ドラッグ移動（`SUPER + 左ドラッグ`）**:
  - 持ち上げ時に列から一時的に抜き（`lifted` へテープ形状も保存）、カーソルに追従させる（既存 `Follow::Move`）。
  - 落とし先判定（**30% ルール**）: ドロップ座標 `p` が既存列の水平範囲内なら、左 30% → 左に新列、右 30% → 右に新列、中央 40% → 同列内へ取り込み（`p.y` でスロット決定）。列群外なら先頭／末尾に新列挿入。
  - **Phase 2**: Core Animation `insert-hint` オーバーレイ＆画面端 48pt 滞留時のオートスクロール。
- **ドラッグリサイズ（`SUPER + 右ドラッグ`）**:
  - **右辺**: 列幅を増減（左端固定、`view_offset` 不変）。
  - **左辺**: 列幅を増減しつつ右端固定のため `view_offset -= delta_w` を同時補正。
  - **上辺／下辺**: 列内上下隣接境界の 2 タイルの `height_weight` を調整。

### 2.7 トラックパッド横スクロール & マウスホイール（Phase 1b）

macOS の 3 本指 Mission Control / Space 切替と競合せず Niri 並みの物理感を実現するため、**`SUPER`（`meguriwm.super` に追従）＋ 2 本指トラックパッド連続横スワイプ**を第一級入力とする。

#### 連続トラックパッドスワイプのライフサイクル

1. **ディスプレイ判定＆軸ロック**:
   - `CGEventTap` コールバック内で、イベント座標 `location` が「現在 Scrolling レイアウトを表示中のディスプレイ `bounds` 矩形スナップショット（lock-free atomic）」内にあるかを確認する。**Dwindle ディスプレイ上の `SUPER + スクロール` は一切飲み込まず素通しする**。
   - `Began` 後の最初の数イベント（移動量合計 `>= 10pt` または 3 イベント）で `|sum_dx|` と `|sum_dy|` を比較し、縦成分が大きい（`|sum_dy| > |sum_dx|`）場合は縦スクロールとみなしてロック解除しアプリへ素通しする。横成分が大きければ横スクロールへロックして swallow する。
2. **修飾キー離上時の安全な継続 swallow**:
   - スワイプ開始時点で `SUPER` が押されていて横ロックが成立した場合、**途中でユーザーが `SUPER` を離しても、OS の `ScrollPhase::Ended/Cancelled` および続く `MomentumPhase::End`（または `Ended` 後 150ms 無イベントタイムアウト）まで同一ジェスチャの全イベントを飲み込み続ける**。これにより、指を離す直前に修飾キーを緩めた瞬間に残余モメンタムがアプリへ漏れて誤スクロールする事故を完全に防ぐ。
3. **1:1 追従（`Changed`）**:
   - `kCGScrollWheelEventPointDeltaAxis2` は既に macOS のシステム設定「ナチュラルスクロール」を反映した値であるため、既定では二重反転せずそのまま使う（`dx = -delta_x * trackpad_scroll_speed * (trackpad_invert ? -1.0 : 1.0)`、正確な符号は Phase 0 Probe 3 で実機確認）。
   - テープ両端（`camera_x < 0` または `camera_x > max_camera`）超過分はラバーバンド減衰 `overshoot * 0.35` を適用する。
   - スワイプ中は `Placer` が `Follow::Scroll` モードで 144Hz 追従し、`saver.update`（セッション直列化）を抑止する。
4. **速度推定と 1D カメラ `Spring` グリッドスナップ（`Ended` / `Cancelled`）**:
   - **ロバストな速度推定**: macOS は `Ended` 時に `delta = 0` のイベントを送るため、最後の `Ended` イベントを除外し、直近 60ms ウィンドウ内の `Changed` サンプル列 `(t_i, camera_x_i)` に対する**最小二乗線形回帰の傾き**から物理初速 `vx_px_per_sec`（pt/s）を算出する（サンプル < 2 件なら `0.0`）。
   - **慣性予測**: `projected_x = current_camera_x + vx_px_per_sec * DECEL_TIME`（`DECEL_TIME = 0.14s`）。
   - **グリッドスナップ（既存の `gestures.scrolling.move_snap_to_grid` 既定 `true` を再利用）**:
     - `FocusFitMethod::Center`: 各列の中央合わせ位置から `projected_x` 最近傍を選択。
     - その他: 各列の左揃え・右揃え（クランプ範囲内）・中央合わせ候補から最近傍を選択（高速フリック `|vx| > 400 pt/s` 時は速度方向へ最低 1 列進むバイアスを付与）。
     - `move_snap_to_grid == false` の場合は `projected_x` をテープ範囲へクランプした位置へ着地。
   - **フォーカス＆カーソル更新**: 着地ビューポート基準列を新 `active_col` とし、`gestures.scrolling.move_snap_cursor == true` かつ `cursor.no_warps == false` のとき、カーソルがアクティブ列外にあればワープする。
   - **1D カメラ `Spring` 起動（§4.3）**: 現在の物理位置 `current_camera_x` と物理初速 `vx_px_per_sec` をそのまま `CameraSpring` に渡して滑らかに着地させ、着地先配置の `MOVE` は 1 回だけ発行する。スワイプ終了時に 1 回だけ `saver.update` をフラッシュする。

#### 離散マウスホイール（`is_continuous == false` かつ `SUPER` 押下中）

- Scrolling ディスプレイ上で垂直ホイールまたは水平チルトホイールの 1 ノッチを swallow し、`ScrollingCommand::Focus(Left / Right)` を発行する（`meguriwm.scrolling.wheel_scroll = true` 既定）。

### 2.8 Hyprland との意図的な逸脱一覧

| 項目 | Hyprland (`f3e07684`) の実装 | MeguriWM の設計 | 理由 |
|---|---|---|---|
| 水平外側余白 | `gaps_in` を使用 | 4 辺すべて `gaps_out`（Niri 統一式）＋ `struts` | `dwindle` との外観一貫性、ユーザー確定方針 1 |
| `window.move` 左右 | 列内マージ／排出／移動が暗黙切替 | 1 枚列は列移動・複数枚列は排出（Niri 寄り） | ユーザー確定方針 2 |
| 既定 `focus_fit` | `1` (`fit`) | `on_overflow`（`scrolling.focus_fit_method` 明示時はそちらを優先） | ユーザー確定方針 3 |
| 末尾 `move +col` | 空ビュー化・無フォーカス | 末尾停止または `wrap_focus` 折り返し | macOS で無フォーカス不可、ユーザー確定方針 4 |
| `move ±N` の比率指定 | px のみ | px は `<±N>`、幅比は `<±ratio>w` | `move 1`（1px）と 100% 幅比の衝突回避 |
| `promote`（1 枚列） | 1 枚列でも幅を既定へリセット | 1 枚列では no-op | 誤操作での幅リセット防止 |
| `expel` | 列の末尾窓を右隣へ新列化、1 枚列エラー | アクティブ窓を指定側 `[l\|r]` へ排出し元列幅を継承 | Niri との操作一貫性 |
| `inhibit_scroll` | `0`/`false` 以外はすべて抑止 | `0`/`false`/`off` で解除、`1`/`true`/`on` で有効、省略/`toggle` で反転 | Hyprland 互換＋人間工学 |
| `inhibit_scroll` 中のクランプ | `clamped_center` が貫通（バグ） | 自動スクロール・クランプとも完全抑止 | バグ修正 |
| `hl.set_scrolling_offset(n)` | 負値は `false`、`inhibit_scroll` 中は動かず `true` | `Center` 等の負オフセットも許容、明示操作として `inhibit_scroll` 中でも反映（非有限のみエラー・`false`） | Niri 真の中央配置・スクリプト制御性との整合 |
| `follow_focus = 0` 時の `Cmd+Tab` | 追従しない | `Hard` として追従（画面外退避窓を復帰させる） | macOS 退避窓を操作不能にしないため |
| `window_rule.scrolling_width` | クランプなし | `MIN_COL_RATIO..=1.0` にクランプ | 0 以下や異常幅による配置破綻防止 |
| `follow_min_visible` の分母 | モニタ幅比＋`abs` バグ | ウィンドウ自身の幅比（[0.0, 1.0]） | Hyprland §12.3 バグ修正 |

---

## 3. macOS 描画・配置アーキテクチャ（3 状態配置 & `Placer` / `Dock` 連携）

### 3.1 能力フラグ分離と縮退モード（Blocker B1 対応）

現在の [run.rs](../../crates/meguriwm/src/run.rs#L130-L146)・[place/mod.rs](../../crates/meguriwm/src/place/mod.rs#L530-L533)・[place/motion.rs](../../crates/meguriwm/src/place/motion.rs#L279-L280) は `animation: Option<Animation>` の 1 変数で「アニメーション有効」「transform 可」「クリップ可」を束ねているため、`animations.enabled = false` で `GlobalClip` まで無効になり、起動時 `None` だと後からアニメーションを有効化しても復帰できない。

これを次の 3 つの独立した状態へ分離する。

```rust
pub struct PlacerCaps {
    /// Dock が `MG_UPDATE_SHOW` に対応し、かつ表示用 `Screen` が利用可能か（transform 可否）
    pub can_transform: bool,
    /// Dock が `MG_CAP_CLIP` に対応し、かつ `--no-clip` が指定されていないか（GlobalClip 可否）
    pub can_clip: bool,
}
```

- `animate: bool`（`animations.enabled && !overrides.no_animations`）は `set_animation` で動的に ON/OFF 切替可能とし、`can_transform == true` の限り `animations.enabled = false` → `true` のライブ変更にも即座に追従する（`motion.rs:279` の `None` 早期リターンを解消）。
- **能力別の縮退表**:

| `can_transform` | `can_clip` | `animate` | 挙動 |
|---|---|---|---|
| `true` | `true` | `true`（標準） | フル機能（3 状態配置・Display `GlobalClip`・1D カメラ `Spring`・`Follow::Scroll` 144Hz 追従） |
| `true` | `true` | `false`（アニメ OFF） | カメラ移動は即座（`Duration::ZERO`）だが **Display `GlobalClip` は維持**（非隣接辺の Peeking を正常クリップ）。トラックパッドは `Follow::Scroll` 1:1 追従し、離上時に即スナップ |
| `true` | `false`（`--no-clip` 等） | 任意 | **隣接ディスプレイがある辺では Peeking 禁止**（Visible 収容または Offscreen 退避）。隣接ディスプレイがない辺に限りクリップなし Case A を許容。スライド中・スワイプ中のはみ出しは隣接ディスプレイなし辺のみ許可、あり辺は瞬時退避 |
| `false`（Dock 非対応 / Screen 喪失） | 任意 | `false` | `MOVE` のみ経路。`Follow::Scroll` 144Hz 追従を無効化（144Hz `MOVE` 連打を厳禁）、トラックパッドは離上時の離散スナップのみ。隣接辺は Peeking 禁止 |

### 3.2 ウィンドウの 3 状態と 2 つの絶対不変条件（Blocker B2・Major M14 対応）

[multi-display-probe.md](../research/multi-display-probe.md) §2.1 および [place/schedule.rs](../../crates/meguriwm/src/place/schedule.rs#L113-L117)（`crosses` が窓の中心 `display_at` でディスプレイ跨ぎを判定して強制 AX リサイズを発火させる）を踏まえ、**静止中のウィンドウに対して次の 2 つの絶対不変条件を課す**。

1. **自ディスプレイ過半内包不変条件**: 静止しているすべてのタイルウィンドウの実フレーム（`Target.frame`）は、**その中心点および面積の過半（> 50%）が必ず所属ディスプレイの `bounds` 内にある**こと。これにより `schedule.rs::crosses` は Scrolling の配置で絶対に `true` にならず、Space の付け替え・約 50ms 後の AppKit 押し戻しを構造的に排除する。
2. **静止時 Case B 禁止（M14）**: 実フレームと視覚位置がずれる `Show::At(logical)`（transform のみでの見切れ表示）は**カメラアニメーション中・トラックパッドスワイプ中のみに限定**し、静止時は常に「実フレーム == 視覚位置」とする。これにより、静止中ウィンドウのコンテキストメニュー・ポップオーバー・IME 変換候補・FFM ヒット判定が視覚位置とずれる事故を完全に防ぐ。

```mermaid
stateDiagram-v2
    [*] --> Visible: logical が bounds 内に完全収容
    [*] --> Peeking: 非隣接辺で bounds と部分交差（中心 & >50% が bounds 内、可視幅 >= 3pt）
    [*] --> Offscreen: bounds 外、可視幅 < 3pt、または静止時不変条件を満たさない

    Visible --> Peeking: 非隣接辺へはみ出す
    Peeking --> Visible: フォーカス追従 / スナップ着地
    Peeking --> Offscreen: 過半超過 / 隣接辺 / 画面外へ
    Offscreen --> Visible: スライドイン / スワイプ着地
    Offscreen --> Peeking: 非隣接辺で過半内着地
    Visible --> Offscreen: 隣接辺跨ぎ着地 / 画面外ジャンプ
```

| 状態 | 静止時の判定条件（`logical` vs ディスプレイ `bounds`） | 実フレーム（`Target.frame`） | 静止時の `GlobalClip` | ボーダー | 影 |
|---|---|---|---|---|---|
| **Visible** | `logical` が `bounds` 内に完全収容 | `logical`（border 控除後） | なし（**影温存**） | 表示（AppKit 側で `bounds` クリップ） | **維持** |
| **Peeking** | `logical` が `bounds` と部分交差 **かつ** 中心と面積 >50% が `bounds` 内 **かつ** 可視幅 `>= HIDDEN_WITHIN (3.0pt)` **かつ** はみ出す辺に隣接ディスプレイがない（または Probe 1 で隣接辺の安全範囲が実証された場合のみその範囲内） | `logical`（border 控除後、案 A のみ） | `can_clip` 時は `bounds` で `GlobalClip`（非隣接辺のみならクリップなしでも漏出ゼロだが、Retina 端処理と統一のため適用可。影を優先するなら非隣接辺静止時はクリップ解除も選択可、Probe 1 で確定） | 表示（AppKit 側で `bounds` クリップ） | `GlobalClip` なしなら維持／ありなら非表示 |
| **Offscreen** | `bounds` 外、可視幅 `< 3.0pt`、または上記不変条件を満たさない（隣接ディスプレイ辺へはみ出す静止列・過半が画面外の静止列） | 既存 `park()`（画面隅退避＋`lifts` 補正、[workspace.rs](../../crates/meguri-core/src/workspace.rs#L119-L157)） | 退避完了後はなし（移動中のみ `bounds` クリップ） | OrderOut（非表示） | 非表示 |

> **アニメーション中・トラックパッドスワイプ中の挙動**: 動いている間は隣接ディスプレイ辺をまたぐ列や過半が画面外の列も、**`Show::At(logical(camera_x(t)))` + `GlobalClip(bounds)`** で滑らかに画面端から出入りさせる（静止した瞬間に上記表の `Visible` / `Peeking` / `Offscreen` へ収束する）。なお `struts` や `center` で隣接ディスプレイ辺に静止見切れ列が出るケースについて、Probe 1 で「隣接辺への <50% はみ出しで Space 付け替えと押し戻しが一切起きないか」を Separate Spaces on/off で実測し、安全が確認できた場合のみ隣接辺の <50% Peeking を許可する（確認できなければ隣接辺の静止 Peeking は常に Offscreen 退避とする）。

### 3.3 `Tiling::parked` の 2 分割と全呼び出し元の棚卸し（Blocker B3・Major M6 対応）

`Tiling::parked`（[tiling/mod.rs](../../crates/meguri-core/src/tiling/mod.rs#L103)）を 2 集合に分離し、全呼び出し元のセマンティクスを漏れなく確定する。

```rust
/// 隠れたワークスペースに属するウィンドウ（物理退避・コマンド/候補/表示すべて対象外）
workspace_hidden: BTreeSet<WindowId>,
/// 表示中 Scrolling ワークスペースの画面外列（物理退避・ボーダー/ホバー対象外、
/// ただしワークスペース所属・layoutmsg・focus・終了時復帰の対象）
viewport_offscreen: BTreeSet<WindowId>,
```

- ヘルパメソッド:
  - `is_workspace_hidden(id)` = `self.workspace_hidden.contains(&id)`
  - `is_viewport_offscreen(id)` = `self.viewport_offscreen.contains(&id)`
  - `is_physically_parked(id)` = `workspace_hidden ∪ viewport_offscreen`（物理的に隅へ退避されているか）

#### 全呼び出し元と `hidden(w.frame)` 参照箇所の対応表

| 箇所 | 現行コード | 変更後の判定・振る舞い |
|---|---|---|
| `Tiling::act`（[tiling/mod.rs:649](../../crates/meguri-core/src/tiling/mod.rs#L649)） | `self.is_parked(subject)` | **`self.is_workspace_hidden(subject)`**。`viewport_offscreen` のウィンドウに対するコマンドは受理し、必要に応じてスクロール復帰させる |
| `Tiling::unparked`（[tiling/mod.rs:535-563](../../crates/meguri-core/src/tiling/mod.rs#L535-L563)） | 非表示 WS を `dwindle.layout` で計算し `parked` で絞る | **`WorkspaceLayout::rest_frames(area, gaps, cfg)`** を使い、**非表示ワークスペース（Dwindle/Scrolling 双方）＋表示中 Scrolling ワークスペースの `viewport_offscreen`** の全ウィンドウを、それぞれのディスプレイの `work` 内に収まる実フレーム（`width.min(work.w)`）へ戻す。終了時 `stop()`（[tiler/mod.rs:754](../../crates/meguriwm/src/core/tiler/mod.rs#L754)）で隅にウィンドウが残らない（Blocker B3 解消） |
| `tiling/navigate.rs`（[navigate.rs:248, 258](../../crates/meguri-core/src/tiling/navigate.rs#L248)） | `is_parked` 除外＋`target.frame` で幾何候補選定 | 表示中 Scrolling ワークスペースでは `is_workspace_hidden` のみ除外し、**方向探索には物理 `park` 座標ではなく論理フレーム（`scroll_hints`）を使う**（隅の park 座標から別モニタのウィンドウを誤選定するのを防ぐ） |
| `tiling/drag.rs`（[drag.rs:132](../../crates/meguri-core/src/tiling/drag.rs#L132)） | `is_parked` 除外 | **`is_physically_parked`** 除外（隅に退避された Offscreen 窓はドラッグヒット対象外） |
| `tiling/session.rs`（[tiling/session.rs:34-83](../../crates/meguri-core/src/tiling/session.rs#L34-L83)） | ドラッグ中持ち上げタイルの `lifted` 保存 | `SavedLayout::Dwindle(Shape) \| Scrolling(SavedTape)` に拡張し、ドラッグ中のテープ構造もセッション保存する |
| `tiler/pointer.rs`（[pointer.rs:222](../../crates/meguriwm/src/core/tiler/pointer.rs#L222)） | `is_parked` 除外 | **`is_physically_parked`** 除外（ホバー FFM は画面上に実在する窓のみ） |
| `tiler/dress.rs`（[dress.rs:125](../../crates/meguriwm/src/core/tiler/dress.rs#L125), [:267-274](../../crates/meguriwm/src/core/tiler/dress.rs#L267-L274)） | `is_parked` + `hidden(w.frame)` | 浮動窓の前面上げ対象・ボーダーの `keeps_border_out` 判定はともに **`is_physically_parked`**（スライドイン中の Offscreen 窓は既存の `Placer::keeps_border_out` 経路でボーダーを伴って登場させる） |
| `tiler/events.rs`（[events.rs:376-437](../../crates/meguriwm/src/core/tiler/events.rs#L376-L437)） | `unparked()` で隠れ窓フレーム補完 | 表示中 Scrolling の Offscreen 窓は `scroll_hints` の **論理矩形（`logical_frame`）** を補完値に使い、非表示 WS のみ `unparked()` を使う |
| `query.rs`（[query.rs:170-189](../../crates/meguriwm/src/query.rs#L170-L189), [:205](../../crates/meguriwm/src/query.rs#L205)） | `mapped = away.is_none()`、`at`/`size` は `unparked()` 補完 | **`mapped` は既存の `away.is_none()` をそのまま維持（IPC 回帰ゼロ）** し、新規フィールド `pub offscreen: bool`（`is_viewport_offscreen`）を追加。`at`/`size` は `viewport_offscreen` 窓では論理矩形を返す |
| `place/motion.rs`（[motion.rs:612, 840](../../crates/meguriwm/src/place/motion.rs#L840)） | `hidden(w.frame)` で瞬時ジャンプ・Held 除外 | §3.5 のとおり、表示中 Scrolling の `scroll_hints` を持つ窓は `hidden()` ジャンプ・Held 除外をバイパス |

> **SIGKILL 強制終了時の既知制約**: [workspace.md](../development/workspace.md#L183) と同様、プロセスが `stop()` を経ずに `SIGKILL` された場合は、非表示ワークスペースに加えて表示中 Scrolling ワークスペースの Offscreen 列も隅に残る（次回起動時のセッション復元または手動移動で復帰）。

### 3.4 `Placer` の Display `GlobalClip`・応答照合・ボーダー＆`StandIn` クリップ（Major M1, M2 対応）

#### A. 単一所有と応答照合（M1）

- **Dock プロトコル側の検証結果**: [payload.m](../../crates/meguri-dock/native/payload.m#L580-L608)、[:689-720](../../crates/meguri-dock/native/payload.m#L689-L720)、[:854-870](../../crates/meguri-dock/native/payload.m#L854-L870)、[:981-1020](../../crates/meguri-dock/native/payload.m#L981-L1020) を精査した結果、`admit_update` は同一バッチ内の同一 `wid` の 2 エントリを受理し、`stage_clips` はエントリ順に適用するため、**`[wid: Reset]` の後に `[wid: Keep + Clip]` を並べるだけで 1 アトミックコミットで transform 解除＋クリップ維持が完結する**（`MG_UPDATE_KEEP_CLIP` フラグおよび Probe 2-(3) は不要）。
- **`viewport_clips` の単一所有**: `Attrs` には置かず、**`Placer` の frame ループ側（`Placer::viewport_clips: HashMap<WindowId, Rect>`）のみが単独所有**し、描画パスの `Outgoing.along` で送出する（再接続時は `reconnected` で一括再送、切断時は消去）。
- **応答照合の明確化**: [place/frame.rs](../../crates/meguriwm/src/place/frame.rs#L477) の `framed()` で送信バッチと応答 `statuses` を照合する際、`updates` と 1 対 1 対応する `Vec<EntryRole>`（`MoveShow` / `Reset` / `ViewportClip` / `StandIn` 等）を `PendingFrame` に保持する。同一 `wid` が `Reset` と `ViewportClip` の 2 エントリで出ても、それぞれの `EntryRole` で `episodes` 終了と `viewport_clips` 追跡を曖昧なく独立更新する。

#### B. 角丸＋直線端クリップ合成・`StandIn`/`plate`・AppKit ボーダー（M2）

1. **角丸（`Episode`）と直線端（`viewport_clip`）の合成**:
   - 現行 [clip.h](../../crates/meguri-dock/native/clip.h#L44-L56) の `mg_clip_rects` は `radius <= 0` でピクセル揃えせず 1 矩形、`radius > 0` で 4 隅すべてを丸める仕様である。
   - **拡張 1（`clip.h` ピクセル揃え）**: `radius <= 0` でも `scale` に基づく `floor`/`ceil` ピクセル揃えを行い、Retina 環境での 0.5pt 縁滲みを防ぐ。
   - **拡張 2（4 隅マスク、後方互換）**: `meguri-dock` の `MG_UPDATE_CLIP` 拡張（空きビットまたは既存 `scale`/flags の上位 4 ビットで 4 隅の角丸マスク `TL/TR/BL/BR` を指定、0 = 全角丸で既存完全互換）を導入し、`Episode`（非伸縮リサイズ）と `viewport_clip`（ディスプレイ端）が重なったときは **ディスプレイ端で切れた側の 2 隅だけ角丸を 0 にして `intersect(episode_rect, viewport_clip)` を生成** する。
2. **`StandIn` と `plate` の同期クリップ**:
   - [place/clip.rs](../../crates/meguriwm/src/place/clip.rs) の `stand_in()` および `plate()` が生成するクリップ矩形にも `viewport_clip` との交差を適用し、Peeking 中の非伸縮リサイズで `StandIn` だけが隣接ディスプレイへはみ出すのを防ぐ。
3. **ボーダー（自プロセス）の AppKit 側クリップ**:
   - 静止中のボーダーは `Placer` の外（[border/mod.rs](../../crates/meguriwm/src/border/mod.rs)）で管理され、ウィンドウ再生成時に SLS クリップも消える。
   - ボーダーは自プロセス（MeguriWM）所有の `NSWindow` / Core Animation レイヤであるため、SLS 経由ではなく **AppKit / CA 側で `bounds` に合わせてマスク（またはクリップ矩形）を適用** する。`border::Placement` トレイト（[tiler/dress.rs](../../crates/meguriwm/src/core/tiler/dress.rs#L256)）に `fn viewport_clip(&self, id: WindowId) -> Option<Rect>` を追加するだけで、静止中・移動中・`gaps_out < border_size` の全ケースで確実にボーダーをディスプレイ内へ収められ、同時に `MAX_CLIPPED`（256）の消費も半減できる。

### 3.5 1D カメラバネ・スライド出入り・`Follow::Scroll` 連携（Major M3, M4, M15 対応）

#### A. 1 本の 1D 物理カメラバネ（M3 解消）

ウィンドウごとの `Motion`（`Track<Point>`）へ正規化初速を乗せる方式は、X/Y 単一スカラー速度の汚染・retarget 時の物理速度ジャンプ・列間ギャップのズレを引き起こす。代わりに Niri と同じく、**ワークスペース（Scrolling）単位で 1 本の物理スカラーバネ `CameraSpring`（単位: pt および pt/s）** を持つ。

- 毎フレーム（最大 144Hz）、`CameraSpring::sample(now)` が現在の `camera_x(t)` と瞬間物理速度 `v_phys(t)`（pt/s）を閉形式 `Spring::at` から返す。
- キー連打等で新しい目標 `to_x` へ retarget するときは、その瞬間の実位置 `cur_x = sample(now).0` と**実物理速度 `v_phys(now)`** から `CameraSpring::retarget(to_x, now)` を作り直す（距離が変わっても物理初速 `v_phys` を厳密保存し、段差ゼロで加速・減速する）。
- アニメーション中の各列の視覚矩形はすべて同一の `camera_x(t)` から `Scrolling::logical_at(camera_x(t))` で算出するため、**全列が 1 枚の剛体テープとして厳密に等間隔のまま動く**。
- 独立したウィンドウ変形（リサイズ、列内の上下入替、挿入／削除で押し出される列の移動）は従来どおりウィンドウ個別の `Motion` / `Episode` が担い、カメラ平行移動と直交合成される。

#### B. 既存 `Sliding` との統合と `hidden()` ジャンプ回避（M4 解消）

- **`Target` を肥大させない side map（Minor 反映）**: 既存の `Target { id, pid, frame }` は変更せず、`Tiling` が `scroll_hints: BTreeMap<WindowId, ScrollHint>`（`logical: Rect`, `viewport_clip: Option<Rect>`, `on_active_tape: bool`）を保持して `Placer` へ渡す。
- **`hidden()` 瞬時ジャンプの回避**: [place/motion.rs:840-850](../../crates/meguriwm/src/place/motion.rs#L840-L850) の `animate_one` で `hidden(s.frame) || hidden(w.frame)` が真でも、`scroll_hints.contains_key(&id)` であれば瞬時ジャンプせず、既存の **`Sliding` 機構（[motion.rs:1251](../../crates/meguriwm/src/place/motion.rs#L1251) の `start_slide` / `Outgoing.along` / 完了時 `park` 着地）** を再利用して画面端から滑らかにスライドイン／スライドアウトさせる。
- **`Follow::Scroll` と `hold_dragged`**:
  - [place/motion.rs:612](../../crates/meguriwm/src/place/motion.rs#L612) の `hold_dragged` で、`Follow::Scroll` 時は `scroll_hints` を持つ `viewport_offscreen` 窓（画面端から `PREFETCH_MARGIN = work.w * 0.5` 以内）を除外せず `Held` に組み込む。
  - 退避中（`park`）窓の引き出し方法は Phase 0 Probe 2-(2) で確定する:
    - **Transform 引出し成功時**: スワイプ中は一切 `MOVE` を送らず `Show::At(logical)` + `GlobalClip(bounds)` のみで引き出す。
    - **Transform 引出し不可時**: `PREFETCH_MARGIN` 進入時のみ自ディスプレイ内の安全位置へ事前 `MOVE`＋`Show::At(logical)`＋`GlobalClip(bounds)` で隠しながら引き出す（この場合も同時クリップ枚数は画面内＋左右 1〜2 列で最大 15〜25 枚程度、ボーダーは AppKit クリップのため `MAX_CLIPPED = 256` に対して十分余裕がある）。
- **スワイプ中のセッション直列化抑止（M15）**: `Follow::Scroll` 継続中（および `CameraSpring` 稼働中の高頻度更新）は [tiler/mod.rs:742](../../crates/meguriwm/src/core/tiler/mod.rs#L742) の `saver.update` をスキップし、ジェスチャ終了／着地時に 1 回だけ保存する。

---

## 4. `meguri-core` 設計

### 4.1 新規モジュール `crates/meguri-core/src/scrolling.rs`

#### 設定型・列幅・カメラワーク

```rust
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColumnWidth {
    /// `(work.w + col_gap) * p - col_gap`
    Proportion(f64),
    /// 論理ポイント固定幅（`>= MIN_COL_PX`）
    Fixed(f64),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusFitMethod {
    #[default]
    OnOverflow,
    Fit,
    Center,
    ClampedCenter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowFocusMode {
    Off,
    Conditional,
    Always,
}

impl FollowFocusMode {
    pub fn from_number(n: i64) -> Self {
        if n <= 0 {
            Self::Off
        } else if n == 1 {
            Self::Conditional
        } else {
            Self::Always
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollDirection {
    #[default]
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScrollingConfig {
    pub column_width: ColumnWidth,
    pub explicit_widths: Vec<ColumnWidth>,
    pub focus_fit: FocusFitMethod,
    pub fullscreen_on_one_column: bool,
    pub center_single_column: bool,
    pub follow_focus: FollowFocusMode,
    pub follow_min_visible: f64,
    pub wrap_focus: bool,
    pub wrap_swapcol: bool,
    pub restore_prev_on_close: bool,
    pub respect_min_width: bool,
    pub move_snap_to_grid: bool,
    pub move_snap_cursor: bool,
    pub struts_left: f64,
    pub struts_right: f64,
    pub direction: ScrollDirection,
}
```

#### テープ本体・`AwaySlot`・配置出力

```rust
#[derive(Clone, Debug, PartialEq)]
pub struct ScrollTile {
    pub id: WindowId,
    pub height_weight: f64,
    pub observed_min_width: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub tiles: Vec<ScrollTile>,
    pub active_tile: usize,
    pub width: ColumnWidth,
    pub maximized_restore: Option<ColumnWidth>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct RestorePrev {
    prev_col: usize,
    prev_view_offset: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct AwaySlot {
    col_anchor: Option<WindowId>,
    col_idx: usize,
    tile_idx: usize,
    width: ColumnWidth,
    height_weight: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scrolling {
    cols: Vec<Column>,
    active_col: usize,
    view_offset: f64,
    inhibit_scroll: bool,
    restore_on_close: Option<RestorePrev>,
    away_slots: BTreeMap<WindowId, AwaySlot>,
    /// 直近レイアウト時の `work.w`（`area_changed` 検出用）
    last_work_w: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileVisibility {
    Visible,
    Peeking,
    Offscreen,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayContext {
    pub area: Rect,
    pub bounds: Rect,
    pub adjacent_left: bool,
    pub adjacent_right: bool,
    pub can_clip: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollingPlacement {
    pub id: WindowId,
    pub logical: Rect,
    pub visibility: TileVisibility,
    pub needs_clip: bool,
    pub col_idx: usize,
    pub tile_idx: usize,
}
```

- `Scrolling::layout(&self, ctx: DisplayContext, gaps: Gaps, cfg: &ScrollingConfig, camera_override: Option<f64>, out: &mut Vec<ScrollingPlacement>)`:
  - `camera_override = None` のときは静止 `camera_x = col_x(active_col) + view_offset` を用い、§3.2 の静止不変条件（自ディスプレイ中心＆過半内包・隣接辺制約・`HIDDEN_WITHIN = 3.0pt`・`can_clip` 縮退）を適用して `TileVisibility` を決定する。
  - `camera_override = Some(cx)`（アニメーション／スワイプ中）は指定の `cx` に対する論理座標を全列分返す。
- `Scrolling::rest_frames(&self, area: Rect, gaps: Gaps, cfg: &ScrollingConfig, out: &mut Vec<(WindowId, Rect)>)`:
  - 終了時 `unparked()` 用。全列を `w.min(work.w)`、X 座標を `work.x..(work.right() - w)` 内へクランプした安全な実フレームを返す（Blocker B3 対応）。

#### `LayoutCommand` と `ScrollingCommand`（`Copy + Eq` 維持）

[layout.rs](../../crates/meguri-core/src/layout.rs#L134-L168) の `SplitRatioArg(u64)` を `FiniteF64(u64)` として共有し、`LayoutCommand` を 2 系統に分割する。`Preselect` は Dwindle 専用のため `DwindleCommand` へ移動する。

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutKind {
    Dwindle,
    Scrolling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutCommand {
    Dwindle(DwindleCommand),
    Scrolling(ScrollingCommand),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColResizeArg {
    ExactRatio(FiniteF64),
    DeltaRatio(FiniteF64),
    ExactPx(FiniteF64),
    DeltaPx(FiniteF64),
    NextConf,
    PrevConf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollMoveArg {
    NextCol,
    PrevCol,
    /// `±N`（論理 px、Hyprland 符号規約）
    DeltaPx(FiniteF64),
    /// `±Nw`（`work.w` 比）
    DeltaRatio(FiniteF64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitMode {
    Active,
    All,
    ToEnd,
    ToBeg,
    Visible,
    Expand,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollFocusArg {
    Dir(Direction),
    First,
    Last,
    Col(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveColTarget {
    Left,
    Right,
    First,
    Last,
    Index(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollingCommand {
    Focus(ScrollFocusArg),
    Move(ScrollMoveArg),
    ColResize { arg: ColResizeArg, all: bool },
    ToggleMax,
    Fit(FitMode),
    SwapCol(bool),
    MoveCol(MoveColTarget),
    MoveColToWorkspace { to: WorkspaceRef, follow: bool },
    MoveColToMonitor { to: MonitorRef, follow: bool },
    Promote,
    Expel { right: bool },
    Consume { right: bool },
    ConsumeOrExpel { right: bool },
    Center,
    CenterVisible,
    FitIntoView,
    InhibitScroll(Toggle),
    ResetHeight,
    RowResize(ColResizeArg),
}
```

### 4.2 `WorkspaceLayout`・`Effect`・`LayoutRule`（Major M5, M7, M8 対応）

- **`WorkspaceLayout`**: [tiling/mod.rs](../../crates/meguri-core/src/tiling/mod.rs#L50-L53) の `Tree { dwindle }` を `WorkspaceLayout::Dwindle(Dwindle) | WorkspaceLayout::Scrolling(Scrolling)` へ置き換える。
- **`LayoutRule`（静的フィルタのみ、M7）**:
  - `workspace_rule({ workspace = "...", layout = "scrolling" | "dwindle" })` の `Filter` は、静的なワークスペース指定（番号・範囲・名前・特殊ワークスペース）のみを受理し、`w[...]`・`f[...]`・`s[...]`・`m[...]` 等の動的条件フィルタは設定読込時にエラー／警告として拒否する（ウィンドウ 1 枚の増減でレイアウトが勝手に切り替わる破綻を防止）。
  - ワークスペースのレイアウト種別は「初回生成時」と「`configure` 後の次の `lay_out(world)` 時」にのみ判定し、不一致があれば `lay_out(world)` 内で `Dwindle ↔ Scrolling` マイグレーションを実行する（`Dwindle → Scrolling` は `leaves()` 順 1 枚列化、`Scrolling → Dwindle` は先頭列順 `Dwindle::insert`）。
- **`Effect` 拡張（M5）**:
  - `Effect::Focus(WindowId)` に加えて **`Effect::FocusAndRelayout(WindowId)`**（または `Effect::Focus { id: WindowId, relayout: bool }`）を導入する。Scrolling でフォーカス移動によりカメラ位置が変わった場合は `FocusAndRelayout` を返し、`Tiler::run_commands`（[tiler/mod.rs:474-483](../../crates/meguriwm/src/core/tiler/mod.rs#L474-L483)）がフォーカス発行と同時に再配置＋`CameraSpring` 起動を行う。
  - `Tiling::follow_focus`（外部フォーカス・クリック追従）も `bool`（カメラ変化で再配置が必要か）を返すよう拡張する。
- **`ScrollHint` side map**: `Tiling` に `scroll_hints: BTreeMap<WindowId, ScrollHint>` を持ち、`Tiling::scroll_hints(&self)` 経由で `Placer`・`BorderView`・`query`・`events` へ共有する。

### 4.3 1D 物理カメラバネ `CameraSpring`（`crates/meguri-core/src/animation.rs`、Major M3 対応）

既存の `Spring`（[animation.rs:84-162](../../crates/meguri-core/src/animation.rs#L84-L162)）の上に、物理座標・物理速度（pt / pt/s）を直接扱う 1D トラック `CameraSpring` を追加する。

```rust
/// 既定の臨界減衰カメラバネ（減衰比 1.0, stiffness 800, mass 1.0: Niri 既定同等）
pub const DEFAULT_CAMERA_SPRING: Spring = Spring {
    stiffness: 800.0,
    damping: 56.568_542_494_923_804, // 2 * sqrt(800)
    mass: 1.0,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraSpring {
    from: f64,
    to: f64,
    /// 正規化初速（`v_phys_px_per_sec / (to - from)`、`distance == 0` のときは 0）
    v0_norm: f64,
    /// `|to - from| < 1e-3` だが `v_phys != 0` のときにばね戻り（オーバーシュート復帰）を描くための物理速度
    zero_dist_v_phys: f64,
    start: Instant,
    settle: Duration,
    spring: Spring,
}

impl CameraSpring {
    /// 現在の物理位置 `from` と物理初速 `v_phys`（pt/s）から目標 `to` へ開始する。
    pub fn start(from: f64, to: f64, v_phys: f64, spring: Spring, now: Instant) -> Self { ... }

    /// 現在の `(camera_x, v_phys_px_per_sec)` を返す。
    pub fn sample(&self, now: Instant) -> (f64, f64) { ... }

    /// 進行中の実位置と実物理速度を厳密に引き継いで新しい目標 `new_to` へ切り替える。
    pub fn retarget(&mut self, new_to: f64, now: Instant) {
        let (cur_x, cur_v) = self.sample(now);
        *self = Self::start(cur_x, new_to, cur_v, self.spring, now);
    }

    pub fn done(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start) >= self.settle
    }
}
```

- `distance = to - from` が十分大きい（`|distance| >= 0.5pt`）場合: `v0_norm = v_phys / distance`（クランプせず `Spring::at(v0_norm, t)` にそのまま渡し、`x(t) = from + distance * k`, `v(t) = distance * vk` で物理速度を 100% 保存する）。
- `|distance| < 0.5pt` かつ `|v_phys| > 1.0`（例: テープ端でラバーバンド位置から同一点へ勢いよく離した場合）: `x(t) = to + v_phys * e^(-gamma * t) * t`（臨界減衰インパルス応答）で滑らかにオーバーシュートして戻る。
- `windowsMove` が `Spring` を設定していればその `Spring` を、Bezier のみの場合は `DEFAULT_CAMERA_SPRING` を使用する。

### 4.4 セッション永続化（`meguriwm-session 4`）

[session.rs](../../crates/meguri-core/src/session.rs) を v4 へ拡張し、**書き出しは v4、読み込みは v2 / v3 / v4 すべて互換**とする（なお v4 ファイルを旧バージョンの MeguriWM バイナリへダウングレードした場合はヘッダ不一致で読み込めず新規配置になる点を明記する）。

- `HEADER`: `"meguriwm-session 4"`（`HEADER_V3`, `HEADER_V2` も受理）。
- Scrolling ワークスペースは `tape` 行で保存:
  ```text
  tape <ws> <active_col> <view_offset> <inhibit:0|1> col <w_spec> <max_restore|-> <active_tile> <wid>:<weight> ... col ...
  ```
  - `<w_spec>`: `p<ratio>` または `f<px>`。
  - ドラッグ中の持ち上げタイルも `lifted` 経由でテープへ含めて保存する。
- **復元時の整合処理**:
  - 存在しない（終了済み）ウィンドウを列から除外し、空列を詰めた後で **`active_col` を元のアクティブウィンドウ（または最近傍の生存列）へ再マップ** する。
  - 保存時と現在のディスプレイ幅が異なる場合、`view_offset` に対して初回 `lay_out` で `Fit` 補正を掛け、全列が画面外へ取り残されるのを防ぐ。
  - 保存時のレイアウト種別（`tree` vs `tape`）と現在設定のワークスペースレイアウトが食い違う場合は、初回 `lay_out` で現在設定のレイアウトへマイグレーションする。

---

## 5. `meguriwm`・`meguri-sys`・`meguri-dock` 配線設計

### 5.1 設定体系（`options.rs` 非変更・既存キー再利用・`value.rs` 拡張）

`crates/meguriwm/src/config/options.rs` は `tools/config/gen_options.py`（408 キー固定）で自動生成されるため編集しない。

#### A. Hyprland 既存オプションの有効化（`settings.rs::USED` へ追加）

| Hyprland キー | 定義箇所（`options.rs`） | 既定 | 役割 |
|---|---|---|---|
| `general.layout` | 既存 `USED` | `"dwindle"` | `"dwindle"` / `"scrolling"` を受理 |
| `scrolling.column_width` | `:404` | `0.5` | 既定の列幅割合 |
| `scrolling.direction` | `:405` | `"right"` | Phase 1 は `"right"` のみ受理（他値は `NO_EFFECT` で `"right"`） |
| `scrolling.explicit_column_widths` | `:406` | `"0.333, 0.5, 0.667, 1.0"` | カンマ区切り（割合または `800px`） |
| `scrolling.focus_fit_method` | `:407` | `1` | ユーザー明示設定時のみ MeguriWM 既定 `on_overflow` を上書き |
| `scrolling.follow_focus` | `:408` | `1` | `<=0`: Off、`1`: Conditional、`>=2`: Always |
| `scrolling.follow_min_visible` | `:409` | `0.4` | ウィンドウ幅比の最小可視率 |
| `scrolling.fullscreen_on_one_column` | `:410` | `true` | 1 列単独時の全幅化 |
| `scrolling.wrap_focus` | `:411` | `true` | 端でのフォーカス折り返し |
| `scrolling.wrap_swapcol` | `:412` | `true` | 端での `swapcol` 折り返し |
| `gestures.scrolling.move_snap_to_grid` | `:197` | `true` | **既存キー再利用**: トラックパッド離上時のグリッドスナップ |
| `gestures.scrolling.move_snap_cursor` | `:196` | `true` | **既存キー再利用**: スナップ後のカーソル追従ワープ |

#### B. MeguriWM 拡張オプション（[config/value.rs](../../crates/meguriwm/src/config/value.rs#L46-L53) の `MEGURIWM` へ追加）

| MeguriWM キー | 型・範囲 | 既定 | 役割 |
|---|---|---|---|
| `meguriwm.scrolling.focus_fit` | `Str` (`on_overflow` / `fit` / `center` / `clamped_center`) | `"on_overflow"` | Niri 寄りカメラワーク既定 |
| `meguriwm.scrolling.center_single_column` | `Bool` | `true` | `fullscreen_on_one_column = false` 時の 1 列単独中央配置 |
| `meguriwm.scrolling.restore_prev_on_close` | `Bool` | `true` | 右隣に開いた列を即閉じた際の元列＋カメラ復帰 |
| `meguriwm.scrolling.respect_min_width` | `Bool` | `true` | `AXMinimumSize` / 初回 AX 応答に基づく最小幅自動拡張 |
| `meguriwm.scrolling.trackpad_scroll` | `Bool` | `true` | `SUPER + 2 本指トラックパッド` 連続横スクロール有効化 |
| `meguriwm.scrolling.trackpad_scroll_speed` | `Float 0.1..=5.0` | `1.0` | スワイプ感度倍率 |
| `meguriwm.scrolling.trackpad_invert` | `Bool` | `false` | 横スクロール方向の反転（OS ナチュラル設定の二重反転を避けるため既定 `false`） |
| `meguriwm.scrolling.wheel_scroll` | `Bool` | `true` | `SUPER + 離散マウスホイール` 列送り |
| `meguriwm.scrolling.struts_left` | `Int 0..=500` | `0` | 左側覗き見インセット pt（Phase 2） |
| `meguriwm.scrolling.struts_right` | `Int 0..=500` | `0` | 右側覗き見インセット pt（Phase 2） |

### 5.2 Lua API・ルール・クエリ・IPC・stdin

- **`hl.workspace_rule`（[config/lua/rules.rs:33](../../crates/meguriwm/src/config/lua/rules.rs#L33), [config/lua/mod.rs:174-184](../../crates/meguriwm/src/config/lua/mod.rs#L174-L184)）**: `layout` を配線（動的フィルタは拒否、M7）。
- **`hl.window_rule`（[config/lua/rules.rs:212](../../crates/meguriwm/src/config/lua/rules.rs#L212)）**: `scrolling_width` を `Static::ScrollingWidth(Option<ColumnWidth>)` へ配線（`MIN_COL_RATIO..=1.0` クランプ）。
- **`hl.get_scrolling_offset()` / `hl.set_scrolling_offset(n)`（[config/lua/api.rs:646-647](../../crates/meguriwm/src/config/lua/api.rs#L646-L647)）**: `NOTHING_BEHIND` から除外し実関数化。フォーカス中モニタのアクティブワークスペース（特殊ワークスペース優先）を対象とし、Scrolling 以外ならそれぞれ `nil` / `false` を返す（[queries-layouts.md:73-74](../research/hyprland-lua-config/queries-layouts.md#L73-L74) 準拠）。
- **`win.layout`（[config/lua/objects.rs:202-206](../../crates/meguriwm/src/config/lua/objects.rs#L202-L206)）**: Hyprland 実スキーマ（[queries-layouts.md:231-235](../research/hyprland-lua-config/queries-layouts.md#L231-L235)）に完全準拠する:
  ```lua
  {
      name = "scrolling",
      column = {
          index = 0,          -- 0-based 列番号
          width = 0.5,        -- ビューポートに対する幅割合
          windows = { ... },  -- 列内の HL.Window 配列
      },
      index_in_column = 0,    -- 0-based 列内番号
  }
  ```
- **`ws.tiled_layout`（[config/lua/objects.rs:270](../../crates/meguriwm/src/config/lua/objects.rs#L270)）**: `"dwindle"` / `"scrolling"` を動的に返す。
- **`WindowInfo` / `WorkspaceInfo`（[query.rs](../../crates/meguriwm/src/query.rs)）**: `WorkspaceInfo.tiled_layout: LayoutKind`、`WindowInfo.layout: Option<WindowLayoutInfo>`、`WindowInfo.offscreen: bool` を追加（`mapped` は `away.is_none()` を維持）。
- **Lua / IPC / stdin `layoutmsg`**: `LayoutCommand::parse` の統合により 3 入口すべてで自動対応。IPC の `DispatchEffect` に `FocusAndRelayout` 相当を反映し、`"set_scrolling_offset"` を追加。[debug.rs](../../crates/meguriwm/src/debug.rs) の `command_label` を更新。

### 5.3 `meguri-sys/src/input.rs` の Scroll / Click タップ設計（Major M10, M11 対応）

[meguri-sys/src/input.rs](../../crates/meguri-sys/src/input.rs) に、既存の key tap・drag tap と同じ非ブロッキング設計（AX/IPC 禁止、`TapDisabledByTimeout` / `TapDisabledByUserInput` 時の `CGEvent::tap_enable` 自動再有効化）で以下を追加する。

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollPhase { None, MayBegin, Began, Changed, Ended, Cancelled }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MomentumPhase { None, Begin, Continue, End }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollEvent {
    pub continuous: bool,
    pub phase: ScrollPhase,
    pub momentum: MomentumPhase,
    pub delta_x: f64,
    pub delta_y: f64,
    pub modifiers: Modifiers,
    pub location: Point,
    pub at: Instant,
}
```

- **タップ内での高速判定（Dwindle 誤嚥防止＆修飾離上安全）**:
  - `Tiler` から lock-free なスナップショット（`Arc<RwLock<ScrollTapTarget>>` または atomic 配列: 現在 Scrolling を表示中のディスプレイ `bounds` 一覧＋`super_mod`＋有効フラグ）を共有する。
  - 進行中の横ロック済みジェスチャがなければ、`!target.contains_point(location)` または `!modifiers.contains(super_mod)` で即座にパススルー。
  - `Began` 後は初期 10pt（または 3 イベント）で縦横軸ロックを判定（縦優勢なら以後パススルー）。
  - 横ロック成立後は、`SUPER` が途中で離されても `ScrollPhase::Ended/Cancelled` かつ `MomentumPhase::End`（または `Ended` 後 150ms 経過）まで swallow を継続する。
- **非ドラッグクリック離上の通知**:
  - 既存の左クリック監視（[meguri-sys/src/input.rs:249](../../crates/meguri-sys/src/input.rs#L249)）に、`LeftMouseDown` 座標の記録と、`LeftMouseUp` 時の移動距離 `<= DRAG_SLOP (3.0pt)` 判定（`SUPER` 非押下）を追加し、`Event::MouseDown(Point)` / `Event::MouseUp { at: Point, dragged: bool }` を `Inbox` へ送る（イベント自体は swallow しない）。

### 5.4 `meguri-dock` の最小変更（Major M1, M2 対応）

- **変更不要な箇所**: 同一バッチ内での `[wid: Reset]` → `[wid: Keep + Clip]` 連結は [payload.m](../../crates/meguri-dock/native/payload.m#L689-L720), [:854-870](../../crates/meguri-dock/native/payload.m#L854-L870) で既に動作するため `MG_UPDATE_KEEP_CLIP` は追加しない。
- **最小拡張（2 点）**:
  1. [clip.h:46-49](../../crates/meguri-dock/native/clip.h#L46-L49): `radius <= 0` の直交クリップも `scale` に合わせて整数デバイスピクセルへ揃える。
  2. `MG_UPDATE_CLIP` に 4 隅角丸マスク（`TL/TR/BL/BR`、0 = 全角丸で既存互換）を追加し、`Episode` と `viewport_clip` の合成時にディスプレイ切断辺だけ直線角にする。

---

## 6. Phase 0 実機プローブ計画（実装前検証）

実装着手前に実機（macOS + Dock ブリッジ）上で 4 件の検証を行い、`docs/research/scrolling-probe.md` に結果と確定パラメータを記録する。

### Probe 1: 画面端はみ出し `MOVE` の Space 付け替え・押し戻し・`crosses` 検証（B2 対応）

- **条件マトリクス**: `[隣接ディスプレイなし辺 / 隣接ディスプレイあり辺] × [macOS "Displays have separate Spaces" ON / OFF] × [はみ出し量 10% / 30% / 45% / 60%]` × 対象アプリ（AppKit: TextEdit・Finder、Electron: VSCode・Chrome、GPU 端末: Ghostty・Kitty）。
- **計測項目**: `MG_UPDATE_MOVE` 直後および 100ms 後の実フレーム座標、ウィンドウ所属 Space ID（`SLSCopySpacesForWindows`）の変化有無、`schedule.rs::crosses`（中心 `display_at`）発火有無。
- **確定させること**:
  1. 非隣接辺で安全に静止できる最大はみ出し率（原則 `< 50%` 上限の内側で実アプリが押し戻さない閾値）。
  2. 隣接辺で `< 50%` のはみ出しが Space 付け替え・Separate Spaces 描画欠けを起こすか（起こすなら隣接辺の静止 Peeking は完全禁止で確定）。
  3. 非隣接辺の静止 Peeking で `GlobalClip` を省いて影を残せるか。

### Probe 2: `GlobalClip` 外クリック透過・退避窓の transform 引出し・transform 窓の UI 位置（M14 対応）

- **計測項目**:
  1. [resize-clip-probe.md](../research/resize-clip-probe.md) の残課題: `GlobalClip` で切り落とされた領域への実マウスクリックが、背後・隣接ディスプレイのウィンドウへ正しく届くか。
  2. `park()`（画面隅 1px）にある Offscreen 窓を `MOVE` せず `Show::At(logical)` transform のみで画面中央へ引き出したとき、WindowServer 上で正常に描画されるか（不可なら `Follow::Scroll` は `PREFETCH_MARGIN` 事前 `MOVE` 方式で確定）。
  3. transform で視覚位置をずらした窓上でクリック・右クリックメニュー・IME が実フレーム側へ出ることを確認し、静止時 Case B 禁止（M14）の前提を実測で裏付ける。

### Probe 3: `CGEventTap` `ScrollWheel`・修飾キー離上・軸ロック・クリック／フォーカス順序（M10, M11 対応）

- **計測項目**:
  1. `Option`（`SUPER`）押下中 2 本指横スワイプの `ScrollPhase` / `MomentumPhase` 遷移、**途中で `Option` を離した後の残余イベント＆モメンタムを swallow し切れるか**、背後のアプリ（Safari / VSCode / 端末）へ横スクロールが一切漏れないか。
  2. `kCGScrollWheelEventPointDeltaAxis2` の符号（システム「ナチュラルスクロール」ON/OFF 両方で確認し、`trackpad_invert = false` の符号式を確定）。
  3. 軸ロック（初期 10pt 判定）の体感、`Option + スクロール` が常用アプリ（ブラウザズーム等）と競合する実態の確認。
  4. 見切れ窓クリック時の `LeftMouseDown` → `AXFocusedWindowChanged` → `LeftMouseUp` 到達順序と時間差。

### Probe 4: 性能（30〜60 窓 144Hz）および縮退モード確認（B1, M15 対応）

- **計測項目**:
  1. 30 窓・60 窓を並べた Scrolling ワークスペースで 144Hz `Show::At` + `GlobalClip` バッチを送った際のフレーム生成時間および Dock 往復遅延（目標: 往復 `< 4ms`、144Hz 予算 6.9ms 以内）。
  2. `animations.enabled = false` および `--no-clip` 起動時の縮退経路が視覚破綻・`MOVE` 連打を起こさないことの確認。
  3. 実アプリ（Electron / AppKit）に対する `AXMinimumSize` 取得可否および初回 AX リサイズ拒否応答までの実測時間（M9）。

---

## 7. 実装フェーズ計画とテスト計画

### 7.1 実装チェックリスト

#### Phase 0: 実機プローブ
- [ ] Probe 1〜4 を実行し、`docs/research/scrolling-probe.md` に結果と確定方針を記録。

#### Phase 1a: Scrolling コア実装
- [ ] **Wave 1（`meguri-core`）**:
  - `crates/meguri-core/src/scrolling.rs` 新規作成（`Scrolling`, `Column`, `ScrollTile`, `ColumnWidth`, `ScrollingConfig`, `FocusFitMethod`, `DisplayContext`, `ScrollingPlacement`, `ScrollingCommand`, `AwaySlot`, `area_changed`, `rest_frames`）。
  - `crates/meguri-core/src/animation.rs`: `CameraSpring`（1D 物理バネ、ゼロ距離インパルス応答含む）追加。
  - `crates/meguri-core/src/layout.rs`: `LayoutCommand` の `Dwindle` / `Scrolling` 分割（`Preselect` は `DwindleCommand`）、`FiniteF64` 共有、完全語優先パーサ（`focus last` 衝突回避・`move ±Nw` 対応・`inhibit_scroll` 拡張）。
  - `crates/meguri-core/src/rule.rs` & `window_rule.rs`: 静的フィルタ限定 `LayoutRule`、`Static::ScrollingWidth`。
  - `crates/meguri-core/src/session.rs`: `meguriwm-session 4`（`tape` 行、v2/v3 互換、ドラッグ `lifted` テープ保存、`active_col` 再マップ）。
  - `crates/meguri-core/src/tiling/*`: `WorkspaceLayout` 抽象、`workspace_hidden` / `viewport_offscreen` 2 分割、`unparked()` 全 Scrolling 対応、`scroll_hints` side map、`Effect::FocusAndRelayout`、遅延マイグレーション、`navigate` 論理フレーム探索、ドラッグ 30% ルール、全 dispatcher、`report_min_width`。
- [ ] **Wave 2（`meguri-dock` 最小拡張 & `meguriwm` 配置・設定・API）**:
  - `crates/meguri-dock`: `clip.h` `radius <= 0` ピクセル揃え＋4 隅角丸マスク対応。
  - `crates/meguriwm/src/place/{mod,frame,motion,clip,attrs}.rs`: `PlacerCaps`（`can_transform`/`can_clip`）と動的 `animate` 分離、`viewport_clips` 単一所有、`PendingFrame` の `EntryRole` 応答照合、`StandIn`/`plate` の `viewport_clip` 交差、既存 `Sliding` 統合と `hidden()` ジャンプ回避、`CameraSpring` 駆動。
  - `crates/meguriwm/src/border/mod.rs` & `core/tiler/dress.rs`: `border::Placement::viewport_clip` による AppKit 側ボーダークリップ。
  - `crates/meguriwm/src/config/{value,settings}.rs` & `config/lua/{mod,rules,api,dispatch,objects}.rs`: Hyprland 9 キー + `gestures.scrolling.*` 2 キー + `meguriwm.scrolling.*`、`workspace_rule.layout`、`window_rule.scrolling_width`、`hl.get/set_scrolling_offset`、Hyprland 準拠 `win.layout`・`ws.tiled_layout`。
  - `crates/meguriwm/src/core/tiler/{mod,events,pointer}.rs`: `FocusTrigger` 3 段階＋`MouseDown` 保留/`MouseUp` 確定（`DRAG_SLOP`）、カメラアニメ中 FFM 抑止、初回 AX 応答での即時 `report_min_width`＋`AXMinimumSize` 先読み、ディスプレイ安定後の `area_changed`。
  - `crates/meguriwm/src/{query,ipc/dispatch,input,debug,msg}.rs` 更新。

#### Phase 1b: トラックパッド連続横スクロール & マウスホイール
- [ ] `crates/meguri-sys/src/input.rs`: `install_scroll_tap`（Scrolling ディスプレイ矩形照合・軸ロック・修飾離上継続 swallow・自動再有効化）および `MouseDown` / `MouseUp(dragged)` 通知。
- [ ] `crates/meguriwm/src/core/{inbox,tiler/pointer}.rs`: `ScrollGesture` ステートマシン（直近 60ms 線形回帰速度推定・ラバーバンド・慣性予測・グリッドスナップ・スワイプ中 `saver.update` 抑止）＋離散ホイール列送り。
- [ ] `crates/meguriwm/src/place/motion.rs`: `Follow::Scroll` 144Hz 追従（`PREFETCH_MARGIN` 含む）＋離上時 `CameraSpring` 起動。

#### Phase 2 / Phase 3
- [ ] Phase 2: `struts_left` / `struts_right`、CA `insert-hint`、ドラッグ端オートスクロール、レイアウト認識最大化／フルスクリーン、`centervisible`・`rowresize`。
- [ ] Phase 3: 3 本指独立ジェスチャ（`hl.gesture`）、`direction = left / up / down`、タブ列、Overview。

### 7.2 テスト計画

#### `crates/meguri-core` 単体・結合テスト
1. **`scrolling.rs` 単体テスト**:
   - Niri 統一式ギャップ（0.5×2 = `work.w`、1.0 = `work.w`、`struts`、border 控除）。
   - 相対カメラ不変条件（左側の挿入・削除・リサイズでアクティブ列・右側列の `screen_x` 不動）。
   - カメラワーク 4 モード（`OnOverflow` の `from_col` あり／なし、`Fit`、`Center` 真の中央、`ClampedCenter`）＋ 1 列単独組合せ。
   - `restore_on_close` の復帰および全忘却条件（フォーカス移動・左側挿入／削除・手動移動・`swapcol`/`movecol`/`consume`/`expel`）。
   - `inhibit_scroll`（`clamped_center` 貫通なし、明示操作は有効）。
   - `away_slots`（最小化・`Cmd+H` からの元列・元幅復帰、同列兄弟アンカー優先）。
   - `area_changed`（モニタ幅変化時の比率再計算と `active_col` 再収容）。
   - `observed_min_width` の拡張・`colresize` 時のみリセット・`respect_min_width = false`。
   - 静止時不変条件テスト: **すべての静止配置で中心＆面積過半が `bounds` 内（`crosses` 絶対偽）、隣接辺で静止 Peeking が発生しないこと、閾値 `HIDDEN_WITHIN = 3.0` 一致**。
   - `rest_frames()` が全列を自ディスプレイ `work` 内へ収めること（B3 回帰）。
   - 全 `ScrollingCommand` および `LayoutCommand::parse`（`focus last` vs `focus l`、`move 1` vs `move 0.5w`、`inhibit_scroll 0/false/off/1/true/on/toggle`、`Preselect` が `DwindleCommand` であること、master/monocle は引き続き `OtherLayout`）。
2. **`animation.rs` テスト**:
   - `CameraSpring`: 正負の物理初速での連続着地、`retarget` 時に距離変化しても物理速度 `v_phys` が連続保存されること、ゼロ距離＋非ゼロ初速のインパルス応答。
3. **`session.rs` テスト**:
   - `meguriwm-session 4` の `tree`/`tape` 混在往復、ドラッグ中 `lifted` テープ保存、欠損窓除外後の `active_col` 再マップ、別幅モニタ復元時の `Fit` 補正、v2/v3 互換読み込み、v1/v5・破損行の拒否。
4. **`tiling/tests/` 結合テスト**:
   - ワークスペース別混在（WS 1 = Scrolling, WS 2 = Dwindle）、静的 `LayoutRule` 適用と動的フィルタ（`w[tv1]` 等）拒否、設定リロードによる `lay_out` 時相互マイグレーション。
   - `workspace_hidden` vs `viewport_offscreen` の全呼び出し元回帰テスト（`act`, `unparked`, `navigate` 論理フレーム, `drag`, `query` の `mapped`/`offscreen`, `events`, `dress`）。
   - `Effect::FocusAndRelayout` の発火確認、非表示 WS の Offscreen 窓への `focuswindow` でスライド前にカメラが確定すること。
   - `window.move`（1 枚列移動 vs 複数枚列排出、端モニタフォールバック）、`window.swap`、`window.resize`、ドラッグ 30% ルール、特殊ワークスペース優先。

#### `crates/meguriwm`・`crates/meguri-dock` 単体・E2E テスト
5. **`meguri-dock` (`clip.h` / test host) テスト**:
   - `radius <= 0` の整数デバイスピクセル揃え、4 隅角丸マスク（左 2 隅のみ・右 2 隅のみ・全角丸）。
6. **`config/settings.rs`・`config/lua/tests.rs` テスト**:
   - Hyprland `scrolling.*` 9 キー + `gestures.scrolling.*` 2 キー + `meguriwm.scrolling.*` 読込、`focus_fit` 優先順位、`follow_focus` 範囲外値（`-1`→Off, `5`→Always）、`workspace_rule.layout` 動的フィルタ拒否、`window_rule.scrolling_width` クランプ、`hl.get/set_scrolling_offset`（特殊 WS 優先・非 Scrolling で `nil`/`false`）、`win.layout` Hyprland 実スキーマ一致、`ws.tiled_layout`。
7. **`place/` テスト**:
   - **M1 回帰テスト**: 同一バッチ内 `[wid: Reset]` + `[wid: Keep + Clip]` に対する `framed()` の `EntryRole` 応答照合で `episodes` と `viewport_clips` が正しく更新されること。
   - **B1 回帰テスト**: `(can_transform, can_clip, animate)` 全 4 組合せ（特に `animations = false` でも `GlobalClip` が効くこと、`can_transform = false` で `Follow::Scroll` が 144Hz `MOVE` を出さないこと、`animations = false → true` ライブ復帰）。
   - `StandIn`/`plate` の `viewport_clip` 交差、Offscreen ↔ Visible の `Sliding` 統合（`hidden()` 瞬時ジャンプしないこと）、`Follow::Scroll` での `PREFETCH_MARGIN` 窓の `Held` 保持とスワイプ中 `saver.update` 抑止。
8. **`ipc/dispatch.rs`・`input.rs`・`tools/fixture/` E2E**:
   - IPC `"layout"` / `"set_scrolling_offset"` / `DispatchEffect`、stdin `layoutmsg`、Scrolling E2E フィクスチャ追加（既存 `dwindle` E2E 無変更全通過）。

---

## 8. ドキュメント・既存機能への影響

実装完了時に以下を同期更新する。

- [docs/development/tiling.md](../development/tiling.md): Scrolling アルゴリズム・3 状態配置・自ディスプレイ不変条件・操作体系を追記。
- [docs/development/config.md](../development/config.md): `scrolling.*` 9 キー、`gestures.scrolling.*` 2 キー、`meguriwm.scrolling.*`、`workspace_rule.layout`、`window_rule.scrolling_width`、`hl.get/set_scrolling_offset`、`layout(msg)` の Scrolling 語彙を追記。
- [docs/development/workspace.md](../development/workspace.md): セッション v4（`tape` 行＋v2/v3 互換・ダウングレード注意）、`workspace_hidden` / `viewport_offscreen` 分離、SIGKILL 時の制約範囲を追記。
- [docs/development/animation.md](../development/animation.md): `CameraSpring`（1D 物理バネ）、`PlacerCaps` 分離、`Follow::Scroll` によるトラックパッド慣性スナップを追記。
- [docs/design/ipc.md](ipc.md): `"layout"` の Scrolling コマンド一覧、`"set_scrolling_offset"`、`DispatchEffect`（`FocusAndRelayout`）、`WorkspaceInfo.tiled_layout` / `WindowInfo.layout` / `WindowInfo.offscreen` を追記。
- [crates/meguriwm/src/msg.rs](../../crates/meguriwm/src/msg.rs): CLI ヘルプの `layout` 説明を Dwindle / Scrolling 両対応に更新。
