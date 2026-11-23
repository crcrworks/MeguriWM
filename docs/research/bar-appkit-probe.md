# meguribar の AppKit 実機プローブ

- 検証日: 2026-11-23
- 環境: Apple M5、macOS 26.2（25C56）。つながっていたディスプレイは外部の DELL S3422DWG 1 台だけ（3440×1440、1x、144Hz）。ビルトイン（ノッチあり）はつながっていなかった。
- 普段使いの meguriwm（`com.heisannn.meguriwm`）は動かしたまま。止めても再起動してもいない。
- 目的: [メニューバー代替の設計](../design/bar.md) §9.2 の 5 項目を、`window/` と `render/` を書く前に実機で確かめる。
- プローブ: [probes/bar/](probes/bar/)（`probe.m` と `build.sh`）。リンクするのは公開フレームワークだけで、SkyLight も非公開のものも使わない。ScreenCaptureKit / ImageIO / UniformTypeIdentifiers は、プローブ自身の画素の確認のためだけに使う（バー本体には要らない）。

```sh
sh docs/research/probes/bar/build.sh /tmp/mg-bar        # -mmacosx-version-min=26.0
sh tools/fixture/build.sh /tmp/mg-fixture
/tmp/mg-bar/probe all --fixture /tmp/mg-fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture --out /tmp/mg-bar/out
```

`all` の結果: チェック 63 件がすべて通り、標準エラーへの AppKit の警告も例外も出なかった。

### 安全のための作り

- クリックはすべて `CGEventPost(kCGHIDEventTap)` で送る。送る前に毎回 `CGWindowListCopyWindowInfo` で「その点の最前面のウィンドウ」の持ち主を調べ、プローブ自身か fixture でなければ送らない（今回、送らなかったクリックはなかった）。
- バーのパネルの真後ろ（level 20）に、プローブ自身の不透明な緑のパネル（catcher）を置く。透明な画素を素通りしたクリックは catcher に落ち、他のアプリには届かない。
- フォーカスを奪う検証の相手は fixture（`dev.meguri.fixture`、`--scenario commands`、`open-fixed` で 400×200 の固定サイズのウィンドウ 1 枚。meguriwm は浮動にするのでタイルは崩れない）だけ。終わったら `quit` を送り、3 秒で終わらなければ SIGKILL する。カーソルは元の位置へ戻す。
- フルスクリーンの Space への出入り、メニューバーと Dock の設定の変更、仮想ディスプレイの追加はしていない（ユーザーの Space と、普段使いの meguriwm のディスプレイ構成を動かしてしまうため）。

## 0. 要点

