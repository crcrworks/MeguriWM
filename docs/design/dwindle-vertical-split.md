# Dwindle レイアウト縦方向分割設計

2026-11-24 作成（レビュー反映版）。対象仕様は Hyprland `CDwindleAlgorithm`（`hyprwm/Hyprland` `origin/main` `423da9690`、`src/layout/algorithm/tiled/dwindle/DwindleAlgorithm.{hpp,cpp}`）。

MeguriWM の Dwindle レイアウトに縦方向（上下）分割および分割方向の制御・保持を導入し、設定値・dispatcher・リサイズ・移動・セッション永続化の挙動を Hyprland に合わせるための設計をまとめる。

- 現在のレイアウト実装: [layout.rs](../../crates/meguri-core/src/layout.rs)、[tiling/mod.rs](../../crates/meguri-core/src/tiling/mod.rs)、[session.rs](../../crates/meguri-core/src/session.rs)
- タイリング仕様と既知の課題: [tiling.md](../development/tiling.md)、[workspace.md](../development/workspace.md)
- Lua 設定・dispatcher 仕様: [config.md](../development/config.md)、[binds.md](../research/hyprland-lua-config/binds.md)
- 外部 IPC 仕様: [ipc.md](ipc.md)
- 生成済みオプション定義: [options.rs](../../crates/meguriwm/src/config/options.rs)

---

## 1. 目的とスコープ

### 現状の課題

