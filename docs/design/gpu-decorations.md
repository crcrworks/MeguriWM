# 装飾の GPU 化（方針）

2026-11-23 作成。対象は macOS 26 / Apple silicon（[platform-policy.md](platform-policy.md)）。

オーバーレイ（背景板、ボーダー、代役）および今後の空間・画面系装飾（`dim_special`、`dim_around`、通知 HUD など）を、CPU 描画（`SLWindowContextCreate` → `CGContext` → `SLSFlushWindowContentRegion`）から Core Animation（`CAContext` + `SLSBindSurface` の `CALayer` ツリー）へ段階的に移行するための方針をまとめる。

- 前提の実機調査: [calayer-overlays.md](../research/calayer-overlays.md)（2026-11-23）、[probes/calayer/README.md](../research/probes/calayer/README.md)
- 拡縮しないリサイズの設計: [non-stretch-resize.md](non-stretch-resize.md)
- 現行の実装: [border.md](../development/border.md)、[animation.md](../development/animation.md)、`crates/meguri-sys/src/overlay.rs`
- 依存クレート: `cgs` 0.5.3（`acsandmann/cgs`、GPL-3.0。直接依存を前提とする）

---

## 1. 背景と前提

### 1.1 拡縮しないリサイズ（`GlobalClip`）による構造変化

`293b951`〜`dcdd3f1` で、リサイズを伴うアニメーション・ドラッグ・アニメーション無効時のリサイズは、他アプリのウィンドウ `W` を拡縮せず `GlobalClip` と平行移動で 1:1 表示する構成に移行した（[non-stretch-resize.md](non-stretch-resize.md)）。

- オーバーレイは役割ごとに明確に分かれた。
  - **背景板 `P`**: 1×1pt 単色の自前ウィンドウ。Dock が拡縮と `GlobalClip` で矩形と角丸を付ける。**`reshape` が不要。**
  - **ボーダー**: ウィンドウ 1 枚に 1 枚常駐する長寿命の自前ウィンドウ。ordering group と Dock `UPDATE` でウィンドウに追従する。
  - **代役 `S_old`**: リサイズ前の 1:1 撮影を表示する自前ウィンドウ。常に `GlobalClip(r(t))` 下でクロスフェードまたは切り替えする。
