# メニューバー代替設計（`meguribar`）

2026-11-23 作成（レビュー反映版）。対象は macOS 26 / Apple silicon。

MeguriWM エコシステムと統合する独立バイナリのプログラマブル・ステータスバー（SketchyBar 代替）`meguribar` の設計をまとめる。

- WM 連携プロトコル: [ipc.md](ipc.md)（`crates/meguri-ipc`）
- Lua 設定の設計方針の参照: [config.md](../development/config.md)
- ディスプレイ UUID 照合の参照: [display.rs](../../crates/meguri-sys/src/display.rs)

---

## 1. 目的とスコープ

### 目的

1. **独立バイナリ + IPC 統合**: `meguriwm` とは別プロセスで動作し、[ipc.md](ipc.md) を通じてワークスペース・ウィンドウ・モニタ・サブマップ・予約領域を同期する。バーの再起動・設定リロード・クラッシュが WM 本体に波及しない。
2. **Lua 5.5 による自由な構築**: MeguriWM と同じ `mlua`（Lua 5.5）を用い、バーの構造・見た目・イベント応答・クリック／スクロール操作をユーザーが自由にプログラムできる。
3. **公開 API 中心・軽量・省電力・ネイティブ質感**:
   - 描画基盤に **A案（AppKit `NSPanel` + `NSGlassEffectView` / `NSVisualEffectView` + `CALayer`）** を採用し、macOS 26 の Liquid Glass、SF Symbols、絵文字、Nerd Font、フォーカス非奪取クリックを OS 標準品質で実現する。
   - レイアウト計算に **`taffy` 0.15（Flexbox）** を採用し、ピルの入れ子・テキスト省略・ベースライン揃え・ノッチ回避を破綻なく解く。
   - 定番システム情報（時計・バッテリー・音量・前面アプリ）はシェル起動ではなくネイティブのイベント駆動プロバイダで取得し、`fork/exec` の浪費をなくす。
   - `meguribar` 単体は **公開 AppKit / CoreText / CoreGraphics / IOKit / CoreAudio API + MeguriWM IPC のみ** で完結させ、SIP 無効・アクセシビリティ権限・画面収録権限のいずれも不要とする（`cgs` クレートの SkyLight 依存や GPL-3.0 制約も `meguribar` には持ち込まない）。

### v1 のスコープと非目標

- **v1 の対象**: テキスト・アイコン（SF Symbols / アプリアイコン / 画像 / Nerd Font）・背景ピル/枠線/グラデーション/Liquid Glass/VisualEffect Blur の表示と、左クリック・右クリック・中クリック・ホバー・スクロールによるアクション実行。
- **v1 の非目標（後段で拡張）**:
  - ポップオーバー・スライダー・カレンダー・テキスト入力欄などのリッチ対話 UI（同じ `NSPanel` 基盤または別 SwiftUI アプリから同一 IPC 経由で構築できる余地を残す）。
  - 他アプリのメニューバーアイテムのキャプチャ転送（SketchyBar の `alias` 相当）。
  - 透明なピル間の隙間クリックを下層ウィンドウへ貫通させる処理（v1 はパネルをバー外接矩形に絞って扱い、貫通最適化は後段）。

---

## 2. 全体アーキテクチャ

### 2.1 クレート構成

```
crates/
  meguri-ipc/    # WM との共有プロトコル・クライアント（docs/design/ipc.md）
  meguribar/     # 独立バイナリ `meguribar`
    src/
      main.rs
      app.rs         # NSApplication (Accessory) 起動・ライフサイクル
      window/        # モニタごとの NSPanel・ノッチ検出・画面/Occlusion 監視
      layout/        # taffy 0.15 Flexbox 計算・Measurer trait・CoreText キャッシュ・HitMap
      render/        # BarRootView / NSGlassEffectView / NSVisualEffectView / ContentHostView (CALayer)
      lua/           # mlua 5.5 ランタイム・ウィジェット状態・ハンドラ表・原子的リロード
      wm.rs          # MeguriWM IPC クライアント・kqueue 再接続・reserve.set 管理
      providers/     # ネイティブプロバイダ（clock, battery, audio, frontmost_app, cpu/memory/disk/gpu/network, posix_spawn exec）
      default.lua    # 組み込み既定バー設定
```

主な依存（`crates/meguribar/Cargo.toml`）:
- `taffy = "0.15"`（Flexbox + `LayoutOutput.baselines`）
- `meguri-ipc`（ワークスペース内クレート）
- `mlua = { version = "0.12", features = ["lua55", "vendored"] }`
- `objc2` / `objc2-app-kit`（`NSGlassEffectView` の `setTintColor` 含む）/ `objc2-foundation` / `objc2-core-foundation` / `objc2-core-graphics` / `objc2-quartz-core` / `objc2-core-text`、`dispatch2`

### 2.2 スレッドモデルとデータフロー

UI（メイン）スレッドを Lua や I/O で絶対にブロックしない構成とする。