1. **設計どおりの `MeguriBarPanel` は、クリックしても fixture のフォーカスを奪わない。** 不透明な画素、完全に透明な画素、glass、blur のどこを押しても `BarRootView` に `mouseDown:` が届き、前面アプリは fixture のまま、プローブは active にならず、パネルは key にならなかった（[§1](#1-非アクティブなパネルと最初のクリック)）。
2. **`NonactivatingPanel` は `init` で渡す必要がある。** 後から `setStyleMask:` で足すと、`styleMask` の読み返しは同じ `0x80` なのに、クリックでプローブが前面アプリになった。読み返しでは見分けられない。
3. **`ignoresMouseEvents = NO` は明示する必要がある。** 明示しないと、透明な画素だけでなく **glass の上のクリックも素通りした**（glass はウィンドウのバッキングストアに不透明な画素を書かないため）。blur（`NSVisualEffectView`）の上は届いた。
4. **ヒットテストは `BarRootView` の `hitTest:` を上書きして自分を返すのがよい。** 上書きしないと、前面の兄弟 `ContentHostView` が hit view になり、`acceptsFirstMouse:` もそちらへ聞かれる。`NSView` の既定の `mouseDown:` が responder chain で `BarRootView` へ渡すので動きはするが、入力の入口を 1 か所にするため上書きを勧める。
5. **§5.1 の階層はそのまま組めて、Z-order も frame の同期も期待どおり。** `ContentHostView` の内容は glass の上に描かれ、`geometryFlipped = YES` で左上原点になり、`setFrame:` だけで glass の大きさが変わった（Auto Layout は要らない）。
6. **`NSGlassEffectContainerView` の子は `contentView` の中に入れる。** ヘッダの説明どおり、コンテナが束ねるのは `contentView` の子孫である。`addSubview:` でコンテナへ直接入れない。
7. **blur は `state = .active` が必須。** `followsWindowActiveState` のままだと、key にならないバーでは常に非アクティブの平らな見た目（暗い灰色）になった。
8. **occlusion の通知は素直に来る。** order out / in、不透明なウィンドウでの全面の被覆、アプリの hide / unhide で `NSWindowDidChangeOcclusionStateNotification` が 1 回ずつ来た。半透明や 1pt 欠けた被覆、`alphaValue = 0` では「見えている」のままだった。
9. **AppKit → グローバル左上座標の変換は `y_cg = H₀ − (y_ns + h)`。** `H₀` は `NSScreen.screens[0]`（原点 (0,0) の主画面）の高さ。`CGDisplayBounds` と一致した。`NSScreen.mainScreen` は key ウィンドウのある画面であって主画面ではないので使わない。
10. **macOS 26 のメニューバーの帯は `NSStatusBar.thickness` と一致しない。** この外部ディスプレイでは `thickness = 22` だが、`frame.maxY − visibleFrame.maxY = 30` だった。予約や配置には `visibleFrame` との差を使う。

## 1. 非アクティブなパネルと最初のクリック

パネルの作り（`probe.m` の `new_panel` / `make_bar`）:

- `initWithContentRect:styleMask:Borderless|NonactivatingPanel backing:Buffered defer:NO`
- サブクラスで `canBecomeKeyWindow` / `canBecomeMainWindow` → `NO`
- `hidesOnDeactivate = NO`、`hasShadow = NO`、`opaque = NO`、`backgroundColor = clearColor`、`ignoresMouseEvents = NO`
- `level = NSStatusWindowLevel`（25）、`collectionBehavior = CanJoinAllSpaces | Stationary | IgnoresCycle`
- アプリは `NSApplicationActivationPolicyAccessory`。`activate` は一度も呼ばない。表示は `orderFrontRegardless`。

fixture を前面にしてから（`activateWithOptions:` で前面になった。協調的なアクティベーションで拒まれた場合に fixture のウィンドウをクリックする逃げ道も入れてあるが、今回は使わなかった）、パネルの 5 点をクリックした。結果は各点で同じ:

| 変種 | hit view | `BarRootView` の `mouseDown:` | 前面アプリ | プローブ active / パネル key |
|---|---|---|---|---|
| **design**（上の作り＋`hitTest:` で自分を返す） | `BarRootView` | 5 点すべて届く（座標は左上原点で一致） | fixture のまま | NO / NO |
| design ＋ `FullScreenAuxiliary` | `BarRootView` | 5 点すべて届く | fixture のまま | NO / NO |
| default_hittest（`hitTest:` を上書きしない） | `ContentHostView` | 5 点すべて届く（`ContentHostView` → responder chain 経由） | fixture のまま | NO / NO |
| 対照: `acceptsFirstMouse:` → `NO` | `BarRootView` | 5 点すべて届く | fixture のまま | NO / NO |
| 対照: `ignoresMouseEvents` を明示しない | `BarRootView` | 不透明な赤と blur だけ届く。透明 2 点と **glass は catcher へ素通り** | fixture のまま | NO / NO |
| 対照: `NonactivatingPanel` を init 後に設定 | `BarRootView` | 届く | **プローブが前面になった** | — |

- `acceptsFirstMouse:` は hit view に 1 クリックにつき 1 回聞かれる。key になれない非アクティブ化パネルでは、`NO` を返しても `mouseDown:` は届いた。設計どおり `YES` を返して害はない（将来 key になれる変種を作ったときの保険）。
- 「init 後に設定」では `styleMask` の読み返しは `0x80`（`NonactivatingPanel`）で init 時と同じだった。WindowServer 側のフラグが更新されないと考えられる。objc2 では `NSPanel::initWithContentRect_styleMask_backing_defer` に最初からマスクを渡すこと。
- design の変種では、ほかに次も確かめた（すべて fixture が前面のまま）:
  - `NSTrackingArea`（`MouseEnteredAndExited | MouseMoved | ActiveAlways | InVisibleRect`）: 非 key のパネルで `mouseMoved:` が 20 回の移動すべてで届き、パネル外へ出ると `mouseExited:` が来た。
  - 右クリック: `rightMouseDown:` が届いた。
  - スクロール: 合成した pixel 単位のスクロールで `scrollWheel:` が届き、`hasPreciseScrollingDeltas = YES`。合成イベントなので `phase` / `momentumPhase` は 0 で、トラックパッドの慣性の値は実機の手操作で別に確かめる必要がある。

## 2. 完全に透明な画素のクリック

§1 の表のとおり。`ignoresMouseEvents = NO` を明示したパネルでは、何も描いていない（アルファ 0 の）画素のクリックも `BarRootView` に届いた。明示しないと、WindowServer がバッキングストアのアルファで当たり判定をして、下のウィンドウ（ここでは catcher）へ素通りさせる。

注意すべき点は glass である。`NSGlassEffectView` の見た目は WindowServer 側の効果で合成され、ウィンドウのバッキングストアには不透明な画素が残らない。そのため明示しないと **glass のピルの上も素通りする**。設計の「`ignoresMouseEvents = false`（明示）」は必須で、加えてパネルの frame をバーの外接矩形に絞ること（パネル内の透明部分はすべてクリックを吸う）。

## 3. collectionBehavior と occlusion

### collectionBehavior の組み合わせ（`probe behavior`）

| 組み合わせ | 結果 |
|---|---|
| `CanJoinAllSpaces \| Stationary \| IgnoresCycle` | 受理、読み返し `0x51` |
| 同 ＋ `FullScreenAuxiliary` | 受理、`0x151` |
| 同 ＋ `FullScreenNone` | 受理、`0x251` |
| 同 ＋ `Auxiliary`（macOS 13+） | 受理、`0x20051` |
| 同 ＋ `CanJoinAllApplications`（macOS 13+） | 受理、`0x40051` |
| `CanJoinAllSpaces \| MoveToActiveSpace` | **`NSInternalInconsistencyException` を投げる**（"window behavior cannot be both …"） |
| `FullScreenPrimary \| FullScreenAuxiliary` | 受理、`0x180`（矛盾の検査はない） |

- 設定時に例外を投げうるのは `CanJoinAllSpaces` と `MoveToActiveSpace` の同時指定である。Lua の設定から組み立てる場合、Rust 側で値を検証してから渡す（objc2 からの例外は abort になる）。
- `FullScreenAuxiliary` を足しても、通常の Space でのクリック・フォーカスの結果は変わらなかった（§1）。
- **ネイティブフルスクリーンの Space での表示／非表示の差は、今回は確かめていない。** fixture にフルスクリーンへ入る命令がなく、プローブ側で入るとユーザーの画面が Space ごと切り替わるため。手で確かめるときは、`probe occlusion` を流しながら任意のアプリをフルスクリーンにし、`FullScreenAuxiliary` の有無で occlusion の通知が `hidden` になるかを見る（§5 未確認事項）。

### occlusion の通知（`probe occlusion`）

| 操作 | `occlusionState & Visible` | 通知 |
|---|---|---|
| `orderFrontRegardless` | 1 | visible |
| `orderOut:` | 0 | hidden |
| もう一度 `orderFrontRegardless` | 1 | visible |
| 不透明なパネル（level 26）で全面を覆う | 0 | hidden |
| そのパネルを半透明（`opaque = NO`、黒 50%）にする | 1 | visible |
| 取り除く | 1 | なし |
| 左右 1pt 欠けた不透明なパネルで覆う | 1 | なし |
| `[NSApp hide:]` | 0 | hidden |
| `[NSApp unhideWithoutActivation]` | 1 | visible（アプリは active にならない） |
| `alphaValue = 0` | 1 | なし |

- 通知は 1 操作につき 1 回で、重複も取りこぼしもなかった（0.5 秒以内に届いた）。
- 自分で `alphaValue = 0` にしたり `orderOut` したりしたときも通知は来る（または来ない）ので、「不可視の間は描画を止める」判定は occlusion だけに頼らず、自分で隠した状態と OR で扱う。
- `isOnActiveSpace` は常に 1（`CanJoinAllSpaces`）。
- **未確認のリスク**: 他のアプリの「ほかを隠す」（⌥⌘H）がアクセサリアプリのバーまで隠すかは試していない（ユーザーのアプリが隠れるため）。`NSApplicationDidHideNotification` を受けたら `unhideWithoutActivation` で戻す処理を入れておくのが安全である（`unhideWithoutActivation` が active にしないことは確かめた）。

## 4. glass / blur と layer-hosting の `ContentHostView`

### 実行時の確認

- `NSGlassEffectView`（super は `NSView`）: `contentView` / `setContentView:`、`cornerRadius` / `setCornerRadius:`、`tintColor` / `setTintColor:`、`style` / `setStyle:` がすべてある。`NSGlassEffectViewStyle` は `Regular = 0`、`Clear = 1`。宣言されたプロパティには、ほかに非公開の `_variant`、`_subvariant`、`_interactionState`、`_cornerConfiguration`、`_adaptiveAppearance` などがある（使わない）。
- `NSGlassEffectContainerView`（super は `NSView`）: `contentView` / `setContentView:`、`spacing` / `setSpacing:`。
- 実装は SwiftUI を使っている。`NSGlassEffectView` の subview は `ContentHolderView` と `_NSCoreHostingView<…RootView>` で、内部に Auto Layout の制約を 12 本持つ。外から見た `translatesAutoresizingMaskIntoConstraints` は既定の `YES` のままでよく、`setFrame:` で大きさが変わった。こちらから制約を足さないこと。
- `NSGlassEffectContainerView.subviews` は 2 つ（`contentView` と内部のビュー）。
- `objc2-app-kit 0.3.2` の生成バインディング（`src/generated/NSGlassEffectView.rs`）は上の公開 API と一致する: `NSGlassEffectView::{contentView, setContentView, cornerRadius, setCornerRadius, tintColor, setTintColor, style, setStyle}`、`NSGlassEffectViewStyle::{Regular, Clear}`、`NSGlassEffectContainerView::{contentView, setContentView, spacing, setSpacing}`。cargo の feature は `NSGlassEffectView`（両クラスとも同じファイル）に、`NSResponder` / `NSView`（`cornerRadius` には `objc2-core-foundation`、`tintColor` には `NSColor`）。
- clang では macOS 26 未満を対象にすると `-Wunguarded-availability-new` になる。プローブは `-mmacosx-version-min=26.0` でビルドした。Rust 側も macOS 26 専用の前提でよい（`MACOSX_DEPLOYMENT_TARGET` を下げる場合は、クラスの存在を実行時に確かめる）。

### 階層と Z-order

組んだ階層は bar.md §5.1 のとおり:

```
MeguriBarPanel
 └─ BarRootView (flipped, hitTest → self)
     ├─ [0] BackdropHostView (flipped)
     │       ├─ NSGlassEffectContainerView (spacing 0)
     │       │   └─ contentView: FlippedView
     │       │       └─ NSGlassEffectView (Regular, cornerRadius 12, tint sRGB(0.2,0.3,0.9,0.35))
     │       ├─ NSVisualEffectView (behindWindow, HUDWindow, state active)
     │       └─ NSVisualEffectView (behindWindow, HUDWindow, followsWindowActiveState)  ← 比較用
     └─ [1] ContentHostView (layer-hosting: setLayer: → setWantsLayer:YES, subview なし)
             └─ CALayer (geometryFlipped = YES)
                 ├─ 赤 100×10 at (0,0)
                 ├─ 赤 40×24 at (150,8)    ← glass の上
                 └─ 白の単色レイヤー + A8 の CoreText マスク（"Glass 漢字"）
```

- `ContentHostView.layer` は、`wantsLayer` の前に渡した `CALayer` そのものだった（layer-hosting が保たれる）。
- 兄弟の layer-hosting のビューがあると、AppKit はツリー全体を layer-backed にする（`BarRootView.layer` は `NSViewBackingLayer`）。`BarRootView.layer.sublayers` は `[BackdropHostView の layer, ContentHostView の CALayer]` の順で、subview の順と一致した。
- 画素での確認（プローブ自身の catcher とパネルだけを含む ScreenCaptureKit のキャプチャ）:

| 点（パネル座標、左上原点） | 期待 | 結果 |
|---|---|---|
| (50,5) | `geometryFlipped` で上端の赤 | 赤 `rgb(255,0,16)` |
| (50,30) | 透明 → catcher の緑 | `rgb(0,255,0)` |
| (170,20) | glass の上の内容（赤） | 赤 → **内容は glass の上** |
| (135,20) | glass | `rgb(0,113,0)`（緑を取り込んで暗く着色） |
| (440,20) | blur（active） | `rgb(125,125,125)`（フィルタ付き）／ `rgb(0,163,0)`（フィルタなし） |
| (610,20) | blur（followsWindowActiveState） | `rgb(38,38,38)`：非アクティブの平らな見た目 |
| (740,20) | 透明 | 緑 |
| (325,20) | glass を幅 200→210 に `setFrame:` した後 | 緑 → `rgb(0,113,0)`（frame の同期を確認） |

- テキストは A8（`kCGImageAlphaOnly`）のビットマップに `CTLineDraw` し、単色レイヤーの `mask` に貼る方式で、白い文字が glass の上に正しく出た（目視。§5.2 の A8 マスク方式は成り立つ）。
- **E2E の注意**: ScreenCaptureKit で「特定のウィンドウだけ」のフィルタで撮ると、`behindWindow` の blur は背後を取り込まない（灰色になる）。glass は取り込む。blur の見た目を画素で確かめる E2E は、フィルタなしで撮り、背後に自分の不透明なウィンドウを置くこと。
- 「透明度を下げる」と低電力モードは読み取りだけ（ともに 0）。切り替えての見た目は確かめていない。

## 5. 画面とノッチの座標

### 計測値（`probe screens`）

| 項目 | DELL S3422DWG |
|---|---|
| `CGDirectDisplayID` | 2 |
| UUID | `87A6889C-98B7-47D4-84F3-3A6388BBBF62` |
| `frame` | (0,0 3440×1440) |
| `visibleFrame` | (0,0 3440×1410) |
| `backingScaleFactor` / fps | 1 / 144 |
| `safeAreaInsets` | すべて 0 |
| `auxiliaryTopLeftArea` / `auxiliaryTopRightArea` | (0,0 0×0) / (0,0 0×0) |
| `CGDisplayBounds` | (0,0 3440×1440) |
| `NSStatusBar.systemStatusBar.thickness` | 22 |
| 上の帯 `frame.maxY − visibleFrame.maxY` | **30** |
| 下の帯（Dock） | 0（Dock は自動で隠す設定） |

その時の設定（読み取りのみ）: `com.apple.controlcenter AutoHideMenuBarOption = 2`、`NSGlobalDomain _HIHideMenuBar = 0`、`com.apple.dock autohide = 1`、`orientation = bottom`。

- ノッチのない画面では `auxiliaryTop*Area` は `NSZeroRect`、`safeAreaInsets.top = 0`。ノッチの判定は「`safeAreaInsets.top > 0` かつ両方の aux 領域の幅が 0 でない」とすればよい。
- **macOS 26 のメニューバーの帯は 30pt** で、`NSStatusBar.thickness`（22）とずれる。`anchor = "visible"` の配置と `reserve.set` の計算には `visibleFrame` を使い、`thickness` は使わない。
- メニューバーの自動非表示 4 設定の比較は、ユーザーの設定を変えないため 1 設定（`AutoHideMenuBarOption = 2`、帯 30pt が見えている状態）しか測っていない。値の対応（0〜3 がどの設定か）も未確認。

### 座標の変換

AppKit のグローバル座標（主画面の左下が原点、y は上向き）から、CG / WindowServer のグローバル座標（主画面の左上が原点、y は下向き）へ:

```
H₀   = NSScreen.screens[0].frame.size.height      // 主画面（frame.origin が (0,0) の画面）
x_cg = x_ns
y_cg = H₀ − (y_ns + h)                             // 矩形の上端
// 逆: y_ns = H₀ − (y_cg + h)
```

- 実測: `to_cg(frame) == CGDisplayBounds(id)` が成り立った（単一ディスプレイ）。プローブのパネル (200,1270 800×40) は CG で (200,130 800×40) になり、CGEvent のクリック座標と一致した（§1 のクリックがすべて狙った点へ届いたこと、`BarRootView` で受けた座標がパネル座標と一致したことで確かめた）。
- `H₀` には `NSScreen.mainScreen` を使わない。`mainScreen` は key ウィンドウのある画面で、key にならないバーのプロセスでは主画面と同じ保証がない。`screens[0]` か、`CGDisplayBounds(CGMainDisplayID())` の高さを使う。
- 複数ディスプレイの実例（[multi-display-probe.md](multi-display-probe.md) の構成、ビルトイン 1800×1169 を外部の下に置き CG bounds (978,1440)）に当てはめると、AppKit の frame は (978, −1169, 1800×1169) で、`y_cg = 1440 − (−1169 + 1169) = 1440` となり一致する。ただし今回はビルトインがつながっていないので、この例は計算だけで実測ではない。抜き差しで原点が変わる（同文書 §0-6）ので、変換は `NSApplicationDidChangeScreenParametersNotification` のたびに `H₀` を取り直す。
- ディスプレイの照合は UUID（`CGDisplayCreateUUIDFromDisplayID`）で行う（同文書 §0-1）。`NSScreen` の `deviceDescription[@"NSScreenNumber"]` が `CGDirectDisplayID`。

## 6. `window/` と `render/` を書く人へ

### `window/`

1. `MeguriBarPanel` は objc2 の `define_class!` で `NSPanel` を継承し、`canBecomeKeyWindow` / `canBecomeMainWindow` で `false` を返す。`styleMask` は `Borderless | NonactivatingPanel` を **`initWithContentRect_styleMask_backing_defer` に渡す**（後から `setStyleMask` しない。読み返しでは誤りに気づけない）。
2. `setIgnoresMouseEvents(false)` を必ず明示する。しないと透明部分と glass の上が素通りする。パネルの frame はバーの外接矩形に絞る。
3. `hidesOnDeactivate = false`、`hasShadow = false`、`opaque = false`、`backgroundColor = clearColor`。アプリは `Accessory` にし、`activate` を呼ばない。表示は `orderFrontRegardless`。
4. `collectionBehavior` は `CanJoinAllSpaces | Stationary | IgnoresCycle`（＋ `FullScreenAuxiliary`）。`MoveToActiveSpace` を同時に立てると例外になるので、組み立てる値は固定するか検証する。
5. `BarRootView` は `isFlipped = true`、`acceptsFirstMouse → true`、そして **`hitTest:` で bounds 内なら自分を返す**。マウス・ホバー・スクロールはすべて `BarRootView` で受け、`HitMap` を引く。`NSTrackingArea` は `ActiveAlways | InVisibleRect | MouseEnteredAndExited | MouseMoved` で非 key でも動く。
6. occlusion の通知で描画を止める。自分で隠した状態（`orderOut`、alpha 0）とは別に持つ。`NSApplicationDidHideNotification` で `unhideWithoutActivation` する。
7. 画面の座標は `y_cg = H₀ − (y_ns + h)`（`H₀` は `screens[0]` の高さ）で変換し、画面の構成が変わるたびに取り直す。メニューバーの帯は `NSStatusBar.thickness` ではなく `frame.maxY − visibleFrame.maxY` で測る。ノッチは `safeAreaInsets.top > 0` と aux 領域から純関数で求める。

### `render/`

1. 階層は §5.1 のままでよい。`ContentHostView` は `setLayer(root)` → `setWantsLayer(true)` の順で作り、ルートの `CALayer` に `geometryFlipped = true` を立てる。Taffy の座標（左上原点）をそのまま `frame` に入れてよい。
2. glass は `NSGlassEffectContainerView` の **`contentView` の中**に `NSGlassEffectView` を入れる。`setStyle` / `setCornerRadius` / `setTintColor` は objc2 から直接呼べる。大きさは `setFrame` で同期し、制約は足さない。
3. blur は `NSVisualEffectView` に `blendingMode = BehindWindow`、**`state = Active`**（必須）。
4. 内容の `CALayer` の更新は `CATransaction::setDisableActions(true)` の下で行う（プローブでも glass の `setFrame:` と内容の移動を同じトランザクションで行い、ずれは見えなかった）。
5. テキストは A8 マスク（`kCGImageAlphaOnly` のビットマップに `CTLineDraw`）を単色レイヤーの `mask` に貼る方式が使える。マスク側の `contentsScale` も画面のスケールに合わせる。
6. 画素を確かめる E2E では、blur を含む領域はフィルタなしで撮る（ウィンドウを絞ったキャプチャでは `behindWindow` の blur が背後を取り込まない）。

## 7. 未確認事項

1. ネイティブフルスクリーンの Space で、`FullScreenAuxiliary` の有無によりバーが出る／出ないか、そのとき occlusion の通知がどうなるか（ユーザーの Space を切り替えないため未実施）。
2. ノッチのある画面での `safeAreaInsets.top`、`auxiliaryTopLeftArea` / `auxiliaryTopRightArea` の実値（ビルトインがつながっていなかった）。
3. メニューバーの自動非表示 4 設定それぞれの `visibleFrame`（設定を変えないため 1 設定のみ）と、`AutoHideMenuBarOption` の値の対応。
4. 複数ディスプレイでの座標変換の実測（仮想ディスプレイを足すと普段使いの meguriwm が反応するため、計算での確認のみ）。`probe screens` は `with_virtual_display.py` の下でもそのまま走る。
5. 実トラックパッドでの `scrollWheel:` の `phase` / `momentumPhase`。
6. 他のアプリの「ほかを隠す」がバーを隠すか。
7. 「透明度を下げる」・低電力モードを切り替えたときの glass / blur の見た目と GPU 負荷（bar.md §10-3）。