- アニメーションを切った拡大（`place/defer.rs`）では、引き伸ばしを 0 にするため `P` が画面に出るまでパス全体を待つようにした。その結果、形が変わるまでの中央値が `26〜30ms` から `93〜106ms` に延びている（[non-stretch-resize.md §3.3](non-stretch-resize.md#33-シナリオ-c-アニメーションを切ったときのリサイズunmoving)）。`P` の作成と初回表示の待ち時間が体感遅延に直結する状態にある。

### 1.2 CALayer プローブで確定した事実と制約

仮想ディスプレイ（60 Hz、scale 1）での 2 度の実測（[calayer-overlays.md](../research/calayer-overlays.md)）で次が確定した。

| 分類 | 確認された事実 |
|---|---|
| **使えること** | ・`SLSNewConnection` の専用接続でも `+[CAContext contextWithCGSConnection:options:]` と `SLSAddSurface` / `SLSBindSurface` が動く（`surface_errors` はすべて 0）<br>・`order` 後の画面反映（`visible_after_order_ms`）は中央値 `0.05〜0.07ms`（1 フレーム以内）<br>・窓に掛けた `transform`、`alpha`、**`GlobalClip`** が `CALayer` の内容にそのまま効く<br>・表示中の `backgroundColor` 変更は `0.54ms`。`borderWidth` / `cornerRadius` の輪描画も正常<br>・撮影絵（`iossck` の `IOSurface` および `SLSHWCaptureWindowList` の `CGImage`）を `layer.contents` に直接載せて表示できる |
| **致命的な制約** | ・**CA 窓の作成と破棄は CPU 窓の 10〜100 倍遅い。** 毎回作って捨てる使い方では、60 秒負荷で代役作成 p50 が `241〜280ms`、解放 p50 が `337〜377ms` に達した<br>・**作り直しを繰り返すと WindowServer 全体が重くなる。** 並行する AX リサイズまで `0.5ms → 29ms` に悪化した（後片付けの漏れか `CAContext` 破棄コストかは未切り分け） |
| **期待値の境界** | ・並行する `SLSWindowQueryWindows` の **約 50ms（3 フレーム）待ちは CPU と CA の両方で起きる**（アプリのリサイズ適用待ちと推定）<br>・他アプリの撮影時間自体は `iossck`（`7.0ms`）と現行 `SLSHWCaptureWindowList`（`7.5ms`）でほぼ同じ<br>・bit 19（`kSLSCaptureIgnoreDeformingTransforms`）は中身が伸びてずれるうえ縮小では撮れないため不採用 |

したがって、GPU 化で狙うのは「50ms のアプリリサイズ待ちを消すこと」ではなく、次の 3 点である。

1. CPU 描画の `SLWindowContextCreate` / `SLSDeviceLock` 起因の **500ms 待ち・CPU 描画コスト・帯コピーによるティアリング対策（`Overlay::redraw`）をなくす**こと。
2. **背景板 `P` の作成〜初回表示待ちを削減**し、アニメーション無効時の拡大レスポンスを戻すこと。
3. CPU 描画では重い、または不可能な **Hyprland 互換装飾（グラデーションボーダー、`borderangle` 回転、`glow`、ブラー付き `dim_special` / `dim_around`、通知 HUD）を実現**すること。

---

## 2. 基本方針

1. **「使い捨てない（プールまたは常駐）」を絶対条件にする。**
   `CAContext` と `WindowSurface` は生成・破棄が極端に重く、中身更新は `< 1ms` と軽い。短寿命のオーバーレイでも毎回生成・破棄せず、必要数をプールして `alpha = 0` + `order out` で待機させ、再利用する。
2. **全面一括移行はせず、ライフサイクルと効果の大きさ順に段階導入する。**
   `reshape` 不要で即効性が高い背景板 `P` から始め、ボーダー、空間系装飾、代役 `S_old` の順に進める。
3. **ウィンドウ単位の装飾は「1 窓 1 `WindowSurface`（プール）」を維持する。**
   全ウィンドウのボーダーをディスプレイ単位の 1 枚の `CAMetalLayer` にまとめる方式は採らない（§4）。
4. **専用接続の新しい Private API は実行時解決とし、フォールバック経路を保つ。**
   Phase 1 / 2 / 4 で使う `meguri-sys` 側の `CAContext`、`SLSAddSurface` / `SLSBindSurface` / `SLSRemoveSurface` / `SLSSetSurface*`、`SLSRemoveFromOrderingGroup`、`SLSHWCaptureWindowListToIOSurfaceProxying` は `dlsym` / `NSClassFromString` で実行時解決し、解決できない環境では CPU 描画に戻せる形にする（[calayer-overlays.md §危険](../research/calayer-overlays.md#危険)）。なお Phase 3 で直接依存する `cgs` 0.5.3（`compositor/private.rs`）は SkyLight の `SLS*Surface` を通常リンクするため、Phase 3 を有効にしたビルド自体は macOS 26 SkyLight の該当シンボルを前提とする（`CABackdropLayer` / `CAFilter` は `cgs` 内でも実行時解決）。
5. **`cgs` へ直接依存し、接続モデルに応じて使い分ける。**
   `cgs`（GPL-3.0）への直接依存を前提とする。メインスレッド・主接続（`*G_CONNECTION`）で完結する装飾や UI（`backdrop_blur`、`GlassEffectView`、通知 HUD、将来の `WindowSwitcher`・Overview・`TabBar` など）は `cgs` を直接使う。一方、背景板 `P`・ボーダー・代役 `S_old` は専用スレッドと専用 SkyLight 接続（`SLSNewConnection`）および `OVERLAY_LOCK` を要するため、窓・surface の作成と管理は `meguri-sys` の専用接続側で持ち（`cgs::compositor::WindowSurface` と同構成）、`cgs` の `LayerTransaction` や `backdrop_blur` 等の接続非依存ユーティリティはそのまま活用する。

---

## 3. 対象別の設計方針（優先順）

| 段階 | 対象 | ライフサイクル | レイヤー構成 | 主な狙い |
|---|---|---|---|---|
| **Phase 1** | 背景板 `P` | プール常駐（**1×1pt 固定、`reshape` なし**） | root `CALayer` の `backgroundColor` | `dcdd3f1` の拡大待ち（`93〜106ms`）を直接短縮。最小リスクで CA 運用を本番投入 |
| **Phase 2** | ボーダー | 長寿命 + 閉窓時はプール返却 | `CAShapeLayer`（単色・楕円角丸）、`CAGradientLayer` + `CAShapeLayer` マスク（グラデーション・回転）、`shadow*`（`glow`） | `Overlay::redraw` 廃止、色フェード低負荷化、グラデーション・`borderangle`・`glow` の解放 |
| **Phase 3** | 空間・画面系装飾 | ディスプレイ単位で少数常駐 | `CABackdropLayer` + `CAFilter("gaussianBlur")` / `CALayer`（必要に応じ `NSGlassEffectView`） | ブラー付き `dim_special` / `dim_around`、`hl.notification.create`（HUD 通知） |
| **Phase 4** | 代役 `S_old` | プール常駐（`GlobalClip` 活用） | `CALayer.contents` に `iossck` の `IOSurface`（または `CGImage`）をゼロコピー設定 | `CGContextDrawImage` コピー削減（撮影 ~7ms 自体は不変のため後段） |

### Phase 1: 背景板 `P`（最優先）

- `P` は 1×1pt 固定であり、サイズと角丸はすべて Dock の `UPDATE`（拡縮 + `GlobalClip`）が担うため、`SLSSetWindowShape` を一度も呼ばずに運用できる。
- ディスプレイ（scale）ごとに数枚〜十数枚の CA 窓をプールし、未使用時は `alpha = 0` + `order out` で保持する。
- エピソード開始時はプールから 1 枚借りて `backgroundColor` を設定し（実測 `0.54ms`）、明示的な `CATransaction` を `commit` + `flush` して Dock の `Show::Below` で出す。
- [non-stretch-resize.md §5.6](non-stretch-resize.md#5-決めていないこと) の未検証項目「一度画面に出した背景板の使い回し」も同時に解消でき、初回表示待ち（`SEEN_FRAMES`）を短縮できるか実測して判断する。

### Phase 2: ボーダー

- **プール管理**: ウィンドウが閉じたときに `CAContext` を破棄せず、`alpha = 0` + `order out` にしてプールへ戻す（ordering group は `SLSRemoveFromOrderingGroup` / `SLSTransactionRemoveWindowFromWindowOrderingGroup` の有無を含め再利用時の挙動を確認する。scale が変わった場合のみ作り直す）。
- **楕円角丸と輪の描画**:
  - 素の `CALayer.cornerRadius` + `borderWidth` は正円かつ内側描画であり、アニメーション中に縦横比が変わるときの楕円角丸（`border::ring` の `rx != ry`、[border.md](../development/border.md#アニメーション中)）を再現できない。
  - 現行品質を保つため **`CAShapeLayer`** に `CGPath::with_rounded_rect(rect, rx, ry)` を設定して描く。色と角丸の変更は `strokeColor` / `path` の更新と `CATransaction` の `commit` + `flush` のみとなり、4 帯の `CGLayer` コピー（`Overlay::redraw`）は不要になる。
- **Hyprland 互換の拡張装飾**:
  - **グラデーション & `borderangle`**: `CAGradientLayer`（Hyprland `gradient.glsl` の象限式 + OkLab 多点 `locations`）に `CAShapeLayer` を `mask` として貼る。`borderangle` の連続回転は `startPoint` / `endPoint` に対する `CAKeyframeAnimation` を付与すれば、端色を欠くことなく **MeguriWM からの毎フレーム IPC・CPU 負荷ゼロで WindowServer 側だけで 144Hz 回転**できる。
  - **`glow`**: Hyprland 0.57 の `CHyprInnerGlowDecoration`（`inner_glow.glsl`）に合わせ、ウィンドウ内側の角丸マスク内に内向き影（even-odd `shadowPath`）として描く。外側余白（pad）は 0 のため `Companion.by` を変えず、リロードで `enabled` / `range` も即時反映できる。
- **同期の扱い**:
  - 色フェード（800ms）や `borderangle` 回転は SkyLight の移動 transaction と 1 フレームずれても視覚上の問題はない。
  - 同期が厳密に必要なのは **`settle` 時のリサイズ（`SLSSetWindowShape` + `SLSSetSurfaceBounds` + `CAShapeLayer` 更新）と Dock `RESET` の間** だけである。現行の `hold_updates` + `Reply::Settled` のハンドシェイクに加え、`-[CAContext waitForCommitId:timeout:]` または `fence`（`addFence:` / `setFencePort:`）が必要かをプローブで確かめる。

### Phase 3: 空間・画面系装飾（`dim_special`、`dim_around`、通知 HUD）

- ディスプレイごとに 1 枚（または少数）の常駐 CA 窓を置くだけで済み、プール管理や `reshape` 劣化の懸念がない。メインスレッド（`NSApp.run()`）に余力があるため、`cgs` のコンポーネントを直接使う。
- `cgs::compositor::{CgsWindow, WindowSurface, backdrop_blur}` を使い、Dock の `sublevel` でスペシャルワークスペースの直下に置けば、ブラー付き `dim_special` を 144Hz で合成できる。
- `hl.notification.create`（現在 no-op、[config.md](../development/config.md#hl-の-api)）も、`cgs::compositor` や `cgs::view::GlassEffectView` を使った常駐 HUD として実装する。

### Phase 4: 代役 `S_old`

- `S_old` は常に `GlobalClip(r(t))` で切り抜かれるため、プール窓を大きめ固定（または high-water mark 拡張）にし、`contentsGravity = topLeft`・背景透明で `iossck` の `IOSurface`（または `SLSHWCaptureWindowList` の `CGImage`）を `layer.contents` に差し替えることで、窓の再生成も `reshape` も最小化できる。
- 前の `IOSurface` は `cgs` の `PreviewLayer::set_sample` と同じく `CATransaction::setCompletionBlock` まで保持してから解放する。
- **右・下アンカーの注意**: Dock の `mg_translated_transform`（`crates/meguri-dock/native/clip.h`）は窓自身の `bounds.size` を使って右・下アンカーの平行移動を計算する。固定サイズプールを使う場合は、sublayer の `frame` で右・下寄せするか、Dock 側へ絵の論理サイズを渡すか、`SLSSetWindowShape` が軽ければ素直にリサイズする。
- 撮影自体は約 `7.0ms`（現行 `7.5ms` と同等）で改善幅が CPU コピー分に限られるため、Phase 1〜3 の後に判断する。

---

## 4. 不採用とする方式

### 全ウィンドウのボーダーを 1 枚の全画面 `CAMetalLayer` にまとめる方式

ディスプレイごとに 1 枚の `CgsWindow` + `CAMetalLayer` を置き、SDF シェーダで全ウィンドウのボーダーを一括描画する方式は、窓数削減と一定線幅の面では魅力的だが、**MeguriWM のウィンドウボーダー本体には採用しない**。理由は以下の 2 点。

1. **Z-order が破綻する**: タイル・浮動・スペシャルワークスペース・ピン留め・他アプリのポップアップが重なるため、単一レイヤーでは下のウィンドウのボーダーが上のウィンドウの手前に突き抜けるか、逆に後ろへ隠れてしまう（ordering group も使えない）。
2. **Dock `UPDATE` との原子同期が切れる**: ウィンドウは Dock の `SLSTransaction` で動き、Metal は `CAMetalLayer` の `present` で出るため、144Hz アニメーション中にウィンドウとボーダーが 1〜2 フレームずれる。

Metal（`CAMetalLayer`）は、単一 Z-order で完結する空間 UI（`cgs::compositor::{preview, switcher}` を使ったワークスペース Overview やウィンドウ・スイッチャー）に限定して採用する。

---

## 5. 実装前の Go/No-Go 検証基準と実測結果（2026-11-23）

[probes/calayer/calayer.m](../research/probes/calayer/calayer.m) を本番同一構成・`--pool`・10 秒区間統計・`teardown`・`settle`・`ordering-group` へ改修し、仮想ディスプレイ（60 Hz、scale 1）で全 5 項目および §6 #3 を実測した（詳細数値は [calayer-overlays.md §3 度目の実測](../research/calayer-overlays.md#3-度目の実測2026-11-23本番同一構成と-pool)）。

| # | 検証項目 | 合格条件（Go 基準） | 実測結果 | 判定 |
|---|---|---|---|---|
| 1 | **本番同一構成でのフェア比較** | メインスレッドで `NSApplication`（`Prohibited`）の run loop を回し、ワーカーが専用接続で描画する構成で、`cpu` と `ca` の両方が実際に画面へ出ていることを画素で確認する | `cpu_fix: none` で CPU も初回 `0.019ms` で画面到達。`stall` 中の可視率も CPU 93〜98%、CA 97〜100%。**CPU 描画で 500ms 停止を再現**（60 秒で `query_windows` >400ms が **110〜115 回**、painter `draw` **107〜112 回**、cover `draw` **73〜79 回**） | **Go** |
| 2 | **`--pool` 60 秒連続負荷での WS 劣化有無** | プールした CA 窓で 60 秒間、`backgroundColor` 更新（`P`）、`CAShapeLayer` + `SLSSetWindowShape` + `SLSSetSurfaceBounds`（ボーダー）、`iossck` `IOSurface` 差し替え（`S_old`）を回し、10 秒ごとの区間統計で **AX リサイズ・`query_windows`・描画時間・窓数・RSS に経時悪化がない** こと | **reshape なし（`--pool --no-reshape`）**: 60 秒全区間で劣化ゼロ（`query_windows` >400ms **0 回** / Round 1 は初回作成時のみ 1 回、p50 `0.19〜0.22ms` / p99 `9.2〜9.3ms`、painter `draw` p50 `0.06ms`・25,000+ 回で >100ms 0 回、cover `draw` p50 `0.17ms`、`surface_swaps` 1,619/1,619 完了、AX p50 `0.48ms` / p99 `2.3〜2.7ms`、窓数 0、footprint `11.72→11.75 MB`）。<br>**毎サイクル reshape（`--pool --reshape`、実測約 380 回/秒・計 22,664〜22,848 回）**: painter `draw` `0.06ms`・`reshape` `0.23ms`・cover `draw` `0.17ms` は終始一定だが、40〜50 秒付近（累積 15,000 回超）から並行する `query_windows` に 500ms 待ちが出始め（27〜36 回）、AX 全体の p99 は `16.2〜19.1ms`（50〜60 秒区間 p99 は `22.5〜29.9ms`）へ上昇 | **条件付き Go**（reshape なしは完全 Go。ボーダーは `settle` 時のみ低頻度 reshape とする） |
| 3 | **稀な破棄時のリーク有無** | `SLSRemoveSurface` → `setLayer:nil` → `invalidate` → `[CATransaction flush]` → `SLSReleaseWindow`（作成スレッド）で WindowServer に窓や context が残らないこと | 30 往復すべて画面到達（30/30）、`leaked_wids: []`、`leaked_wids_cg: []`、`window_count_before/after: 0→0`、`query_control: {live: 1, after_release: 0}`、footprint `6.58→7.47 MB`、`destroy` p50 `0.26ms` | **Go** |
| 4 | **プール済み `P` の表示レイテンシ** | `order out` 待機中の CA 版 `P` の色を変えて `order in` したとき、`visible_after_order_ms` が安定して 1 フレーム以内であること | `ca-plate-pooled` 5/5 回で `visible_frames = 1`、中央値 **`0.026ms`**（`draw_ms` `0.035〜0.059ms`、CPU 版 `0.150〜0.187ms` の約 1/3） | **Go** |
| 5 | **ボーダー `settle` 時のフレーム同期** | `SLSSetWindowShape` + `SLSSetSurfaceBounds` + `CAShapeLayer` 更新と transform リセットの間で、1 フレームの伸び・欠けが出ない同期手順を確定すること | `hold_updates`（現行の `SLSDisableUpdate`/`SLSReenableUpdate`）で **20/20 回 bad frame 0**（`pre_bad_samples = 0`、`missing_ring = 0`、`stretch = 0`、`call_ms` p50 `12.85ms`）。`none` も `reps_with_bad_frame = 0`（`pre_bad_samples = 1`、`call_ms` p50 `0.30ms`）。`wait_commit` は 3/20 回で欠け・伸び発生（不採用）。`fence` は `SLSTransactionCommit` のアサーション（`txn->fencingRequested == 0`）で異常終了（使用不可） | **Go**（現行 `hold_updates` を採用） |

### 総合判定（2026-11-23 確定）

- **Phase 1（背景板 `P` プール）、Phase 3（空間系装飾・HUD）、Phase 4（代役 `S_old` の `iossck` `IOSurface` プール）**: **無条件 Go**。`--pool --no-reshape` の 60 秒連続負荷で、CPU 描画時に 110〜115 回発生した 500ms WindowServer 停止が **完全に解消**（定常 0 回）し、経時劣化・リークもゼロであることを確認した。
- **Phase 2（ボーダー CA 化）**: **Go（ただし `reshape` は `settle` 時のみに限定）**。アニメーション中・ドラッグ中は現行どおり `SLSSetWindowShape` を呼ばず Dock transform + `CAShapeLayer` パス更新（`0.06ms`、500ms 停止ゼロ）のみとし、`settle` 時の同期には現行 `hold_updates` を維持する。また、毎秒数百回規模の高頻度 `reshape` を行う設計は採らない。

### 研究枠（本命とは分離）

- `SLSTransactionSetWindowOverlayContext(tx, wid, contextId)`（[calayer-overlays.md §1](../research/calayer-overlays.md#窓への結び付け)）が Dock 経由（universal owner）で他アプリの `wid` に直接自前 `CAContext` を結び付けられるなら、ボーダー用の `CgsWindow` や ordering group 自体が不要になる可能性がある。ただし未検証のため、本方針の本命（`SLSBindSurface` + プール）とは切り離して別プローブで扱う。

---

## 6. 未決定事項と解決状況

1. **プールの上限と縮小ポリシー（解決済み）**: いずれも scale 別 LIFO・アイドル TTL 60 秒で実装済み（背景板 `P`: 上限 8 / 常駐 2、ボーダー: 上限 16 / 常駐 4、代役 `S_old`: 上限 6 / 常駐 2）。
2. **`settle` 時の同期手段（解決済み）**: §5 #5 の実測により、現行の `hold_updates`（`SLSDisableUpdate` / `SLSReenableUpdate` + `Reply::Settled`）を採用する。`waitForCommitId:timeout:` と `SLSTransactionGetFencingContext` は使わない。
3. **プールの ordering group 再利用（解決済み）**: `ordering-group` 6 ケースすべてで `group_effective: true`・`verdict: follows_b`（`dragged_by_a: false`）を確認。付け替え時に前のウィンドウへ引きずられないが、防御的に `SLSTransactionRemoveWindowFromWindowOrderingGroup`（または `SLSRemoveFromOrderingGroup`）をプール返却時に呼んでおく（macOS 26.2 に `SLSRemoveWindowFromWindowOrderingGroup` は存在しない）。
4. **`ActivationPolicy` の変更要否**: `cgs::compositor::{CgsWindow, WindowSurface, backdrop_blur}`（`CABackdropLayer`）だけで完結する `dim_special` / `dim_around` / 通知 HUD は `NSApplicationActivationPolicy::Prohibited` のまま実装済みだが、実機描画を E2E で確認する。将来 `cgs::view::GlassEffectView` や `cgs::tabs::TabBar` など `NSWindow` ベースの対話 UI を導入する段階で、`Accessory` への変更が WindowServer の重ね順やクリック挙動に影響しないかを E2E で確認する。