```
  MeguriWM IPC (meguribar-ipc)     ──┐
  OS Providers (clock/audio/...)   ──┼──▶ [ meguribar-lua thread ]
  Async Exec (posix_spawn + kq)    ──┤      - 1 本のチャネル + タイマー期限ヒープ
  Mouse / Scroll Input (from Main) ──┘      - Lua 5.5 state (mlua)
                                            - バッチ単位で dirty ウィジェット再評価
                                            - クロージャは Lua 側 handlers 表に保持
                                            - UiTree（不変スナップショット、関数なし）生成
                                                       │
                                                       ▼ DispatchQueue::main() (最大 1 回/frame)
  Async Asset Queue (icon/image IO) ───▶  [ Main thread (AppKit / Accessory) ]
                                            - テキスト/アイコン固有サイズ計測 (キャッシュ)
                                            - taffy 0.15 Flexbox 計算 + HitMap 更新
                                            - Glass/Blur ビュー & CALayer 差分反映
                                            - 予約値変化時のみ meguribar-ipc へ送信
```

- **メインスレッド**: `NSApplication`（`NSApplicationActivationPolicy::Accessory`）の run loop。`NSPanel` 管理、Taffy 計算、`CALayer` / `NSGlassEffectView` 更新、マウス入力のみを行う。ディスク I/O（アプリアイコン・画像読み込み）は専用のバックグラウンドキューへ逃がす。
- **Lua スレッド（`meguribar-lua`）**: 専用スレッドに Lua 5.5 ステートを 1 つ持ち、単一チャネルとタイマー期限ヒープ（`BinaryHeap`）で待機する（MeguriWM の `config/runtime.rs` と同型）。各ウィジェットの評価・ハンドラには命令数フックによる実行時間上限（50ms、10,000 命令ごとにチェック）を掛ける。
- **IPC スレッド（`meguribar-ipc`）**: MeguriWM のソケットへ接続する。切断時は指数バックオフ（100ms → 最大 2s）に加え、ソケット親ディレクトリの `kqueue` 監視で `meguriwm` 起動直後に即時再接続する。MeguriWM 未起動でもバー単体で起動する。

---

## 3. ウィンドウ・画面配置・macOS 統合（A案）

### 3.1 `NSPanel` の構成

ディスプレイ（`NSScreen`）ごとに 1 枚のカスタム `NSPanel` サブクラス（`MeguriBarPanel`）を常駐させる。

| 属性 | 設定値 | 理由 |
|---|---|---|
| `styleMask` | `Borderless \| NonactivatingPanel`（**必ず `init` 時に指定**） | タイトルバーなし。後から変更すると反映されない AppKit 挙動を避けるため初期化時に渡す |
| `canBecomeKey` / `canBecomeMain` | `false`（オーバーライド） | クリックしても前面アプリのキーボードフォーカスを一切奪わない |
| `isOpaque` / `backgroundColor` | `false` / `clearColor` | ピル型・フローティング型で背景を透過させるため |
| `hasShadow` | `false` | 透明枠への不要なシステム影を消す |
| `ignoresMouseEvents` | `false`（明示） | 完全透明画素（例: 選択されていないワークスペース背景）でも確実にクリックを受け取るため。パネル自体の frame はバー外接矩形に絞る |
| `hidesOnDeactivate` | `false` | 他アプリが前面のあいだ常に表示を維持 |
| `collectionBehavior` | `CanJoinAllSpaces \| Stationary \| IgnoresCycle`（＋ `hide_in_fullscreen == false` のときのみ `FullScreenAuxiliary`） | `CanJoinAllSpaces`: 全通常 Space に表示、`Stationary`: Mission Control 対象外、`IgnoresCycle`: `Cmd+\`` の巡回対象外。フルスクリーンでの表示／非表示は自前検出せず **`FullScreenAuxiliary` の有無で OS に委ねる** |

- **最初のクリック受付**: `BarRootView` で `acceptsFirstMouse:` が常に `YES` を返すようにオーバーライドする（非アクティブかつ非 key パネルでは全クリックが first mouse 扱いになるため必須）。
- **非表示中の省電力**: `NSWindowDidChangeOcclusionStateNotification` を監視し、フルスクリーン等でパネルが不可視（`!occlusionState.contains(Visible)`）の間はレイアウト・描画をスキップし、可視復帰時に即時再描画する。

### 3.2 画面配置（`anchor` × `level` × 予約領域）

macOS 既定のメニューバー設定（「フルスクリーン時のみ自動的に隠す」＝通常時はメニューバー level 24 が常駐）でバーが隠れてしまう事故を防ぐため、**配置基準 `anchor` を明示**し、既定は `visible` とする。

| `anchor` | バーの配置基準 | 推奨 `level` | IPC `reserve.set` への送り方 | 主な用途 |
|---|---|---|---|---|
| **`"visible"`（既定）** | `NSScreen.visibleFrame` の端（メニューバー直下、または Dock の上） | `below_menubar` (23) または `status` (25) | `anchor: "visible"`, `insets = margin.near + height + margin.far` | macOS 既定設定のままメニューバーの下や Dock の上に置く（そのまま見えて安全） |
| **`"screen"`** | `NSScreen.frame` の端（画面最上端 / 最下端） | `below_menubar` (23) または `status` (25) | `anchor: "bounds"`, `insets = offset_from_edge + margin.near + height + margin.far` | macOS「メニューバーを自動的に隠す: 常に」と組み合わせて標準メニューバーを置き換える |