現在の `Dwindle`（[layout.rs](../../crates/meguri-core/src/layout.rs#L62-L69)）は `Node::Split { ratio, children }` に分割の向きを持たず、毎回の計算で `across(r) = r.size.width >= r.size.height`（[layout.rs](../../crates/meguri-core/src/layout.rs#L254-L257)）のみから左右・上下を決めている。

- 横長ディスプレイ（16:10 / 16:9 / 21:9）で 2 枚のウィンドウを上下に並べられない。
- `dwindle.*` の設定（`preserve_split`、`split_width_multiplier`、`smart_split` 等）は [options.rs](../../crates/meguriwm/src/config/options.rs#L157-L167) で型・範囲検証されるが、レイアウトへ一切渡されていない。
- `hl.dsp.layout(msg)`（Hyprland の `layoutmsg`）が未実装（[dispatch.rs](../../crates/meguriwm/src/config/lua/dispatch.rs#L18)）のため、`togglesplit` や `preselect d/u` で縦分割を指示できない。

### 目的

1. **ノード単位の分割方向保持**: Dwindle 木の各分割ノードとセッション永続化フォーマット（v3）に分割方向（`split_top`：`true` = 上下積みの縦分割、`false` = 左右並びの横分割）を持たせる。
2. **Hyprland 準拠の分割制御**: `dwindle.*` の分割関連設定 9 項目と、`layoutmsg`（`togglesplit`・`preselect`・`swapsplit`・`rotatesplit`・`splitratio`・`movetoroot`）を Hyprland と同じ優先順位・境界条件で動作させる。
3. **縦分割を含む操作の一貫性**: キーボードリサイズ、エッジドラッグリサイズ、方向移動（`window.move`）、入れ替え（`window.swap`）、ドラッグ持ち上げ／落とし、セッション保存・復元（v2 読み込み互換含む）、設定リロード（隠れたワークスペース含む）のすべてで縦分割が破綻なく動作すること。
4. **既定設定の整合と Hyprland 準拠の改善**: すべての新設定の既定値を Hyprland と一致させ、既存 E2E（[geometry.py](../../tools/fixture/tiling/geometry.py)）と通常の配置期待値を維持する。ただし、次の 2 点は Hyprland に合わせるため既定設定でも挙動が改善される（§2.5 に明記）:
   - 直接の葉の兄弟へ向かう `window.move` が兄弟を仕切り越しに反対側へ入れ替える。
   - 正方形の箱（`w == h`）への挿入時、前半／後半の選択が `p.y < c.y`（縦軸）基準になる。

### 非目標（スコープ外）

- **`dwindle.smart_resizing = false`**: 現在の MeguriWM は `smart_resizing = true` 相当の挙動のみ実装している。`false` 時のマウスドラッグ挙動は本設計のスコープ外とし、`USED` に追加せず既定外変更時の `NO_EFFECT` 通知を維持する。
- **`dwindle.special_scale_factor`**: Hyprland で `deprecated: true` のため対象外（`USED` に含めない）。
- **`window.pseudo`（擬似タイル）**: レイアウト内の擬似サイズ枠管理は別機能のため対象外。
- **`general.layout` の切替（master / scrolling / monocle 等）**: Dwindle 専用実装を維持する。他レイアウト向けの `layoutmsg` は `Dsp::Unsupported`（`LEFT_OUT` 通知）として既存設定を壊さない。
- **`movetoroot` のウィンドウセレクタ引数（`active*` 以外）**: MeguriWM の dispatcher 全体がフォーカス中ウィンドウのみを対象としている（[dispatch.rs](../../crates/meguriwm/src/config/lua/dispatch.rs#L157)）ため、セレクタ指定は `Unsupported` 扱いとする。

---

## 2. Hyprland Dwindle 仕様との対応および意図的な逸脱

Hyprland `CDwindleAlgorithm`（`DwindleAlgorithm.cpp`）の実ソースに基づく中核仕様を整理する。

### 2.1 用語と表現の対応

| 概念 | Hyprland (`SDwindleNodeData`) | MeguriWM (`layout.rs`) |
|---|---|---|
| 分割の向き | `bool splitTop`（`true` = 上下、`false` = 左右） | `split_top: Option<bool>`（`Some(true)` = 上下、`Some(false)` = 左右、`None` = セッション v2 からの未確定値） |
| 子の順序 | `children[0]` = 左または上、`children[1]` = 右または下 | `children[0]` / `children[1]`（同じ） |
| 分割比 | `float splitRatio`（範囲 `0.1..=1.9`、`1.0` が半々） | `ratio: f64`（範囲 `0.05..=0.95`、`0.5` が半々。`ratio = splitRatio * 0.5`） |
| 論理ボックス | `CBox box`（`gaps_out` 控除後、`gaps_in` 控除前） | `inset(area, gaps)` から再帰計算した `Rect`（同じ） |

### 2.2 向き保持の判定（`preserves_split`）

Hyprland `recalcSizePosRecursive`（L35-36）:

```cpp
if (!preserve_split && !smart_split && !precise_mouse_move)
    splitTop = box.h * split_width_multiplier > box.w;
```

これを MeguriWM では次のヘルパに集約する。

```rust
pub fn preserves_split(&self) -> bool {
    self.preserve_split || self.smart_split || self.precise_mouse_move
}
```

**重要な帰結（Hyprland 仕様どおり）**:
- `preserves_split() == false`（既定）のとき、再計算のたびにすべての分割ノードの `split_top` が `Some(box.h * split_width_multiplier > box.w)` で上書きされる。
  - そのため `togglesplit` や `rotatesplit` 90°/270° の向き反転、`preselect` の「向き」は直後の再計算で縦横比に戻り、**子の順番の変更のみ残る**。
  - 一方、`split_width_multiplier` を大きくする（例: `2.0`）と、`preserve_split = false` のままでも横長の箱（例: 1000×600、`600 * 2.0 > 1000`）で自動的に縦分割が選ばれる。
- `preserves_split() == true`（`preserve_split = true`、`smart_split = true`、`precise_mouse_move = true` のいずれか）のとき、確定済み（`Some(_)`）の `split_top` は再計算で上書きされず、`togglesplit`・`preselect u/d/l/r`・`rotatesplit`・`smart_split` で決まった縦/横分割がそのまま維持される。リサイズや兄弟削除で箱の縦横比が変わっても向きは反転しない。

### 2.3 挿入時と再計算時の等号境界

Hyprland ソースの等号境界をそのまま分離して実装する:
- **挿入時（`addTarget` L149-150）**: `SIDEBYSIDE = box.w > box.h * mult`、`splitTop = !SIDEBYSIDE`（すなわち `box.w <= box.h * mult` で縦分割）。
- **再計算時（`recalcSizePosRecursive` L36）**: `splitTop = box.h * mult > box.w`（すなわち `box.w == box.h * mult` は横分割）。

挿入直後に `sync_splits`（Hyprland の `calculateWorkspace()` に相当）を呼ぶ。
- `preserves_split() == false` のときは `sync_splits` が勝つため、正方形（`w == h`, `mult == 1.0`）の最終的な向きは横分割となり既存の配置テストと一致する。
- `preserves_split() == true` のときは `sync_splits` が確定済みノードを上書きしないため、挿入時の `w <= h * mult` がそのまま残る。

### 2.4 `dwindle.*` 設定の対象一覧（9 項目）

すべて [options.rs](../../crates/meguriwm/src/config/options.rs#L157-L167) に定義済みであり、`options.rs` の編集は不要。

| キー | 型・範囲（`options.rs`） | 既定 | `DwindleConfig` フィールド |
|---|---|---|---|
| `dwindle.preserve_split` | Bool | `false` | `preserve_split: bool` |
| `dwindle.smart_split` | Bool | `false` | `smart_split: bool` |
| `dwindle.precise_mouse_move` | Bool | `false` | `precise_mouse_move: bool` |
| `dwindle.split_width_multiplier` | Float `0.1..=3.0` | `1.0` | `split_width_multiplier: f64` |
| `dwindle.force_split` | Int `0..=2` (`follow_mouse`/`left`/`right`) | `0` | `force_split: ForceSplit` |
| `dwindle.default_split_ratio` | Float `0.1..=1.9` | `1.0` | `default_split_ratio: f64` |
| `dwindle.split_bias` | Int `0..=1` (`directional`/`current`) | `0` | `split_bias: SplitBias` |
| `dwindle.use_active_for_splits` | Bool | `true` | `use_active_for_splits: bool` |
| `dwindle.permanent_direction_override` | Bool | `false` | `permanent_direction_override: bool` |

### 2.5 Hyprland との意図的な逸脱・既定挙動の変化

1. **`move_toward`（葉兄弟オーバーライド）と `preselect` の独立性（意図的な逸脱）**:
   - Hyprland は `moveTargetInDirection` の葉兄弟オーバーライドにワークスペース共有メンバー `m_overrideDirection` を使う（L586）ため、`permanent_direction_override = false` なら保留中の `preselect` が消え、`true` なら移動方向で上書きされて残る。
   - MeguriWM では葉兄弟へ向かう `move_toward` のオーバーライドをその 1 回の挿入だけのローカル引数として渡し、`Tiling.preselect` には触れない（葉兄弟でない別のウィンドウへの移動では、Hyprland と同じく保留中の `preselect` が適用・消費される）。ユーザーの `preselect` 設定を兄弟入替で意図せず破壊しないための改善とする。
2. **`hl.dsp.layout` のエラー検出タイミング（意図的な逸脱）**:
   - Hyprland は factory 時点では文字列型のみ検証し、dwindle の文法エラーは実行時に返す。
   - MeguriWM では他レイアウト向けメッセージと `movetoroot` セレクタを `Dsp::Unsupported`（`LEFT_OUT` 通知、既存設定の互換維持）とし、dwindle として書式が壊れているものは読込時エラー（`error(lua, ...)` + `nil`）にして設定ミスを即座に検出する。
   - また `hl.dispatch` の `Dsp::Command` は非同期配送のため、単独ウィンドウ時の `togglesplit` / `swapsplit` 等も `window.swap` / `focus` と同じく `{ ok = true }` を返す。
3. **トークン分割と数値パース（意図的な逸脱）**:
   - Hyprland の `CVarList2(sv, 0, ' ')` と `stoi`/`stof` は連続空白を空トークンとしてエラーにしつつ、`90abc`・`0.2x` や `NaN` を受理する。
   - MeguriWM は `split(' ').filter(|s| !s.is_empty())` で連続空白を許容し、数値は Rust の厳密な `str::parse` と `is_finite()` で検証する（`90abc` や `NaN`/`inf` を拒否）。
4. **`use_active_for_splits = false` の対象選定（軽微な差）**:
   - Hyprland は対象ワークスペースがフォーカス中モニタで表示中のときのみカーソル下のウィンドウを選び、ギャップ上や非表示時は `getFirstNode()` を使う（L88-127）。
   - MeguriWM は既存の `distance_to` によりポインタに最も近い葉（ボックス内なら `0.0` でカーソル下の葉）を選び、ポインタがなければ `near` → `last_leaf()` にフォールバックする。
5. **空ワークスペースでの `preselect` の寿命（意図的な逸脱）**:
   - Hyprland はワークスペース消滅時に `m_overrideDirection` も消える。MeguriWM は `Tiling.preselect` に保持するため、空のワークスペースで `preselect d` してからウィンドウを 2 枚開く手順でも維持される。
6. **既定設定での 2 つの改善（Hyprland 準拠化）**:
   - 2 枚並び `A | B` で `B` に `Move(Left)` を送る等、直接の葉の兄弟へ向かう `move_toward` が `B | A` に入れ替わるようになる（従来は実質 no-op）。
   - 正方形の箱（`w == h`）へポインタ付きで挿入するとき、前半／後半の判定が `insert_split_top`（`true`）により `p.y < c.y` になる（従来は `w >= h` で `p.x < c.x`）。

---

## 3. `meguri-core` 設計

### 3.1 `crates/meguri-core/src/layout.rs`

#### 設定型

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ForceSplit {
    #[default]
    FollowMouse = 0,
    Left = 1,
    Right = 2,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SplitBias {
    #[default]
    Directional = 0,
    Current = 1,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DwindleConfig {
    pub preserve_split: bool,
    pub smart_split: bool,
    pub precise_mouse_move: bool,
    pub split_width_multiplier: f64,
    pub force_split: ForceSplit,
    pub default_split_ratio: f64,
    pub split_bias: SplitBias,
    pub use_active_for_splits: bool,
    pub permanent_direction_override: bool,
}
```

- `Default`: `split_width_multiplier: 1.0`, `default_split_ratio: 1.0`, `use_active_for_splits: true`, 他は `false` / `FollowMouse` / `Directional`。
- `ForceSplit::from_number(i64) -> Self`（`1 => Left`, `2 => Right`, `_ => FollowMouse`）と `SplitBias::from_number(i64) -> Self`（`1 => Current`, `_ => Directional`）。
- `DwindleConfig`・`ForceSplit`・`SplitBias`・`LayoutCommand`・`SplitRatioArg`・`LayoutMsgError`・`UnsupportedLayoutMsg`・`InsertOptions` を `crates/meguri-core/src/lib.rs` から公開再エクスポートする。

#### `LayoutCommand` と `Command: Copy + Eq` の維持

`Command`（[tiling/types.rs](../../crates/meguri-core/src/tiling/types.rs#L129)）は `Clone, Copy, Debug, PartialEq, Eq` を導出している（`input::Line` は `Clone, Copy, Debug, PartialEq`）。`splitratio` の浮動小数点引数を `Command` に載せつつ `Copy + Eq` と完全な精度を両立するため、正規化済み有限 `f64` のビット表現ラッパを定義する。

```rust
/// Finite `f64` stored in canonical IEEE 754 bits (`-0.0` normalized to `+0.0`)
/// so `LayoutCommand` and `Command` remain `Copy + Eq`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitRatioArg(u64);

impl SplitRatioArg {
    pub fn new(value: f64) -> Option<Self> {
        if !value.is_finite() {
            return None;
        }
        let normalized = if value == 0.0 { 0.0 } else { value };
        Some(Self(normalized.to_bits()))
    }

    pub fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutCommand {
    ToggleSplit,
    SwapSplit,
    /// Clockwise quarter-turns in `0..4`, from `(angle / 90).rem_euclid(4)`.
    RotateSplit(u8),
    /// `None` resets an existing preselect.
    Preselect(Option<Direction>),
    /// Value is in Hyprland's `0.1..=1.9` splitRatio scale.
    SplitRatio {
        value: SplitRatioArg,
        exact: bool,
    },
    MoveToRoot {
        unstable: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnsupportedLayoutMsg {
    /// Window selector in `movetoroot` (anything other than empty or `active*`).
    WindowSelector,
    /// Known Hyprland layoutmsg for another layout (master / scrolling / monocle).
    OtherLayout,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayoutMsgError {
    /// Invalid dwindle message or argument.
    Invalid(String),
    /// Valid Hyprland syntax not supported by MeguriWM; callers format their own wording.
    Unsupported(UnsupportedLayoutMsg),
}
```

#### `LayoutCommand::parse(msg: &str) -> Result<LayoutCommand, LayoutMsgError>`

Lua・IPC・stdin の 3 入口で共通利用する単一パーサ。`msg.split(' ').filter(|s| !s.is_empty())` でトークン列 `args` を得る。

| `args[0]` | 引数規則（Hyprland `DwindleAlgorithm.cpp:676-767` 準拠） | パース結果 / エラー |
|---|---|---|
| `togglesplit` | 余分な引数は無視する（Hyprland L681 と同じ） | `Ok(ToggleSplit)` |
| `swapsplit` | 同上 | `Ok(SwapSplit)` |
| `rotatesplit` | `args.get(1)` 省略時は `angle = 90`。指定時は `i32` として厳密パース。`steps = (angle / 90).rem_euclid(4) as u8` | 非整数 → `Invalid("Invalid angle argument")` |
| `preselect` | `args.get(1)` 必須。先頭 1 文字を**大文字小文字区別あり**で判定: `'u' \| 't'` → `Some(Up)`、`'d' \| 'b'` → `Some(Down)`、`'r'` → `Some(Right)`、`'l'` → `Some(Left)`、それ以外の文字（`'U'` 等含む）→ `None`（解除） | 欠落 → `Invalid("No direction for preselect")` |
| `splitratio` | **`<val> [exact...]` のみ**（Hyprland L750-751 準拠。`splitratio exact <val>` は master の `mfact` 形式でありエラー）。`args[1]` を有限 `f64` としてパース（`+0.2` / `-0.2` / `1.5` 受理）。`exact = args.get(2).is_some_and(|s| s.starts_with("exact"))`（3 語目がそれ以外なら相対値） | `args[1]` 欠落 → `Invalid("splitratio requires an arg")` / 非有限・非数値 → `Invalid(format!("failed to parse \"{arg}\" as a delta"))` |
| `movetoroot` | Hyprland L708-714 / Wiki 準拠: `args[1]` はウィンドウセレクタ、`args[2]` が `"unstable"` のときのみ unstable。`args.get(1)` が `None` または `s.starts_with("active")` ならフォーカス中ウィンドウ対象、`unstable = args.get(2) == Some(&"unstable")`（例: `movetoroot`、`movetoroot active`、`movetoroot active unstable`）。その他の `args[1]`（単独の `movetoroot unstable` 含む）→ `Unsupported(WindowSelector)` | `Ok(MoveToRoot { unstable })` / `Unsupported(WindowSelector)` |
| 他レイアウト既知コマンド | master / monocle（`swapwithmaster`, `focusmaster`, `cyclenext`, `cycleprev`, `swapnext`, `swapprev`, `addmaster`, `removemaster`, `orientationleft`, `orientationright`, `orientationtop`, `orientationbottom`, `orientationcenter`, `orientationnext`, `orientationprev`, `orientationcycle`, `mfact`, `rollnext`, `rollprev`）、scrolling（`move`, `colresize`, `fit`, `focus`, `promote`, `expel`, `consume`, `consume_or_expel`, `swapcol`, `center`, `inhibit_scroll`, `fit_into_view`） | `Unsupported(OtherLayout)` |
| その他（空文字含む） | — | `Invalid(format!("Unknown dwindle layoutmsg: {msg}"))` |

#### 木と `Shape` の変更

```rust
#[derive(Clone, Debug, PartialEq)]
enum Node {
    Leaf(WindowId),
    Split {
        ratio: f64,
        /// `Some(true)` = stacked top/bottom (Hyprland `splitTop`),
        /// `Some(false)` = side-by-side left/right,
        /// `None` = loaded from session v2 and resolved on first `sync_splits`.
        split_top: Option<bool>,
        children: Box<[Node; 2]>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Window(WindowId),
    Split {
        ratio: f64,
        /// `None` only when deserialized from a legacy v2 session file.
        split_top: Option<bool>,
        parts: Box<[Shape; 2]>,
    },
}
```

#### 実効向き計算と `sync_splits`

```rust
fn recalc_split_top(r: Rect, mult: f64) -> bool {
    r.size.height * mult > r.size.width
}

fn insert_split_top(r: Rect, mult: f64) -> bool {
    !(r.size.width > r.size.height * mult)
}

fn effective_split_top(r: Rect, stored: Option<bool>, cfg: &DwindleConfig) -> bool {
    if cfg.preserves_split() {
        stored.unwrap_or_else(|| recalc_split_top(r, cfg.split_width_multiplier))
    } else {
        recalc_split_top(r, cfg.split_width_multiplier)
    }
}
```

- `halves(r: Rect, ratio: f64, split_top: bool) -> (Rect, Rect)`:
  `!split_top` で左右分割（`first = r.size.width * ratio`）、`split_top` で上下分割（`first = r.size.height * ratio`）。
- `Dwindle::sync_splits(&mut self, area: Rect, gaps: Gaps, cfg: &DwindleConfig)`:
  - **空領域ガード**: `let work = inset(area, gaps); if work.size.width <= 0.0 || work.size.height <= 0.0 { return; }`（外れたディスプレイや 0×0 領域で既存の `split_top` を破壊しない）。
  - トップダウンに走査する。各 `Node::Split` で:
    - `!cfg.preserves_split()` または `split_top.is_none()`（v2 復元直後の未確定ノード）なら `*split_top = Some(recalc_split_top(r, cfg.split_width_multiplier))` を書き込む。
    - 確定した向き `top` で `halves(r, *ratio, top)` を計算し、子へ再帰する。
  - これにより、`preserves_split() == true` の環境でセッション v2 を読み込んだ場合も、初回レイアウト時に 1 度だけ縦横比から向きが確定し、以後はその向きが保持される。
- `Node::boxes`・`Node::resize`・`Node::path` のすべてが `effective_split_top(r, *split_top, cfg)` を用いる。
- `Step` は実効 `split_top: bool` を保持し、`Step::across(&self)` は `!self.split_top` を返す。`Step::span`・`Step::makes`・`Step::gap`・`edge`・`set_edge` はすべて縦分割・横分割の双方に自動で整合する。

#### `Dwindle::insert` アルゴリズム（Hyprland `addTarget` 準拠）

```rust
#[derive(Clone, Copy, Debug, Default)]
pub struct InsertOptions {
    pub near: Option<WindowId>,
    pub pointer: Option<Point>,
    pub override_dir: Option<Direction>,
    pub is_drag: bool,
    pub has_focal: bool,
}
```

`pub fn insert(&mut self, id: WindowId, opts: InsertOptions, area: Rect, gaps: Gaps, cfg: &DwindleConfig) -> bool`（戻り値: **新しい分割ノードを作成したか**。空木への 1 枚目挿入や重複 ID は `false`）:

1. `self.contains(id)` なら `false`。
2. `self.root` が `None` なら `self.root = Some(Node::Leaf(id))` として `false` を返す（1 枚目の挿入では `preselect` を消費しない）。
3. `work = inset(area, gaps)` に対して `root.boxes(work, cfg, &mut boxes)` で現在の葉ボックス一覧を求める。
4. 分割対象 `near`（Hyprland の `OPENINGON`）を選ぶ:
   - `opts.has_focal || opts.is_drag` のとき: `pointer` に最も近い葉 → `opts.near`（木内にあれば）→ `last_leaf()`。
   - それ以外で `cfg.use_active_for_splits == true` のとき: `opts.near`（木内にあれば）→ `pointer` に最も近い葉 → `last_leaf()`。
   - それ以外（`cfg.use_active_for_splits == false`）のとき: `pointer` に最も近い葉 → `opts.near`（木内にあれば）→ `last_leaf()`。
5. 選んだ `near` のボックス `b`（中心 `c = b.center()`）から `(split_top, first)` を次の優先順で決定する:
   1. **`opts.override_dir` が `Some(dir)`**:
      - `Up` → `(true, true)`（`[new, old]`）
      - `Down` → `(true, false)`（`[old, new]`）
      - `Left` → `(false, true)`（`[new, old]`）
      - `Right` → `(false, false)`（`[old, new]`）
   2. **`(cfg.smart_split || (opts.is_drag && cfg.precise_mouse_move))` かつ `opts.pointer == Some(p)`**:
      - `dx = p.x - c.x`, `dy = p.y - c.y`
      - 対角線判定: `let horizontal = dy.abs() * b.size.width < dx.abs() * b.size.height;`
        （Hyprland の `std::abs(dy / dx) < b.h / b.w` と同値。`dx == 0, dy != 0` や `dx == 0, dy == 0` でも `horizontal == false` かつ `dy <= 0.0` で上半分 `first = true`。）
      - `horizontal == true` → `(false, dx <= 0.0)`
      - `horizontal == false` → `(true, dy <= 0.0)`
   3. **`cfg.force_split == ForceSplit::FollowMouse || opts.has_focal || opts.is_drag`**:
      - `let split_top = insert_split_top(b, cfg.split_width_multiplier);`
      - `let first = opts.pointer.is_some_and(|p| if split_top { p.y < c.y } else { p.x < c.x });`
   4. **`cfg.force_split == ForceSplit::Left`**:
      - `(insert_split_top(b, cfg.split_width_multiplier), true)`
   5. **`cfg.force_split == ForceSplit::Right`**:
      - `(insert_split_top(b, cfg.split_width_multiplier), false)`
6. 初期分割比 `ratio` の決定:
   - `let mut ratio = (cfg.default_split_ratio * 0.5).clamp(MIN_RATIO, MAX_RATIO);`
   - `if cfg.split_bias == SplitBias::Current && first { ratio = (1.0 - ratio).clamp(MIN_RATIO, MAX_RATIO); }`
7. `root.split(near, id, first, Some(split_top), ratio)` で新しい `Node::Split` を作る。
8. `self.sync_splits(area, gaps, cfg)` を呼ぶ（`work` が有効なら、`preserves_split() == false` で `recalc_split_top` を適用）。
9. `true` を返す。

#### `Dwindle` のレイアウトメッセージ操作

すべての操作は、レイアウトが実際に変化したかどうかを `bool` で返す。

1. **`toggle_split(&mut self, id: WindowId, area: Rect, gaps: Gaps, cfg: &DwindleConfig) -> bool`**:
   - `id` の直接の親 `Node::Split` とその変更前実効向き `before` を取得（単独葉または未存在なら `false`）。
   - `*split_top = Some(!before)` を設定し、`self.sync_splits(area, gaps, cfg)` を実行。
   - 実行後の実効向きが `before` と異なれば `true`（`preserves_split() == false` では `sync_splits` で元に戻るため `false`）。
2. **`swap_split(&mut self, id: WindowId) -> bool`**:
   - `id` の直接の親 `Node::Split` で `children.swap(0, 1)`。`ratio` と `split_top` は変更しない。`preserves_split` に関係なく `true`。
3. **`rotate_split(&mut self, id: WindowId, quarter_turns: u8, area: Rect, gaps: Gaps, cfg: &DwindleConfig) -> bool`**:
   - `let turns = quarter_turns % 4; if turns == 0 { return false; }`
   - `id` の直接の親 `Node::Split` の変更前実効向き `was_top` を取得し、子入替の有無 `swapped` を記録:
     - `1` (90°): `if was_top { children.swap(0, 1); swapped = true; } *split_top = Some(!was_top);`
     - `2` (180°): `children.swap(0, 1); swapped = true;`
     - `3` (270°): `if !was_top { children.swap(0, 1); swapped = true; } *split_top = Some(!was_top);`
   - `self.sync_splits(area, gaps, cfg)` を実行。`swapped` または実行後の実効向き `!= was_top` なら `true`。
4. **`split_ratio(&mut self, id: WindowId, value: f64, exact: bool, area: Rect, gaps: Gaps, cfg: &DwindleConfig) -> bool`**:
   - `id` の直接の親 `Node::Split` の `ratio` に対し:
     - `exact == true`: `new = (value * 0.5).clamp(MIN_RATIO, MAX_RATIO)`
     - `exact == false`: `new = (*ratio + value * 0.5).clamp(MIN_RATIO, MAX_RATIO)`
   - `new == *ratio` なら `false`。更新後に `self.sync_splits(area, gaps, cfg)` を呼び `true`。
5. **`move_to_root(&mut self, id: WindowId, unstable: bool, area: Rect, gaps: Gaps, cfg: &DwindleConfig) -> bool`**:
   - 根が `Node::Split { children, .. }` でない（単独葉または空）なら `false`。
   - `id` が `children[0]` / `children[1]` のどちら側（`side`）にあるか調べる（なければ `false`）。
   - **直接の根の子である場合（`children[side] == Node::Leaf(id)`）**: `unstable` の値にかかわらず `false`（Hyprland `DwindleAlgorithm.cpp:843-845` および Wiki と一致）。
   - **根より深い位置にある場合**:
     - `other = std::mem::replace(&mut children[1 - side], Node::Leaf(id))` を取り出し、`children[side]` 内の `Node::Leaf(id)` を `other` で置換する。
     - `if !unstable { children.swap(0, 1); }`（`id` を元の `side` 側へ戻す）。
     - `self.sync_splits(area, gaps, cfg)` を呼び `true`。
6. **`sibling_in_direction(&self, id: WindowId, dir: Direction, area: Rect, gaps: Gaps, cfg: &DwindleConfig) -> bool`**:
   - `id` の直接の親 `Split`（実効 `split_top`）と兄弟ノードを調べる。
   - 兄弟が `Node::Leaf(_)` かつ `dir` が `id` から兄弟側の仕切りへ向かう方向なら `true`:
     - `split_top == true`: `(id is child[1] && dir == Up) || (id is child[0] && dir == Down)`
     - `split_top == false`: `(id is child[1] && dir == Left) || (id is child[0] && dir == Right)`

#### `remove`・`resize`・`set_edge` での同期方針

- **`remove(&mut self, id: WindowId) -> bool`**: シグネチャを変えず木から葉を抜き兄弟を繰り上げるだけとする。保存 `split_top` の再同期は `Tiling::lay_out` が接続ディスプレイ上の**全ワークスペース（表示中・非表示とも）**に対して毎フレーム行う（§3.3）。`Dwindle` 単体利用でも `layout` は `effective_split_top` を使うため常に整合する。
- **`resize(&mut self, id, area, gaps, cfg, dx, dy)` / `set_edge(&mut self, id, area, gaps, cfg, side, to)`**: `area`/`gaps`/`cfg` を受け取るため、変更成功後に `self.sync_splits(area, gaps, cfg)` を呼ぶ。

---

### 3.2 `crates/meguri-core/src/session.rs`

アップグレード時のワークスペース割当・モニタ配置（`homes`/`shown`）を失わないため、**書き出しは v3、読み込みは v2 と v3 の両方に対応**する。

- `HEADER`: `"meguriwm-session 3"`（書き出し時）。
- 読み込みヘッダ判定:
  - `"meguriwm-session 3"` → `version = 3`
  - `"meguriwm-session 2"` → `version = 2`
  - その他（v1、v4 等）→ `None`（拒否）
- `write_shape`（常に v3 形式）:
  - `Shape::Split { ratio, split_top: Some(true), parts }` → `" sv{ratio}"`
  - `Shape::Split { ratio, split_top: Some(false) | None, parts }` → `" sh{ratio}"`
- `read_shape(words, version)`:
  - `version == 3`: `"sh"` → `Some(false)`、`"sv"` → `Some(true)`（旧 `"s{ratio}"` は拒否し、v3 の破損検出を維持）。
  - `version == 2`: `"s"` → `split_top: None`（初回 `sync_splits` で縦横比から 1 回だけ確定）。
- `session.rs` 既存テストの更新:
  - `anything_else_is_refused` の拒否ヘッダを `"meguriwm-session 1\n"` / `"meguriwm-session 4\n"` に変更。
  - 破損木・非有限・深さ超過のテストケース（[session.rs](../../crates/meguri-core/src/session.rs#L470-L476)）を v3 形式の `sh`/`sv` に書き直し、意図した検証経路が引き続き通ることを保証する。
  - v2 セッションの読み込み互換テストを追加する。

---

### 3.3 `crates/meguri-core/src/tiling/`

#### `tiling/types.rs`

- `TilingConfig` に `pub dwindle: DwindleConfig` を追加（`#[derive(Default)]`）。
- `Command` に `Layout(LayoutCommand)` を追加（`Clone, Copy, Debug, PartialEq, Eq` を維持）。

#### `tiling/mod.rs`

- `Tiling` に `preselect: BTreeMap<Workspace, Direction>` を追加する（空ワークスペースの `trees` 削除で消えないように独立保持）。
- **`Tiling::lay_out(&mut self, world)` での全ワークスペース同期**:
  - 表示中ワークスペースのループ（`number.map(Workspace::numbered).into_iter().chain(open)`）と、既存の非表示ワークスペースループ（[tiling/mod.rs](../../crates/meguri-core/src/tiling/mod.rs#L376-L397)）の両方で、先に `let gaps = self.gaps_of(ws);` を計算してから `self.trees.get_mut(&ws)` を取得し、`tree.dwindle.sync_splits(area, gaps, &self.config.dwindle)` を呼ぶ（`gaps_of` を先に評価することで可変借用競合を避ける）。
  - これにより:
    - 隠れたワークスペースでウィンドウが閉じた後に `preserve_split` を `false → true` へリロードしても古い `split_top` が残らない。
    - `Tiling::session()` が隠れたワークスペースを含めて正確な `sh`/`sv` を書き出せる。
    - セッション v2 読み込み直後の `split_top: None` も初回 `lay_out` で全ワークスペース確定する。
- **`Tiling::insert` / `Tiling::insert_with`**:
  - clippy の `too_many_arguments`（上限 7）を避けるため、ヘルパは `fn insert_with(&mut self, world: &World, ws: Workspace, id: WindowId, opts: InsertOptions)` とする（`self` 含め 5 引数）。
  - `opts.override_dir` が `None` のとき、`self.preselect.get(&ws).copied()` を `override_dir` に補完してフラグ `used_preselect = true` とする（`move_toward` から明示 `Some(dir)` が来た場合は `self.preselect` に触れない）。
  - `let split = tree.dwindle.insert(id, opts, area, gaps, &self.config.dwindle);`
  - `if split && used_preselect && !self.config.dwindle.permanent_direction_override { self.preselect.remove(&ws); }`
- **`Tiling::command` と `Tiling::act`（`settle()` の確実な実行）**:
  - `Tiling::command` の早期分岐（`subject` 必須チェック前）に入れるのは **`Command::Layout(LayoutCommand::Preselect(dir))` のみ**:
    - 対象ワークスペース: `subject.and_then(|id| self.workspace_of(id))`、なければ `self.command_monitor(world, None).and_then(|m| self.active(m))`（special 優先）。
    - `Some(d)` で `self.preselect.insert(ws, d)`、`None` で `self.preselect.remove(&ws)`。`Effect::None` を返す。
  - **残りの `Command::Layout(cmd)`（`ToggleSplit`, `SwapSplit`, `RotateSplit`, `SplitRatio`, `MoveToRoot`）は `Tiling::act` に通す**:
    - `Tiling::command` 側の `subject` 解決、`act()` の `in_scope`・`is_parked` チェック、および実行後の `self.settle(before)` / `self.settle(after)`（[tiling/mod.rs](../../crates/meguri-core/src/tiling/mod.rs#L564-L570)）が既存コマンドと完全に同じ経路で効く。
    - これにより、セッション復元中（最小化ウィンドウ等で `saved.shapes` が残っている間）に `togglesplit` 等を実行しても `settle` で保存形状が確定解除され、次の `update()` の `reshape()` で巻き戻されない。
    - `act()` 内の `self.layout_command(world, subject, cmd)` は `self.placed.get(&subject)` と `area_of_ws` を確認し、該当 `tree.dwindle` メソッドが `true` を返したら `Effect::Relayout`、それ以外は `Effect::None` を返す。

#### `tiling/navigate.rs`（`move_toward`）

- 同一ワークスペース内移動（`to == ws`）で `tree.dwindle.remove(subject)` の**直前**に `area_of_ws(world, ws)` と `gaps_of(ws)` を用いて `tree.dwindle.sibling_in_direction(subject, dir, area, gaps, &self.config.dwindle)` を調べる。
- `true` なら `override_dir = Some(dir)`、そうでなければ `None` とし、`remove` 後に `self.insert_with(world, to, subject, InsertOptions { near: None, pointer: Some(focal), override_dir, is_drag: false, has_focal: true })` を呼ぶ。
- `preserve_split = true` で縦分割された上下のウィンドウを `Move(Up)` / `Move(Down)` したとき、横長モニタ上でも横分割へ反転せず上下が入れ替わる。

#### `tiling/drag.rs`

- `end_drag` でのタイル落とし込みを `self.insert_with(world, ws, m.id, InsertOptions { near: None, pointer: Some(m.at), override_dir: None, is_drag: true, has_focal: false })` とする。
- `begin_resize` の `edge()` および `resize_to` の `set_edge()` に `&self.config.dwindle` を渡す。
- ドラッグ中に持ち上げられたタイルの `self.drag.lifted`（`Tiling::session()` がドラッグ中のセッション保存に利用）は `Shape` を介して `split_top` をそのまま保持する。

---

## 4. `meguriwm` 配線設計

### 4.1 `crates/meguriwm/src/config/settings.rs`

- `USED` 配列（現在 37 件）に 2.4 節の 9 キーを追加（計 46 件）。
- `config::Settings` に `pub dwindle: DwindleConfig` を追加（`Settings: PartialEq` を維持）。
- `settings()` 内で `store` から 9 項目を読み出す:
  - bool 5 項目: `store.bool("dwindle.*")`
  - int 2 項目: `ForceSplit::from_number(store.int("dwindle.force_split"))`、`SplitBias::from_number(store.int("dwindle.split_bias"))`
  - float 2 項目（`split_width_multiplier`、`default_split_ratio`）: [settings.rs](../../crates/meguriwm/src/config/settings.rs#L309-L331) と同じ慣例で `v.is_finite()` を検証し、非有限なら `note(format!("{key} = {v} (not a number: 1 is used)"))` を出して既定値 `1.0` にフォールバックする（`Settings` への `NaN` 混入を防止）。

### 4.2 `crates/meguriwm/src/core/tiler/mod.rs`・`crates/meguriwm/src/debug.rs`

- `Tiler::configure`（[core/tiler/mod.rs](../../crates/meguriwm/src/core/tiler/mod.rs#L203-L211)）で `TilingConfig` に `dwindle: settings.dwindle` を渡す。既存の末尾 `lay_out_again()` で即座に再配置が走る。
- `command_label`（[debug.rs](../../crates/meguriwm/src/debug.rs#L450-L493)）の網羅 `match` に `Command::Layout(cmd)` のラベルを追加する（例: `"layoutmsg-togglesplit"`, `"layoutmsg-swapsplit"`, `"layoutmsg-rotatesplit"`, `"layoutmsg-preselect-u/d/l/r/clear"`, `"layoutmsg-splitratio"`, `"layoutmsg-movetoroot"`）。

### 4.3 Lua dispatcher: `hl.dsp.layout(msg)`

対象ファイル: [config/lua/dispatch.rs](../../crates/meguriwm/src/config/lua/dispatch.rs)

- `FACTORIES` の index 8（[dispatch.rs](../../crates/meguriwm/src/config/lua/dispatch.rs#L18)）の `("layout", None)` を `("layout", Some(layout))` に変更する。
- `layout(lua, args)` の処理:
  1. `if !at_most(lua, "hl.layout", &args, 1) { return Ok(Value::Nil); }`
  2. `let Some(msg) = args.front().and_then(string_of) else { error(lua, "hl.layout: expected message as first argument"); return Ok(Value::Nil); };`
  3. `LayoutCommand::parse(&msg)` の結果に応じた分岐:
     - `Ok(cmd)` → `dispatcher(lua, Dsp::Command(Command::Layout(cmd)), "layout")`
     - `Err(LayoutMsgError::Unsupported(UnsupportedLayoutMsg::WindowSelector))` → `unsupported(lua, WINDOW_SELECTORS, "layout")`
     - `Err(LayoutMsgError::Unsupported(UnsupportedLayoutMsg::OtherLayout))` → `unsupported(lua, "layout messages for layouts other than dwindle", "layout")`
     - `Err(LayoutMsgError::Invalid(reason))` → `error(lua, format!("hl.layout: {reason}")); Ok(Value::Nil)`
- `Dsp` enum・`keymap.rs`・`input.rs` の `Dsp` 消費側は既存の `Dsp::Command` / `Dsp::Unsupported` をそのまま使うため変更不要。

### 4.4 IPC dispatcher: `"layout"`

対象ファイル: [ipc/dispatch.rs](../../crates/meguriwm/src/ipc/dispatch.rs)

- `match req.name.as_str()` に `"layout"` を追加する。
- 引数スキーマ（Hyprland の位置引数名 `layout(msg)` と `submap(name)` の慣例に揃える）:
  - `msg`: 必須文字列（`MAX_LAYOUT_MSG = 256` バイト上限。欠落・非文字列・上限超過は `ErrorCode::InvalidArgs`）。
  - `id`: 任意 `WindowId`（`a.window_id("id")?`）。`Action::Core { command: Command::Layout(cmd), subject }` を返す。
- `LayoutCommand::parse(msg)` のエラー変換:
  - `Err(LayoutMsgError::Invalid(e))` → `(ErrorCode::InvalidArgs, e)`
  - `Err(LayoutMsgError::Unsupported(UnsupportedLayoutMsg::WindowSelector))` → `(ErrorCode::Unavailable, "window selectors are not supported; pass `id` instead".into())`
  - `Err(LayoutMsgError::Unsupported(UnsupportedLayoutMsg::OtherLayout))` → `(ErrorCode::Unavailable, "only dwindle layout messages are supported".into())`
- `Action::Core` を使うため `ipc/server.rs` の変更は不要。

### 4.5 stdin コマンド: `layoutmsg`

対象ファイル: [input.rs](../../crates/meguriwm/src/input.rs)

- `parse(line)` の verb に `"layoutmsg"` を追加し、未知 verb エラー文の一覧にも `layoutmsg` を追記する。
- **書式**: `layoutmsg [wid] <msg...>`
  - `layoutmsg` のメッセージ動詞（`togglesplit`, `preselect`, `rotatesplit`, `splitratio`, `swapsplit`, `movetoroot` 等）はどれも数字で始まらないため、先頭トークンが `u32`（`WindowId`）として解釈できれば `subject = Some(WindowId(id))` として消費し、残りの文字列全体を `LayoutCommand::parse` に渡す。
  - これにより、`layoutmsg rotatesplit 90` や `layoutmsg splitratio 1.5 exact` の数値引数と曖昧にならず、かつ他 verb と同じく E2E や手入力から対象 `WindowId` を指定できる。
  - 残りが空ならエラーを返す。

---

## 5. ドキュメント・CLI ヘルプ・E2E フィクスチャへの影響

- [docs/development/tiling.md](../development/tiling.md):
  - Dwindle 節（`:61-82`, `:106`）に `split_top`・`dwindle.*` 設定 9 項目（`use_active_for_splits = false` の挙動差含む）・`layoutmsg`・`move_toward` 兄弟入替・`preselect` 寿命を反映。
  - 既知の課題（`:383`, `:386`）から実装済み項目を外し、未実装項目（`smart_resizing = false`・`pseudo`・他レイアウト）を正確に残す。
- [docs/development/config.md](../development/config.md):
  - 有効設定キー表（`:84-102`）に `dwindle.*` 9 項目を追加。
  - dispatcher 表（`:216-237`）に `layout(msg)` を追加し、`:397` の記述（外した一覧から `layout` を削除、バインド数 27 → 28 確認）を更新。
- [docs/development/workspace.md](../development/workspace.md):
  - セッションファイル形式節（`:200-228`）を v3（`sh`/`sv`、v2 読み込み互換あり）へ更新。
- [docs/design/ipc.md](ipc.md):
  - §5.2 の dispatcher 表（`:262-278`）に `"layout"`（`{ "msg", "id"? }`）を追加。
- [crates/meguriwm/src/msg.rs](../../crates/meguriwm/src/msg.rs):
  - ヘルプ表示（`:56` 付近）の dispatcher 一覧に `layout` を反映。
- [tools/fixture/tiling/geometry.py](../../tools/fixture/tiling/geometry.py):
  - 既定設定での標準配置は不変のため変更不要。

---

## 6. テスト計画

### `crates/meguri-core`
1. **`layout.rs` 単体テスト**:
   - `preserve_split = true` での `toggle_split`（横→縦→横、リサイズ後も縦維持、単独葉は `false`）
   - `preserve_split = false` での `toggle_split`（再計算で縦横比に戻り `false`）
   - `preselect` 4 方向（`u`/`t`/`d`/`b`/`l`/`r`）、大文字 `'U'` や他文字での解除、引数なしエラー、および挿入結果（`preserve_split = true` で縦分割維持、`false` で子順序のみ維持）
   - `split_width_multiplier`（`2.0` で 1000×600 を縦分割、`0.5` で縦長箱を横分割、正方形 `w == h` 挿入時の `p.y < c.y` と再計算後の横分割差）
   - `smart_split = true`（4 象限: 上/下/左/右、中心 `(0,0)`・軸上 `dx=0` の境界、`preserve_split = false` でも向き保持）
   - `precise_mouse_move = true`（`is_drag = true` での 4 象限分割および向き保持）
   - `force_split`（`FollowMouse` / `Left` / `Right`、および `has_focal` / `is_drag` でのバイパス）
   - `default_split_ratio` + `split_bias`（`Directional` vs `Current` で `first = true/false` 両方の比率検証、範囲クランプ `0.05..=0.95`）
   - `use_active_for_splits = false`（ポインタ下の葉を分割）
   - `swap_split`（`ratio`・`split_top` 不変で子入替）
   - `rotate_split`（90 / 180 / 270 / 360 / -90 / 0 度、非整数エラー、`preserve_split = false` 時の挙動）
   - `split_ratio`（`<val>` 相対増減・`<val> exact`・`<val> exactfoo`・`exact <val>` 拒否・引数なしエラー・0.1..=1.9 クランプ・NaN/inf 拒否）
   - `move_to_root`（深い葉での stable / unstable、根の直接子での stable・unstable 双方 no-op、単独葉 no-op、パース規則: `movetoroot` / `movetoroot active` / `movetoroot active unstable` / `movetoroot unstable` は `Unsupported(WindowSelector)`）
   - 他レイアウト既知メッセージ（`swapwithmaster`, `mfact`, `move +col`, `cyclenext` 等）が `Unsupported(OtherLayout)` を返すこと
   - 縦分割木での `resize`（`dy` が縦分割比を動かし `dx` が横分割比を動かす）・`edge` / `set_edge`（Up/Down 辺）
   - 空領域（0×0）で `sync_splits` が既存 `split_top` を壊さないこと
2. **`session.rs` テスト**:
   - `meguriwm-session 3` で横分割（`sh`）と縦分割（`sv`）が混在する木の往復シリアライズ・デシリアライズ
   - `meguriwm-session 2`（`s{ratio}`）の後方互換読み込み（`split_top: None`）と初回 `sync_splits` での向き確定（`preserve_split = true` でも確定）
   - `meguriwm-session 1` / `4` の拒否、v3 での破損木・非有限・深さ超過の拒否
3. **`tiling/tests/` 結合テスト**:
   - `Command::Layout` 全種（`ToggleSplit` / `Preselect` / `SwapSplit` / `RotateSplit` / `SplitRatio` / `MoveToRoot`）
   - セッション復元中（最小化ウィンドウが `saved.shapes` に残る状態）に `ToggleSplit` を実行し、`settle()` により次の `update()` でも巻き戻らないこと（Blocker B1 回帰テスト）
   - 隠れたワークスペース `A | (B / C)` で `A` を閉じてから `preserve_split` を `false → true` へリロードし、表示時に `B | C` になること（Major M3 回帰テスト）
   - 空ワークスペースへの `Preselect(Down)` が 1 枚目で消費されず 2 枚目で縦分割を作り、`permanent_direction_override = false` で消費 / `true` で維持されること
   - Special ワークスペースが開いているときの `Preselect` が special 側へ効くこと
   - 既定設定で 2 枚並び `A | B` の `B` に `Move(Left)` を送ると `B | A` に入れ替わり、`A | (B / C)` で `C` に `Move(Up)` を送ると `A | (C / B)` になること、および `preserve_split = true` で縦分割 2 枚間の `Move(Up / Down)` が縦分割を維持して上下入替になること（Major M4 テスト）
   - ドラッグ中に保存したセッションが `sh`/`sv` を保持し resume で復元されること、および `precise_mouse_move = true` でのドラッグ落とし込み

### `crates/meguriwm`
4. **`config/settings.rs` テスト**:
   - 既定設定の `Settings` 完全一致・`notices.is_empty()`
   - 9 項目すべての反映（名前付き int `"left"`/`"right"`/`"current"` 含む）と `NO_EFFECT` に出ないこと
   - `split_width_multiplier = 0/0` / `default_split_ratio = 0/0` で `NO_EFFECT` 通知が出て既定値 `1.0` に落ちること
   - `dwindle.smart_resizing = false` が引き続き `NO_EFFECT` 通知されること
5. **`config/lua/tests.rs` テスト**:
   - `hl.dsp.layout("togglesplit")` 等すべての正当コマンドが `Action` に変換され、`hl.dispatch` で実行できること
   - 他レイアウトメッセージ（`hl.dsp.layout("swapwithmaster")` 等）と `movetoroot` セレクタが `LEFT_OUT` 通知（エラー 0 件）および `hl.dispatch` で `code = "unavailable"` になること
   - 不正引数（引数なし、2 引数、未知メッセージ、`preselect` 方向なし、`rotatesplit abc`、`splitratio exact 1.2`）の読込時エラー検証
   - `unsupported_dispatchers_and_options_leave_their_bindings_out` の件数整合の確認
6. **`ipc/dispatch.rs`・`input.rs` テスト**:
   - IPC `"layout"` の正常系（`msg` のみ / `msg` + `id`）・長さ超過・不正メッセージ（`InvalidArgs`）・他レイアウト/セレクタ（`Unavailable`）
   - stdin `layoutmsg` の正常系（`wid` なし・あり、`rotatesplit 90`、`splitratio +0.2`、`splitratio 1.5 exact`、`preselect d`、`togglesplit`、`swapsplit`、`movetoroot active unstable`）と異常系

---

## 7. 実装計画（並列実行）

Claude Opus 5.5 (medium) による 3 段階で実装を進める。

- **Wave 1（`crates/meguri-core`）**: `layout.rs`、`session.rs`、`lib.rs`、`tiling/*` と全コアテストを実装し、`cargo test -p meguri-core` と `cargo clippy -p meguri-core --all-targets -- -D warnings` を通過させる。
- **Wave 2（`crates/meguriwm` + `docs/` を 3 並列）**:
  - **2A**: `config/settings.rs` + `core/tiler/mod.rs` + `debug.rs` + `settings.rs` テスト
  - **2B**: `config/lua/dispatch.rs` + `config/lua/tests.rs` + `ipc/dispatch.rs` + `input.rs` + `msg.rs` + 各テスト
  - **2C**: `docs/development/tiling.md` + `docs/development/config.md` + `docs/development/workspace.md` + `docs/design/ipc.md` 更新
- **Wave 3（検証・レビュー）**: ワークスペース全体の `cargo test`・`cargo clippy --all-targets -- -D warnings` および実装差分レビュー。