- **`level` プリセット**:
  - `below_menubar`（23 = `kCGMainMenuWindowLevel - 1`、既定）: `anchor = "screen"` でメニューバー自動非表示と併用時、普段は `meguribar` が見え、画面最上端へマウスを当てると標準メニューバーが降りてくる。なお macOS 26 は標準メニューバーの背景が既定透明で文字が重なるため、オプション `fade_on_menubar_hover = true`（最上端侵入時にバーを一時フェードアウト）を用意する。
  - `status`（25 = `NSStatusWindowLevel`）: 標準メニューバーを完全に覆う配置用。MeguriWM の HUD 通知は `effective_visible` へ退避する（[ipc.md §7.2](ipc.md#72-meguri-core-と-meguriwm-への変更点)）。
- **画面構成・`visibleFrame` 変化への追従**: `NSApplicationDidChangeScreenParametersNotification` を受けて全パネルの位置・サイズ・ノッチ情報を再計算し、予約値が前回送信値と変わった場合のみ全モニタ分を 1 回の `reserve.set` で送る（`monitor.changed` との無限ループを防止）。
- **ディスプレイ切断時の後始末**: ディスプレイを外すと AppKit がパネルを残った画面へ自動移動することがあるため、パネルは常に UUID で照合し、一覧から消えた UUID のパネルは即座に `orderOut` して破棄する。

### 3.3 ノッチ検出と配置モード

- `NSScreen.auxiliaryTopLeftArea` と `auxiliaryTopRightArea`（および `safeAreaInsets.top`）からノッチ領域を取得する。これらはディスプレイ解像度変更時に再取得する。
- `position == "top"` かつ、パネルの縦方向矩形が物理ノッチの縦範囲（`screen.top .. screen.top + safe_top`）と重なる場合のみ `notch_mode` を適用する:
  - **`split`（既定）**: パネルは全幅 1 枚のまま、パネルローカル座標でノッチ区間を正確に算出する（左右 `margin` による食い込みを防ぐ）:
    - `notch_x0 = (screen.minX + aux_left.width) - panel.minX`
    - `notch_x1 = (screen.maxX - aux_right.width) - panel.minX`
    - Taffy ルートに幅 `notch_x1 - notch_x0` の不可侵スペーサーを挿入する（§4.2）。
  - **`below`**: パネル上端を `screen.top + safe_top + margin.top` まで下げ、ノッチ下に全幅バーを置く（`anchor = "screen"` 時の予約は `safe_top + margin.top + height + margin.bottom`）。
  - **`ignore`**: ノッチを無視して全幅配置。
- ノッチ矩形計算は `NSScreen` から切り離した純関数として実装し、仮想ディスプレイ（ノッチなし）でも単体テストで寸法を注入して検証できるようにする。

---

## 4. レイアウトエンジン（Taffy 0.15 / Flexbox）

### 4.1 採用方針とルート構造

`taffy` 0.15 を採用し、テキスト省略・ベースライン揃え・ノッチ分割を Flexbox で統一的に解く。

1. **通常モニタ（ノッチ重なりなし、または `notch_mode = "below" | "ignore"`）**:
   - `bar.layout(monitor)` が `{ left, center, right }` の 3 スロットを返す場合、ルート（幅 = パネル幅、高さ = バー高さ）を次の Flexbox で組む:
     - `left`: `flex_grow: 1, flex_basis: 0, min_width: 0, overflow: Hidden, justify_content: FlexStart`
     - `center`: `flex_shrink: 1, min_width: 0, overflow: Hidden, justify_content: Center`（`center == nil` なら省略）
     - `right`: `flex_grow: 1, flex_basis: 0, min_width: 0, overflow: Hidden, justify_content: FlexEnd`
   - 3 スロットの代わりに単一のカスタム `row` ノードを直接返すこともできる。
2. **ノッチありモニタ（`notch_mode = "split"`）**:
   - パネルローカルの `notch_x0` / `notch_x1` を用いて:
     - 3 スロット形式: `left`（`width = notch_x0`）、`notch_spacer`（`width = notch_x1 - notch_x0`、描画・ヒット対象外）、`right`（`width = panel_width - notch_x1`）。`center` は `notch_center = "hide" | "left" | "right"`（既定 `"hide"`）に従う。
     - カスタム単一 `row` 形式: Lua API として `bar.notch()` プレースホルダおよび `monitor.notch = { x, width, height }` を提供し、自由配置でもノッチを回避できるようにする。
3. **狭いノッチ左右への優先度対応（`priority`）**:
   - 14 インチ MacBook のノッチ片側は ~650pt 程度しかないため、スロット内アイテムに任意の `priority`（数値、大きいほど残る）を指定でき、溢れた場合に低優先度のアイテムから折りたたむ拡張余地（Phase 2〜3）を Taffy レイアウトの前段パスとして持てる設計にする。

### 4.2 固有サイズ計測・省略・ベースライン揃え

計測ロジックは `trait Measurer` として抽象化し、単体テストではフェイク実装へ差し替えられるようにする。

- **テキスト省略が確実に効く条件**:
  - `ellipsis = true` の `text` ノードは、Taffy からの `MinContent` 問い合わせに対して全幅ではなく **`"…"` 1 文字の幅** を返し、`MaxContent` に対して全文字列幅を返す。
  - スロットおよび `flex_shrink > 0` の祖先コンテナには自動で `overflow: Hidden`（Taffy で自動最小幅が 0 になる）を付与する。
- **縦揃えとフォールバックフォント対策**:
  - テキスト内容（英字 / 日本語 / 絵文字）によって行高さが上下にブレないよう、**行ボックスの高さは指定フォントの基本メトリクス（`CTFontGetAscent + CTFontGetDescent + leading`）で固定**し、ベースライン位置を `taffy` 0.15 の `LayoutOutput.baselines` に返してアイコンやサイズ違いテキストと綺麗に揃える。
- **キャッシュキー**:
  - 計測キャッシュ（LRU 512 件）のキーには、テキスト文字列だけでなく全タイポグラフィ属性（`font_family`, `font_size_bits`, `weight`, `italic`, `tabular` 等の OpenType 機能、`letter_spacing_bits`, `scale_bits`）を含める。
- **丸め方針**:
  - Taffy の `use_rounding` は既定の整数 pt 丸めとし、物理ピクセル境界の端数ズレを避ける（高 DPI で 0.5pt 枠線が必要な箇所のみ `CALayer` 描画側で `1.0 / scale` を扱う）。

---

## 5. 描画エンジン（`NSPanel` + `NSGlassEffectView` + `CALayer`）と入力

### 5.1 ビューとレイヤーの厳密な階層

layer-backed な `NSView` に subview と手動 `CALayer` を混在させると AppKit 管理の sublayer 順と競合するため、**兄弟 subview で Z-order を明確に分離**する。

```
MeguriBarPanel (NSPanel: Borderless | NonactivatingPanel, ignoresMouseEvents = false)
 └─ BarRootView (NSView: isFlipped = true, マウス・ホバー・スクロール受付)
     ├─ [0] BackdropHostView (isFlipped = true, 背面固定)
     │       ├─ NSGlassEffectContainerView (backdrop = "glass" なノード用、spacing 設定可)
     │       │   └─ NSGlassEffectView × N (objc2_app_kit 直接利用: style, cornerRadius, tintColor)
     │       └─ NSVisualEffectView × M (backdrop = "blur" なノード用: behindWindow, state = active)
     └─ [1] ContentHostView (前面固定、layer-hosting: setLayer → setWantsLayer(true),
                             geometryFlipped = true, subview を一切持たない)
             └─ ノードごとの CALayer サブツリー（左上原点で Taffy 座標をそのまま反映）
                 ├─ background (CALayer / CAGradientLayer)
                 ├─ border (borderWidth / borderColor)
                 ├─ text (CoreText 描画済み CGImage)
                 └─ icon (NSImage → CGImage)
```

- **Glass の実装方針**: `cgs::view::glass` は Auto Layout で pin され `tintColor` も未公開のため使わず、`objc2_app_kit::NSGlassEffectView` / `NSGlassEffectContainerView` を直接使って Taffy の計算結果 `CGRect` を `setFrame` で同期する。glass ノードの入れ子は警告して外側のみ有効にする。v1 では glass ピルのサイズ変更アニメーションは行わない（`NSView` frame と `CATransaction` のズレを防ぐため）。
- **Blur とアクセシビリティ**: `backdrop = "blur"` は公開 API の `NSVisualEffectView`（`blendingMode = .behindWindow`, `state = .active`）を使う。macOS の「透明度を下げる」（`NSWorkspace::accessibilityDisplayShouldReduceTransparency`）や低電力モード時は不透明フォールバック色へ自動切替する。
- **Retina スケール追従**: `NSWindowDidChangeBackingPropertiesNotification` を監視し、手動生成した `CALayer` 群の `contentsScale` とテキスト・アイコンキャッシュを更新する。

### 5.2 テキスト・アイコン描画とキャッシュ

- **テキスト（A8 マスク方式）**:
  - 計測時と同じ `CTLine`（省略時は `CTLineCreateTruncatedLine`）を使い、Retina 解像度の **A8 アルファマスク** `CGImage` を生成してキャッシュする。表示は単色 `CALayer` の `mask` として貼るか着色合成することで、**hover や `transition` での文字色変化のたびにビットマップを作り直さない**。
  - カラー絵文字を含む run を検出した場合のみ RGBA ビットマップで描画する。
- **アイコン（非同期読み込み）**:
  - `sf:<name>`: `NSImage::imageWithSystemSymbolName` + `NSImageSymbolConfiguration`（pointSize, weight）をテンプレート着色して `CGImage` キャッシュ。
  - `app:<bundle-id>` / `app:<pid>`: `NSWorkspace` / `NSRunningApplication` 経由のアイコン取得（バンドル ID のないアプリは `app:<pid>` で確実に取れる）。
  - `file:<path>`: 画像ファイル読み込み。
  - ディスク I/O を伴う `app:` / `file:` の初回読み込みは**バックグラウンドキューで非同期実行**し、完了までは同じサイズの空き矩形を置いて到着後に `CALayer.contents` を差し替える（メインスレッドを止めない）。

### 5.3 差分適用とアニメーション

- ノードは `(widget_instance, node_key)` をキーとして前回フレームの `CALayer` を再利用する。
- 手動生成した `CALayer` は既定で 0.25 秒の暗黙アニメーションが働くため、**すべての差分適用は常に `CATransaction::setDisableActions(true)` の下で行う**。
- `transition = { duration = 0.12 }` が明示指定されたプロパティ（`backgroundColor`, `opacity`, `borderColor`, `position`, `bounds`）に限り、`presentationLayer` の現在値を `fromValue` として明示的 `CABasicAnimation` を付与する（連打や途中変更でも破綻しない）。

### 5.4 入力・ヒットテスト・ホバー・スクロール

1. **`HitMap`**:
   - Taffy 計算完了後、背面 → 前面順に `(widget_instance, generation, node_key, clipped_rect, interactive_flags)` のフラット配列を構築する。各矩形は祖先の `overflow: Hidden` 矩形でクリップする。
   - **Fitts の法則**: 画面上端／下端に接する `margin` 帯については、直下にある最寄りアイテムのヒット矩形を画面端まで拡張し、画面端にポインタを突き当ててクリックできるようにする。
2. **クリック**:
   - `BarRootView` の `mouseDown` / `rightMouseDown` / `otherMouseDown` で `HitMap` を逆順走査し、最初に該当ハンドラを持つノードの `(widget_instance, generation, node_key, kind, modifiers)` を Lua スレッドへ送る。
3. **ホバーの整合モデル**:
   - `BarRootView` に `NSTrackingArea`（`MouseEnteredAndExited | MouseMoved | ActiveAlways | InVisibleRect`）を 1 つ貼る。
   - main はノードごとに `base_style` と `hover_style` を別保持し、適用時は常に **`base_style ⊕ hover_style`** を合成する（hover 中の再 render でもホバー見た目が消えず、ホバー解除で確実に `base_style` へ戻る）。
   - ツリーが更新されるたびに、**最後のポインタ座標で `HitMap` を再ヒットテスト**する（ポインタが静止したままレイアウトだけ変わった場合や、hover 中のノードが消えた場合の不整合を防ぐ）。
   - `on_hover` コールバックは通知用途（見た目変更には `hover_style` を使うことを推奨）とする。
4. **トラックパッドスクロール**:
   - main 側で精密スクロール delta（`hasPreciseScrollingDeltas`）をノードごとに累積し、しきい値（既定 20pt）を超えるごとに離散ステップ `ev.steps`（±1, ±2, ...）と `ev.inverted`（`isDirectionInvertedFromDevice`）を Lua へ送る。
   - 慣性スクロールフェーズ（`momentumPhase != None`）は既定で無視する（`scroll_momentum = true` で有効化可）。

---

## 6. Lua 5.5 設定モデル

### 6.1 設定ファイルと原子的自動リロード

探索順は MeguriWM（[config.md](../development/config.md#設定ファイル)）と統一する:

1. `--config <file>`（存在しなければ起動エラー）
2. 環境変数 `MEGURIBAR_CONFIG`（存在しなければ起動エラー）
3. `$XDG_CONFIG_HOME/meguribar/meguribar.lua`（絶対パスのとき）
4. `~/.config/meguribar/meguribar.lua`
5. 組み込み既定設定（`default.lua`）

- `kqueue`（将来的に `config/watch.rs` を共通モジュール化）で設定ファイルおよび `require` 配下を監視し、保存時に自動リロードする。`meguribar config check` サブコマンドも用意する。
- **原子的リロード**: 新しい Lua ステートを作成し、設定実行と初回レイアウト評価まで**全成功したときだけ**現行ステートと差し替える。差し替え時に旧ステートのタイマー・実行中 `bar.exec` 子プロセス・未使用になった OS プロバイダ購読をすべて停止する。失敗時は旧ステートを維持し、エラーは MeguriWM 接続中なら IPC `notify` + stderr、未接続時は stderr + バー内エラーインジケータに出す。
- **ウィジェット単位のエラー隔離**: 実行中のイベントで 1 つのウィジェットが Lua エラーまたは 50ms タイムアウトを起こした場合、そのウィジェットだけ前回の部分木を保持してエラー印を出し、他のウィジェットは継続動作させる（連続 5 回失敗したら自動停止）。なお命令数フックは C 関数中では効かないため、`render` 内で `io.popen` 等のブロッキング呼び出しは使わず `bar.exec` を使うことを規約とする。

### 6.2 クロージャの寿命管理と世代競合の防止

Lua 関数はスレッドを跨げず、`mlua::RegistryKey` は `drop` だけでは解放されないため、ハンドラ管理を以下の規則で固定する:

1. 各ウィジェットインスタンスは Lua 側テーブル **`handlers[widget_instance][node_key][kind]`** に `on_click` / `on_right_click` / `on_scroll` / `on_hover` クロージャを格納する。
2. ウィジェットの再 `render` ごとに `handlers[widget_instance]` を**新しいテーブルへ丸ごと差し替え**、古いクロージャの解放は Lua GC に完全に委ねる（`RegistryKey` リークが原理的に起きない）。
3. `UiTree` には `(widget_instance, generation, node_key, interactive_flags)` のみを載せて main へ渡す。
4. 入力イベントが Lua スレッドへ届いたとき、`handlers[widget_instance][node_key][kind]` を引き、**存在すれば実行・消えていれば静かに破棄**する（`generation` が進んでいても同一 `node_key` が維持されていれば有効、並べ替えや削除で別要素に誤爆しない）。
5. `node_key` は `widget_instance` で名前空間分離し、同一ウィジェット内の重複 `id` や、動的リスト（ループ生成要素）での `id` 欠落は警告する。

### 6.3 ウィジェットの更新モデルと `bar.layout` の寿命

- **ウィジェット単位の宣言的評価**:
  - 各ウィジェットは `subscribe`（イベントパターン）、`per_monitor`（既定 `true`、時計や音量など全画面共通のものは `false` にすると 1 回だけ評価して共有）、`init`（初期ローカル状態）、`render(ctx)` を持つ。
  - `bar.exec` / `bar.timer` / `wm.on` 等からウィジェットを再描画するため、ウィジェットローカル状態 **`ctx.state` / `ctx.set(key, val)`** および **`widget:refresh()`** を提供する。
  - `bar.emit(name, data)` は Lua スレッドのイベントキューに積み、現行バッチの終了後に処理する。
- **バッチ化と無変化スキップ**:
  - 1 つの IPC バッチや同一ティックの通知で dirty になったウィジェットは各 1 回だけ `render` し、前回結果と構造が等価な `UiTree` は main へ送らない。main への送信も最大 1 フレーム 1 回にコアレスする。
- **`bar.layout(fn)` の寿命**:
  - `fn(monitor)` は設定ロード・リロード時およびディスプレイ構成変更時にのみ呼ばれる**純関数**とする。
  - 引数 `monitor` は `NSScreen` 由来（`uuid`, `name`, `bounds`, `visible`, `scale`, `primary`, `notch`）のため、MeguriWM が未接続の間も正常に評価・表示できる。

### 6.4 設定例（Lua 5.5）

```lua
-- ~/.config/meguribar/meguribar.lua

bar.config({
  position = "top",
  anchor = "visible",           -- "visible"（既定） | "screen"（メニューバー常時非表示向け）
  height = 32,
  margin = { top = 4, left = 8, right = 8, bottom = 0 },
  level = "below_menubar",      -- "below_menubar" | "status"
  notch_mode = "split",         -- "split" | "below" | "ignore"
  hide_in_fullscreen = true,
  reserve = true,
  linger_ms = 500,              -- バー再起動時のタイル跳ね防止
  glass_spacing = 8,            -- NSGlassEffectContainerView の融合距離
  font = { family = "SF Pro Text", size = 12, weight = "medium" },
  env = { PATH = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin" },
  -- sys.cpu / memory / gpu / disk / network の取得間隔（ms、250〜3600000 に丸める）
  intervals = { cpu = 2000, memory = 2000, gpu = 2000, disk = 10000, network = 2000 },
})

local workspaces = bar.widget({
  subscribe = { "wm.workspace.*", "wm.monitor.*", "wm.state.reset" },
  render = function(ctx)
    local items = {}
    for _, ws in ipairs(ctx.wm.workspaces_on(ctx.monitor.uuid)) do
      local active = ws.shown
      table.insert(items, bar.box({
        id = "ws-" .. ws.id,
        padding = { x = 8, y = 4 },
        radius = 8,
        bg = active and "#ffffff28" or "#00000000",
        hover_style = { bg = "#ffffff18" },
        transition = { duration = 0.12 },
        on_click = function()
          wm.dispatch("focus", { workspace = ws.id })
        end,
        bar.text(ws.name, {
          color = active and "#ffffff" or "#ffffff88",
          weight = active and "semibold" or "regular",
        }),
      }))
    end
    return bar.row({
      gap = 2,
      padding = { x = 4, y = 2 },
      radius = 12,
      backdrop = "glass",
      children = items,
    })
  end,
})

local title = bar.widget({
  per_monitor = false,
  subscribe = { "wm.window.active", "wm.window.title", "wm.app.active", "wm.state.reset" },
  render = function(ctx)
    local w = ctx.wm.focused_window
    if not w then return nil end
    return bar.row({
      gap = 6,
      padding = { x = 10, y = 4 },
      radius = 12,
      backdrop = "glass",
      flex_shrink = 1,
      min_width = 0,
      bar.icon("app:" .. w.pid, { size = 14 }),
      bar.text(w.title, { ellipsis = true, max_width = 360 }),
    })
  end,
})

local volume = bar.widget({
  per_monitor = false,
  subscribe = { "sys.audio" },
  render = function(ctx)
    local a = ctx.sys.audio
    local sym = a.muted and "sf:speaker.slash.fill" or "sf:speaker.wave.2.fill"
    local label = a.percent and string.format("%d%%", a.percent) or "--"
    return bar.row({
      gap = 4,
      padding = { x = 8, y = 4 },
      radius = 8,
      hover_style = { bg = "#ffffff18" },
      on_click = function() sys.audio.toggle_mute() end,
      on_scroll = function(ev)
        if a.settable and ev.steps ~= 0 then
          sys.audio.step(ev.steps * 5)
        end
      end,
      bar.icon(sym, { size = 13 }),
      bar.text(label),
    })
  end,
})

local clock = bar.widget({
  per_monitor = false,
  subscribe = { "sys.clock.minute" },
  render = function(ctx)
    return bar.text(bar.format_time(ctx.sys.clock.unix, "E M/d HH:mm"), {
      font = { tabular = true },
    })
  end,
})

bar.layout(function(monitor)
  return {
    left = bar.row({ gap = 8, workspaces, title }),
    right = bar.row({
      gap = 4,
      padding = { x = 6, y = 2 },
      radius = 12,
      backdrop = "glass",
      volume,
      clock,
    }),
  }
end)
```

---

## 7. ネイティブプロバイダと `bar.exec`

未使用プロバイダは起動せず、設定リロードで購読が 0 件になったらリスナーを解除する。変更通知のない `sys.cpu` / `sys.memory` / `sys.disk` / `sys.gpu` / `sys.network` は、それぞれ utility QoS のスレッドで一定間隔に読み、前回と値が違うときだけイベントを出す。間隔は `bar.config({ intervals = { cpu, memory, gpu, disk, network } })`（ms）で変えられ、動いているスレッドは止めずにすぐ新しい間隔に切り替わる（前回の読み取りから新しい間隔が経っていればその場で読む）。`sys` や `sys.*` のような広い購読はこの 5 つも起動する点に注意。

| プロバイダ | macOS API と注意点 | 更新方式 |
|---|---|---|
| `wm.*` | [ipc.md](ipc.md)（Unix Domain Socket）。`hello.instance` / `pid` 変化時は `seq` リセット＋予約再送。切断中は `wm.connected() == false` で直前状態を保持 | 完全イベント駆動 |
| `sys.clock` | **`DispatchWallTime`**（スリープ中も時刻を正しく追従）で秒/分境界発火（`sys.clock.minute` / `sys.clock.second`）。`NSWorkspaceDidWakeNotification`・`NSSystemClockDidChangeNotification`・`NSSystemTimeZoneDidChangeNotification` で即時再発火。ロケール対応の `bar.format_time`（`NSDateFormatter`）を提供 | 境界タイマー + OS 通知 |
| `sys.battery` | `IOKit`（`IOPSNotificationCreateRunLoopSource` + `IOPSCopyPowerSourcesInfo`）。バッテリー非搭載 Mac では `nil`。低電力モード状態（`NSProcessInfoPowerStateDidChangeNotification`）も提供 | 完全イベント駆動 |
| `sys.audio` | `CoreAudio`: `kAudioHardwarePropertyDefaultOutputDevice` で既定デバイス変更に追従してリスナーを付け替え、音量は **`kAudioHardwareServiceDeviceProperty_VirtualMainVolume`** で取得。音量操作不可デバイスでは `percent = nil, settable = false` | 完全イベント駆動 |
| `sys.frontmost_app` | **`NSWorkspace::sharedWorkspace().notificationCenter()`** へ `NSWorkspaceDidActivateApplicationNotification` を登録（既定の `NSNotificationCenter` には届かない） | 完全イベント駆動 |
| `sys.cpu` | `host_statistics(HOST_CPU_LOAD_INFO)` のティック差分。`{ percent, user, system, idle, cores }`（`user` は nice 込み、`percent = user + system`）。差分のため最初の値は開始 250ms 後（間隔がそれより短ければその間隔）で、それまで `nil`（購読が 0 件になると値を捨てるので、再開時も `nil` から）。`host_statistics` はプロセスあたり毎秒数回しか新しい値を返さないため、前回と同じティックなら何も出さない | 既定 2 秒ポーリング |
| `sys.memory` | `host_statistics64(HOST_VM_INFO64)` + `hw.memsize` / `vm.swapusage` / `kern.memorystatus_vm_pressure_level`。アクティビティモニタと同じ数え方で `used = app + wired + compressed`（`app` は internal − purgeable）。`{ total, used, app, wired, compressed, cached, free, percent, swap_total, swap_used, pressure }`（バイト、`free = total − used` でキャッシュも空きに数える、`pressure` は `"normal"` / `"warn"` / `"critical"`） | 既定 2 秒ポーリング |
| `sys.disk` | `/` の `statfs`。APFS ではコンテナ全体の容量と空きになり、`df` と揃う（Finder の「利用可能」は purgeable を含むぶん多い）。`{ total, used, free, percent }`（バイト） | 既定 10 秒ポーリング |
| `sys.gpu` | `IOAccelerator` の `PerformanceStatistics`（root 不要）。`{ percent, renderer, tiler, memory_used, memory_allocated }`（メモリはバイト）。統計を出す最初の GPU を覚えて読み、`percent` は `Device Utilization %`。ドライバにない項目は `nil`、統計を出す GPU がなければ `sys.gpu` 自体が `nil`（探し直しは 30 秒おき） | 既定 2 秒ポーリング |
| `sys.network` | 既定経路のインターフェース（`SCDynamicStore` の `State:/Network/Global/IPv4`、なければ `IPv6` の `PrimaryInterface`。前回の確認から 5 秒以上たった読み取りで確かめ直し、インターフェースが消えていればその場で確かめ直す）だけを数える。VPN の通信が `utun` と下のリンクで二重に数えられないため。バイト数は `net.link.generic` の ifmib（`IFDATA_GENERAL`）の 64 ビットカウンタで、`netstat -ib` と揃う（`NET_RT_IFLIST2` や `getifaddrs` は非特権だと 1KiB に丸められ、受信は 32 ビットで切れる）。`{ interface, up, down, sent, received }`（`up` / `down` は前回からのバイト毎秒、`sent` / `received` は累計バイト）。差分のため最初の値は開始 500ms 後で、それまでと既定経路がないあいだは `nil`（再開時も `nil` から）。インターフェースが切り替わったときは、新しいほうの最初の値（500ms 後）まで前の値のまま | 既定 2 秒ポーリング |

### `bar.exec` の実行仕様

```lua
bar.exec("git status --short", {
  key = "git",
  timeout_ms = 3000,
  dedupe = "coalesce",  -- "drop" | "restart" | "coalesce"（既定）
}, function(res)
  -- res = { ok, code, stdout, stderr, timed_out }
  widget:set("status", res.stdout)
end)
```

- **`posix_spawn` + `kqueue`**（`EVFILT_PROC` / `EVFILT_READ`）で非同期実行する。
- **`FD_CLOEXEC` の徹底**: 子プロセスへ IPC ソケット FD 等を一切継承させない（ソケットが孫プロセスに漏れると、バー終了後も接続が閉じず予約領域が解放されなくなるため必須）。
- **プロセスグループ隔離**: `POSIX_SPAWN_SETPGROUP` で独自プロセスグループとし、タイムアウトまたは設定リロード時はグループ全体（`killpg`）へ `SIGTERM` → 200ms 後に `SIGKILL` を送る。
- **上限**: 標準出力／エラー各 64 KiB、同時実行数上限 16、起動環境変数は `bar.config({ env = ... })` をマージ（launchd 下でも Homebrew バイナリが見えるようにする）。

---

## 8. 段階的実装ロードマップ

| Phase | ゴール | 主な成果物 |
|---|---|---|
| **Phase 0: 実機プローブ** | AppKit / Glass / フォーカス非奪取の未知数を潰す | §9.2 の小規模プローブで `NSPanel`・`NSGlassEffectView`・`FullScreenAuxiliary`・`visibleFrame` 挙動を確定 |
| **Phase 1: 最小 E2E 縦通し** | MeguriWM IPC + `meguribar` でワークスペース＆タイトルを表示し、クリック切替と予約領域が動く | `crates/meguri-ipc`、`meguriwm` IPC サーバー、`crates/meguribar` の `NSPanel` + Taffy 0.15 + `CALayer`（最小 Lua） |
| **Phase 2: Lua 5.5 + Glass + リロード** | ユーザー設定で自由にバーを構築・自動リロードできる | `bar.widget` 差分更新・`handlers` 表・`NSGlassEffectView` / `NSVisualEffectView`・`hover_style`・ノッチ `split`・A8 マスクテキスト・原子的リロード |
| **Phase 3: プロバイダ & 実用仕上げ** | 日常使いの SketchyBar 代替として完結する | `sys.clock` / `sys.battery` / `sys.audio` / `sys.frontmost_app` / `bar.exec`、マルチモニタ着脱、Occlusion 省電力、独立 `launchd` サービス化 |
| **Phase 4（将来）** | リッチ UI と外部エコシステム拡張 | ポップオーバー（別 `NSPanel`）・スライダー、外部コマンドからの値 push（IPC `event.emit` 連携）、SwiftUI コンパニオンアプリ併用 |

---

## 9. 検証計画

### 9.1 純 Rust 単体テスト（`crates/meguribar`）

- Taffy 0.15 レイアウト（フェイク `Measurer` 差し替え）: 通常 3 スロット中央固定＋左右縮小、`ellipsis` テキストの `MinContent` 省略、ベースライン揃え、ノッチ寸法注入による `split` と左右 `margin` 時の非食い込み。
- `HitMap`: 入れ子コンテナの最前面優先、祖先 `overflow: Hidden` によるクリッピング、Fitts の法則による画面端マージン拡張、ツリー更新後の再ヒットテスト。
- Lua ランタイム: `bar.widget` 部分再評価、`handlers` 表差し替えと古い `generation` クリックの安全処理、ウィジェット単位のエラー隔離、原子的リロード（失敗時ロールバック）、命令数タイムアウト。

### 9.2 実機プローブ（Phase 0 で実施）

実際のユーザーアプリは使わず fixture アプリと組み合わせて確認する:

1. `NSPanel`（`init` 時 `NonactivatingPanel` + `canBecomeKey = false`）と `acceptsFirstMouse = YES` で、クリック時に fixture のキーフォーカスが奪われないこと。
2. `ignoresMouseEvents = false` 時に完全透明画素でもクリックが届くこと。
3. `FullScreenAuxiliary` の有無によるネイティブフルスクリーン Space での表示／非表示の差。
4. 非 key ウィンドウ上での `NSGlassEffectView` / `NSGlassEffectContainerView` の描画と `NSVisualEffectView`（`.behindWindow`, `.active`）の見た目、および `ContentHostView`（layer-hosting）との Z-order・frame 同期。
5. メニューバー自動非表示 4 設定それぞれにおける `NSScreen.visibleFrame` と `auxiliaryTop*Area` の実座標。

### 9.3 仮想ディスプレイ E2E（`with_virtual_display.py`）

- `meguriwm`（`--area` なし）+ `meguribar` 同時起動で予約領域によりタイルと HUD 通知がバーを避けて配置されること。
- バーのワークスペース矩形をクリックしてワークスペースが切り替わり、見た目（ハイライト）が更新されること。
- `meguribar` 強制終了後にタイル領域が元の位置へ戻ること。

---

## 10. 未決定事項

1. **起動管理**: 独立した `meguribar service install/start/stop`（別 launchd エージェント）を第一候補とするが、`meguriwm.lua` の `hl.exec_cmd` から手動起動する運用も妨げない。
2. **既定設定でのマルチモニタワークスペース表示**: 組み込み `default.lua` で「そのモニタのワークスペースのみ（空含む 1..10 か使用中のみか）」の既定表示ポリシー。
3. **動く壁紙上の GPU 負荷**: Instruments で `NSGlassEffectView` / `NSVisualEffectView` の GPU 使用率を計測し、低電力モード時の自動オフ既定値を決める。
