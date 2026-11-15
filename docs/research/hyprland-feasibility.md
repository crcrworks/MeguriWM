# Hyprland の機能を macOS 26 でどこまで実現できるか（調査）

- 調査日: 2026-11-14（当初は SIP 有効環境での机上調査）
- 実機 PoC 反映: 2026-11-14。SIP 完全無効・`-arm64e_preview_abi` でPoC 1/1b/2/3/4/5を実施。**[PoC 3](poc-results.md#poc3) は静的隠蔽を維持できず不合格、[PoC 5](poc-results.md#poc5) は合格**。§5は現行案の本採用を見送る判断へ確定した。stickyの複数SpaceとPoC 6は未実施。
- 調査環境: macOS 26.2 (25C56), arm64、Apple M5、3440×1440 @144Hz ディスプレイ 1 枚、ネイティブ Space 1 つ（机上調査時は SIP 有効、PoC は SIP 無効で実施）
- 参照したソース:
  - yabai [asmvik/yabai](https://github.com/asmvik/yabai) `b2dc8b4` (2026-11-11)
  - Hyprland [hyprwm/Hyprland](https://github.com/hyprwm/Hyprland) `0767f6347` (2026-11-13)
  - 参考: Rust 製の macOS 用 WM [glide-wm/glide](https://github.com/glide-wm/glide) `ce1593d` (2026-11-13)
- MeguriWM の要件:
  - パフォーマンスを最優先する。
  - キーバインドも MeguriWM 単体で管理する。
  - **性能のためなら SIP を無効化してよい。**
  - **少なくともディスプレイのリフレッシュレート（この環境では 144Hz = 1 フレーム 6.94ms）でループを回す。**

判定の記号:

| 記号 | 意味 |
|---|---|
| ◎ | SIP 有効のまま実現できる（公開 API、またはプロセス内で呼ぶ SkyLight の Private API） |
| ○ | SIP を無効化し、Dock に注入すれば実現できる |
| ? | API の存在は確認済み。他アプリのウィンドウにも効くかは PoC で確かめる必要がある |
| △ | 近似になる、または制約が付く |
| ✕ | 実現できない、または対象外 |

---

## 1. 結論

1. **ウィンドウ管理のロジックはほぼすべて実現できる。** レイアウト 4 種、Lua で書くカスタムレイアウト、dispatcher、ウィンドウルール、ワークスペース、グループ、submap、chord、IPC が該当する。Hyprland と根本的に違うのは**描画まわり**だけ。
2. 描画系の機能が実現できるかどうかは、**「他アプリのウィンドウを WindowServer 上で操作できるか」**だけで決まる。これは Dock.app に注入して、Dock が持つ universal owner 接続を借りれば可能になる。
   - 実績のある操作（yabai が使用）: transform、alpha、system alpha、移動、重ね順、レベル、タグ（sticky・影なし）。
   - 26.2のSkyLightのTransaction APIは、他プロセスへの明度と2×2 warpが反映した。角丸と影の詳細プロパティは今回の経路では効果なし（[PoC 1](poc-results.md)、§4.3）。存在するシンボルだけで描画の可否を決めない。
3. **確実に実現できないもの**は次のとおり。
   - 他アプリのウィンドウの背景ブラー、xray、画面シェーダー。
   - HDR、VRR、tearing、レンダラ設定。
   - layer-shell。
   - ロック画面中に効くキーバインド。
   - C++ プラグイン（関数フック）。
   - アプリ側が閉じたウィンドウの退場アニメーション。
4. **144Hz を守るには、フレームループから AX（アクセシビリティ API）を完全に外す必要がある。** AX はアプリとの同期 IPC なので、遅さがアプリ次第になる。
   - 実測では、初回接触が 15–40ms/アプリ、2 回目以降の読み取りが 0.04–0.2ms/回。書き込みはアプリの再レイアウトを待つ。
   - そこで次のように分担する（§5）。この構造は Hyprland の layout transaction（`misc:transaction_timeout`）と同じ形。
     - **見た目**: WindowServer 側の transform・alpha・移動を、毎フレーム 1 回の `SLSTransaction` でまとめてコミットする。
     - **実サイズ**: AX で非同期に追従させる。
5. **「仮想ワークスペース + T2a」方式 Bは現行の静的隠蔽案では本採用しない**（[PoC 3](poc-results.md#poc3)、§5）。意味づけはロジックで表現できるが、画面外移動は上下左右とも引き戻され、order outもアプリ自身の再表示で解除された。通知による再隠蔽と表示・入力漏れ、復元を検証してから再判断する。
6. **Dock 注入は 2 段階に分け、壊れやすい方（T2b）は使わない**（§3）。
   - **T2a（SLS 代理）**: Dock の中で SLS 関数を呼ぶだけ。
   - **T2b（Dock 内部関数のパッチ）**: Space の作成・削除・即時切替など。yabai は macOS のマイナー更新ごと（26.2 / 26.4 / 26.6 …）にパターン修正を出している。
7. **設定は Lua を推奨する。** Hyprland は 2026-07-22 に hyprlang の設定を削除して Lua 専用になった（`a9902ea65`。2026-11-09 の `6170b35b3` は残っていた参照の削除）。仕様は [hyprland-lua-config.md](hyprland-lua-config.md) にまとめた。dispatcher は `hl.dsp.*`、ルールは `hl.window_rule{}`、カスタムレイアウトは `hl.layout.register`。MeguriWM も Lua（`mlua`）にすると、Hyprland の設計を最も素直に移植できる。

---

## 2. MeguriWM が使える制御手段（ティア）

| ティア | 条件 | 主にできること | 根拠 |
|---|---|---|---|
| **T0** 公開 API | アクセシビリティ権限（＋入力監視、画面収録） | ・AX: 位置とサイズの設定、raise、最小化、閉じる、`AXFullScreen`、タイトル、各種通知<br>・`CGEventTap`: キーとマウスの監視・消費・合成<br>・`NSWorkspace`: アプリの起動・終了・アクティブ化<br>・CGWindowList<br>・CGDisplay<br>・IOKit / IOPM（スリープ抑止など） | — |
| **T1** SkyLight（プロセス内） | SIP 有効のままでよい | ・WindowServer への直接クエリ（`SLSWindowQueryWindows`, `SLSGetWindowBounds`）<br>・ウィンドウ単位の通知（`SLSRequestNotificationsForWindows` + `SLSRegisterConnectionNotifyProc`: 804 破棄 / 808 重ね順 / 1327・1328 Space 作成・破棄 / 1202 cmd+tab など）<br>・raise せずにフォーカス（`_SLPSSetFrontProcessWithOptions` + `SLPSPostEventRecordTo`）<br>・Space 情報の取得<br>・**自プロセスのウィンドウ**（ボーダー、オーバーレイ、グループバー）を他アプリのウィンドウの直上・直下に重ねる<br>・`_AXUIElementCreateWithRemoteToken`（他 Space にあるウィンドウの AX 参照を総当たりで得る） | `yabai/src/misc/extern.h`、`yabai/src/mission_control.c:7` |
| **T1+** macOS 26 で追加された SIP 有効の手法 | 同上 | ・ウィンドウを別 Space へ移動: 内部リンケージの `SLSPerformAsynchronousBridgedWindowManagementOperation` と `SLSBridgedMoveWindowsToManagedSpaceOperation` を Mach-O のシンボル表から探して呼ぶ<br>・Space 切替: 高速度の DockSwipe ジェスチャーを合成すると、切替アニメーションを飛ばせる | `yabai/src/space_manager.c:665`, `:927`、yabai v7.1.19–7.1.25 |
| **T2a** Dock 注入: SLS 代理 | SIP の一部無効化、`-arm64e_preview_abi`、ペイロードの注入に root | Dock の接続（universal owner）で**他アプリのウィンドウ**を操作する:<br>・`SLSSetWindowTransform` / `SLSTransaction*`<br>・alpha と system alpha<br>・`SLSMoveWindowWithGroup`（アプリを介さない WindowServer 側の移動）<br>・`SLSOrderWindow`<br>・Level / SubLevel<br>・Tags（bit 11 で sticky、bit 3 で影なし）<br>・Dock 内部関数のパターン検索は不要 | `yabai/src/osax/payload.m:595-930`。[PoC 1](poc-results.md) で MeguriWM 独自ペイロードから直接確認（transform / alpha / system alpha / 移動 / order / level / sublevel / tags）。ただし **sticky（bit 11）の複数 Space 横断表示は単一 Space 構成のため未確認** |
| **T2b** Dock 注入: 内部関数パッチ | 同上 | Space の作成・削除・並べ替え・ディスプレイ間移動、即時フォーカス、切替アニメーション時間のパッチ。**OS のマイナー更新ごとにバイトパターンが変わる** | `yabai/src/osax/arm64_payload.m`、CHANGELOG |
| **T3** 研究対象 | AMFI も無効化して私的 entitlement を付与？ | `SLSSetUniversalOwner` と `_CGXCallerIsUniversalOwnerProcess` は存在する。MeguriWM 自身を universal owner にできれば Dock 注入が要らなくなるが、可否は不明。優先度は低い | `docs/research/probes/symdump.c` |

**方針**: ◎ の機能は T0/T1 だけで作る。性能と見た目に関わる部分は T2a に寄せる。T2b は原則使わない。SIP 有効の環境向けに、T2a が使えない場合のフォールバック（性能の落ちるモード）も用意しておく。

> **2026-11-14 更新**: SIP 無効を前提とし、SkyLight を AX より優先、最初の開発では AX へのフォールバックを実装しない方針に変更した。上記の「フォールバックも用意しておく」は [docs/design/platform-policy.md](../design/platform-policy.md) で置き換えた。

---

## 3. この Mac での実測（読み取り専用プローブ）

再現手順は [probes/README.md](probes/README.md) にある。

| 項目 | 結果 |
|---|---|
| yabai が使う Private シンボル（`dlsym`） | **95 / 95 が存在** |
| 内部リンケージのシンボル（`SLSPerformAsynchronousBridgedWindowManagementOperation`, `CGSGetConnectionPortById`） | Mach-O のシンボル表から見つかった |
| ObjC クラス `SLSBridgedMoveWindowsToManagedSpaceOperation` | 存在 |
| `CGWindowListCopyWindowInfo`（画面上の 31 ウィンドウ） | 0.273 ms/回 |
| `SLSWindowQueryWindows`（同じ 31 ウィンドウ） | **0.044 ms/回**（約 6 倍速い） |
| `SLSGetWindowBounds`（アイドル時、逐次 1 枚ずつ） | **0.0056 ms/ウィンドウ** |
| `SLSGetWindowBounds`（**描画負荷下**、20 枚を毎フレーム逐次） | **約 6ms/20 枚**（中央値 5.7〜6.0ms、p95 6.5〜6.8ms）。[PoC 1](poc-results.md) |
| まとめ読み `SLSWindowQueryWindows` + `SLSWindowIteratorGetBounds`（描画負荷下、20 枚） | **0.08ms/20 枚**（p95 0.09ms）。[PoC 1b](poc-results.md) |
| AX: アプリへの初回接触（ウィンドウ一覧の取得） | **14–39 ms/アプリ**（接続を確立するコスト） |
| AX: 2 回目以降のウィンドウ一覧の取得 | 0.04–0.21 ms/回 |
| AX: 2 回目以降の位置の読み取り | 0.03–0.13 ms/ウィンドウ |
| AX の書き込み（サイズ→反映）| ネイティブ 9〜51ms、移動→反映 6〜11ms（種別依存）。EUI は OFF 必須。[PoC 2](poc-results.md) |

ここから言えること（[PoC 1](poc-results.md) / [1b](poc-results.md) で更新）:

- **読み取りは必ずまとめ読みする。** `SLSGetWindowBounds` を 1 枚ずつ逐次呼ぶと、描画負荷下では 20 枚で約 6ms かかり、144Hz 予算（6.94ms）をほぼ食い潰す（commit がなくても WindowServer の CPU を ~19% 使い、最大 28ms の待ちが出る）。`SLSWindowQueryWindows` + `SLSWindowIteratorGetBounds` の 1 回のまとめ読みなら 20 枚で 0.08ms。**フレームループで逐次 getter を回してはいけない。**
- さらに、毎フレーム全ウィンドウを読む必要もない。806（移動）/807（リサイズ）通知が来たウィンドウだけまとめ読みし、それ以外はキャッシュする（[PoC 1b](poc-results.md) の通知計測）。
- AX の読み取りは、AX でしか取れない情報（タイトル、role、最小化状態など）に限る。
- 起動時の AX 初回接触はアプリごとに数十 ms かかる。**アプリごとのスレッドで並列に行う。**
- AX の書き込み（実サイズ変更）はアプリ依存で中央値 9〜51ms かかり、144Hz で追従できるアプリ種別はない。EUI（`AXEnhancedUserInterface`）が ON だとアプリがアニメーションして最終サイズに届かないため、**書き込み中は必ず OFF**にする（[PoC 2](poc-results.md)）。

---

## 4. 144Hz ループの設計（性能要件への回答）

### 4.1 「144Hz で回す」の解釈

連続的に更新する処理は、**ディスプレイの vsync に同期して 1 フレーム 6.94ms 以内で回す**。対象はアニメーション、マウスのドラッグ・リサイズ、ジェスチャーへの追従、スクロールレイアウトのビューポート。キー入力などの離散イベントはその場で状態に反映し、次の vsync でコミットする（遅延は最大 1 フレーム）。何も変化がないアイドル時はループを止め、CPU 使用率を 0% にする。

> アイドル時も常に 144Hz でポーリングし続けたいという意図なら、それも可能。ただし電力の無駄なので推奨しない。

### 4.2 原則: 見た目（WindowServer）と実ジオメトリ（AX）を分離する

```
 入力 (CGEventTap スレッド) ──► コアスレッド: 状態 → レイアウト → 目標矩形
                                   │
         ┌─────────────────────────┴───────────────────────┐
         ▼ (毎 vsync, ≤6.94ms)                              ▼ (非同期・最新値だけ残す)
  見た目: 1 フレーム 1 SLSTransaction                 実ジオメトリ: アプリごとの AX ワーカー
   ・bounds は 806/807 が来た窓だけまとめ読み          ・最終サイズを AX で 1 回だけ設定
     (SLSWindowQueryWindows, 20 枚で 0.08ms)           ・応答しないアプリの影響はそのスレッドに留まる
   ・それ以外はキャッシュを使う                        ・AXEnhancedUserInterface を一時的に OFF（必須）
   ・transform = 実 bounds → 今フレームの見かけ矩形     ・位置は AX で動かさず WindowServer 側で行う
   ・alpha / 移動 / 重ね順 / ボーダーも同じ            ・サイズ変更時は移動先を考慮して順序を決め、
     Transaction に入れて原子的にコミット                読み戻して再試行（画面端の切り詰めに注意）
         ▼                                                   │
   Dock ペイロード（T2a）が SLSTransactionCommit ◄── 完了は SLS 通知で検知 ─┘
```

- **読み取りは毎フレーム全走査しない。** 逐次 getter を 20 枚回すと描画負荷下で約 6ms かかる（[PoC 1](poc-results.md)）。806/807 通知が来たウィンドウだけ `SLSWindowQueryWindows` でまとめ読みし（20 枚でも 0.08ms）、それ以外はキャッシュする（[PoC 1b](poc-results.md)）。
- **アニメーション**の流れは次のとおり。Hyprland と同じく、途中は古いバッファが伸縮して見える。
  1. 開始時に最終サイズを AX で非同期に発行する（EUI は OFF）。
  2. 毎フレーム、対象ウィンドウの実 bounds を上記の方針で取得する（まとめ読みかキャッシュ）。
  3. 今フレームの見かけ矩形と実 bounds の差を transform で埋める。
  4. アプリのリサイズが終わると実 bounds が変わり、transform が自動的に恒等変換へ近づく。
- **ボーダーなど自前の装飾**も同じ Transaction で動かすので、ウィンドウとずれない。JankyBorders 型の「後から追いかける」遅れが出ない。
- **ドラッグ移動**は WindowServer 側の移動（`SLSMoveWindowWithGroup`）で行う。yabai もマウスドラッグにこの経路を使っている（`yabai/src/event_loop.c:1261`）。**位置の変更にはアプリの協力が要らない。**
- **リサイズ**はアプリの再描画を待つしかない。この部分は、どのアプリでも 144Hz で追従することは保証できない（Hyprland も同じ）。見た目は transform で 144Hz を保ち、中身は後から追いつく。
- **SIP 有効時のフォールバック**: glide と同じ方式で、AX で位置だけを毎フレーム書く。glide は 100fps の `CFRunLoopTimer` で、1 ウィンドウ 1 フレームあたり 1 回の AX 呼び出し、サイズは途中と最後だけ設定している。**144Hz は保証できない**ので、このモードではアニメーションを簡略化するか無効にする。

### 4.3 26.2 の SkyLight にある Transaction API（抜粋、`symdump` で列挙）

`SLSTransactionSetWindowTransform`, `SetWindowTransform3D`, `SetWindowWarp`, `SetWindowAlpha`, `SetWindowAlphaAnimated`, `SetWindowSystemAlpha`, `MoveWindowWithGroup`, `OrderWindow`, `OrderWindowGroup`, `SetWindowLevel`, `SetWindowSubLevel`, `SetWindowTags`, `SetWindowShadowProperties`, `SetWindowSystemShadowProperties`, **`SetWindowCornerRadius`**, `SetWindowSystemCornerRadius`, **`SetWindowBrightness`**, **`SetWindowContentBlurRadius`**, **`SetSpaceTransform`**, `SetSpaceAlpha`, `MoveWindowsToManagedSpace`, `SetManagedDisplayCurrentSpace`, `DeferWindowMoveEvents`, `Wait`, `CommitUsingMethod` など。

太字の API が他アプリのウィンドウにも効けば、Hyprland の `rounding`、`dim_inactive`、`wobble`（ワープ）、ワークスペース単位のアニメーションに近いものが実現できる。[PoC 1](poc-results.md) で他プロセスのウィンドウに対して検証した結果:

- `SetWindowTransform` / `SetWindowAlpha` / `SetWindowSystemAlpha` / `MoveWindowWithGroup` / `OrderWindow` / `OrderWindowGroup` / `SetWindowLevel` / `SetWindowSubLevel` / `SetWindowTags`: **効く**。
- `SetWindowBrightness`: **効く**（中立 0、負値で暗く、正値で明るく、1 で白飛び。dim に使える）。
- `SetWindowWarp`: **効く**（2×2 メッシュで台形に描画。wobble の基盤。物理演算・大メッシュの性能は未計測）。
- `SetWindowCornerRadius` / `SetWindowSystemCornerRadius`: 今回の経路・値では**描画に効果なし**（他手法での角丸まで否定はしない）。
- `SetWindowShadowProperties`: 今回の設定（AppKit の実キー）では**効果なし**。影の単純な ON/OFF は Tags bit 3 で可。
- `SetSpaceTransform` / `SetSpaceAlpha` / `CommitUsingMethod` 他の Space 系・未使用 API は未検証。`CommitUsingMethod(3/4)` は run loop を持たない Dock ワーカーでは同スレッドの `[CATransaction flush]` がないと反映しない（[PoC 1](poc-results.md)）。

### 4.4 スレッドとループの構成（初期案）

| スレッド | 役割 | 根拠・注意点 |
|---|---|---|
| main | `NSApp.run()`。NSWorkspace の通知、自前ウィンドウ（ボーダーやバー）の所有 | macOS 26 では素の `CFRunLoop` だと Space 関連の通知が届かない（glide `8de45f1`、yabai#2680） |
| input | キーボードとマウスの `CGEventTap`（優先度の高い QoS）。コールバックでは判定とキュー投入だけ行い、AX は呼ばない | タイムアウトで tap が無効化されたら自動で再有効化する（glide `0236981`） |
| core | 状態、レイアウト、アニメーション。ディスプレイごとの `CADisplayLink`（`NSScreen.displayLink`, macOS 14+）で駆動する。専用スレッドの run loop で回し、**QoS は default 以上（user-interactive 推奨）。utility 以下は禁止** | `CVDisplayLink` は macOS 15 で非推奨。リフレッシュレートが混在するマルチモニターに対応する。QoS は [PoC 4](poc-results.md) で確定（utility は CPU 過負荷で欠落 744 と破綻、default 以上は欠落 0） |
| AX ワーカー × アプリ数 | アプリごとに `AXObserver` と `CFRunLoop` を持つ。要求は最新値だけ残して捨てる | glide の方式。`AXUIElementSetMessagingTimeout` は短めに設定する |
| Dock ペイロード | T2a の SLS 代理。フレームごとに 1 メッセージを送り、Dock 側で 1 Transaction にまとめて `SLSTransactionCommit(tx, 0)`（**通常の非同期を基本**）でコミットする | 同期 commit は 6〜7ms 級の最大待ちが出た。`CommitUsingMethod(3/4)` を使うなら同スレッドの `[CATransaction flush]` が必要。いずれも「p95 は予算内だが毎フレーム 144Hz 提示は保証しない」（[PoC 1](poc-results.md)） |

フレーム内のホットパスでは、メモリ確保、ロックの奪い合い、AX、Lua を禁止する。Lua はイベントと設定の処理にだけ使い、Hyprland と同じくウォッチドッグで時間を制限する。

**[PoC 1b](poc-results.md) / [PoC 4](poc-results.md) で確定したループの要点**: 毎フレームの処理（806/807 の窓だけまとめ読み + 20 transform を 1 Transaction でコミット）は、QoS が default 以上なら全処理 p99 0.24ms・最大 2.9ms、フレーム欠落 0・予算超過 0 に収まる。コアループで逐次 getter を回す初期案（§4.2 の旧版）は [PoC 1](poc-results.md) で予算を食い潰したため撤回した。

---

## 5. ワークスペース方式の比較

| 観点 | A: ネイティブ Space（yabai 型） | **B: 仮想ワークスペース + T2a（現行案は不採用）** | C: 仮想ワークスペース + AX のみ（AeroSpace 型） |
|---|---|---|---|
| 切替の速さ | 速い（T2b の即時フォーカス、または T1+ のジェスチャー合成） | 20枚の隠蔽IPCはp95 2.253ms。ただし持続性は不合格（[PoC 3](poc-results.md#poc3)） | 遅い（ウィンドウ数 × AX 呼び出し、アプリ依存） |
| 切替アニメーション | 難しい（切替は Dock が行い、画面外のウィンドウは描画されない） | **◎ 実ウィンドウを transform でスライドできる** | ✕ 実質不可 |
| Space の作成・削除・モニター間移動 | T2b が必要（OS 更新で壊れる） | ロジックだけで済む | ロジックだけで済む |
| Hyprland の意味づけとの一致 | △（Space 数の上限や Dock の制約） | ◎ | ◎ |
| Mission Control / Exposé | ◎ 正しく表示される | △ order outなら対象窓が消える。alphaのみでは透明な配置・窓名が残る（[PoC 3](poc-results.md#poc3)） | △ 全ワークスペースのウィンドウが表示される |
| cmd+tab や Dock からのアクティブ化 | OS が Space を切り替える | NSWorkspace / Carbonで検知可。cmd+tabのアイコンは隠せない（[PoC 3](poc-results.md#poc3)） | アクティブ化を検知して自分で切り替える |
| ネイティブフルスクリーン | OS の管理 | 別 Space になるので管理対象外として扱う | 同じ |
| OS 更新への耐性 | 低い（T2b） | 中（T2a は SLS の関数シグネチャにだけ依存する） | 高い |

**方式 Bの確定判断: 現行の静的隠蔽案は本採用しない。** 根拠は [PoC 3](poc-results.md#poc3)。

- **画面外移動を隠蔽の保証にしない。** Dock経由の非Transaction / Transaction移動は直後に成功しても、上下左右・遠方の10条件すべてで20枚が画面に一部重なる位置へ戻った。発生主体は未切り分け。
- **order outは次の実装候補。** MCから対象窓群を除外でき、Exposéも `No Available Windows` になる。system alpha 0は単体ではクリック透過するが、窓名や透明な配置が残る。
- **自己再表示への対処が必須。** order out + system alpha 0でもアプリ自身のorder-front / frame書き戻しでordered-inとクリック受信が復活した。通常alphaのgetterからsystem alphaの持続性を推定しない。
- **次の設計は通知で維持する。** 論理的なhidden集合を持ち、806/808・アクティブ化に応じて再隠蔽する。NSWorkspaceを基本に所属workspaceへ切り替え、Carbonを補助とする。合成操作→NSWorkspaceはcmd+tab p95 63.086ms（N=18）、Dock p95 29.011ms（N=20）。OSの切替時間を含む。
- **本採用の条件。** 再隠蔽までの描画・入力漏れ、自分が生成する通知とのループ、通常アプリ種別、正確な重ね順復元を検証する。今回のfixtureの状態値は戻ったが重ね順は一致しなかった。再隠蔽ループ自体は未実装。
- **マルチモニターは設計のみ。** 全displayの矩形Uの外へ `y=minY(U)-H-margin` と置けば要求上の重なりはなくなるが、座標が引き戻される限り実装上の保証にならない。order outなら退避領域は不要。display変更時は非表示→再計算→読み戻しが必要。

この判断は方式 Bの将来的な実現可能性を否定せず、ネイティブSpace方式の合格を示すものでもない。stickyの複数SpaceとPoC 6は許可がなく未実施（[残条件](poc-results.md#poc-remaining)）。

---

## 6. 機能ごとの実現可能性

### 6.1 レイアウト

| 機能 | 判定 | 手段・備考 |
|---|---|---|
| dwindle（`togglesplit`, `swapsplit`, `rotatesplit`, `preselect`, `splitratio`, `movetoroot` など） | ◎ | 純粋なロジック |
| master（`orientation center` などを含む） | ◎ | 純粋なロジック。ウルトラワイド（3440×1440）では center master が実用的 |
| monocle | ◎ | ロジックのみ。非表示はワークスペースと同じ仕組みを使う |
| scrolling（niri 型のカラム帯） | △ | 可視部分の144Hz追従はT2aの移動 / transformが候補。ただし画面外の保持は引き戻されるため、非表示維持を追加検証する（[PoC 3](poc-results.md#poc3)、§5）。マルチモニターも未実証 |
| Lua カスタムレイアウト（`hl.layout.register`） | ◎ | レイアウト変更時にだけ実行し、フレームごとには実行しない。ウォッチドッグを付ける |
| layout transaction（`misc:transaction_timeout`） | ◎ | §4.2 の設計そのもの。AX のサイズ反映を最大 N ms 待ってから一括コミットする |
| `single_window_aspect_ratio`、gaps（CSS 形式）、`gaps_workspaces` | ◎ | ロジック |
| 最小・最大サイズ | △ | アプリ側の最小サイズは強制できない。サイズ制約を考慮して解くレイアウトにする（glide の `MAX_FRAME_ATTEMPTS` と同じ問題） |

### 6.2 dispatcher（`hl.dsp.*`）

| 機能 | 判定 | 手段・備考 |
|---|---|---|
| focus（方向、モニター、ワークスペース、ウィンドウ、urgent_or_last、last） | ◎ | T1 で raise せずにフォーカスするか、raise 付きでフォーカスする。urgent は §6.8 を参照 |
| move / swap / center / cycle_next / move into/out of group | ◎ | レイアウトの操作と AX、T2a |
| resize（数値指定、マウス、keep_aspect_ratio）、drag | ◎ / ○ | AX だけでも可能。滑らかにするには T2a |
| float / pseudo / pin | ◎ | pin は仮想ワークスペースなら「どのワークスペースでも表示する」だけで済む（ネイティブ Space 方式なら T2a の sticky タグが必要） |
| fullscreen `maximized` | ◎ | 作業領域いっぱいに広げる |
| fullscreen `fullscreen` / `fullscreen_state`（internal / client を別々に扱う） | △ | client 側は `AXFullScreen`（ネイティブ、別 Space、アニメーションあり）。internal 側でメニューバーまで覆うには、メニューバーの自動非表示か T2a のレベル操作が必要（要 PoC） |
| `bring_to_top` / `alter_zorder` | ◎ / ○ | top は AXRaise。bottom や任意の順序は T2a の `OrderWindow` |
| close / kill / signal | ◎ | AX で閉じるボタンを押す、または `kill(pid)` |
| tag / clear_tags / set_prop / toggle_swallow / deny_from_group | ◎ | ロジック（swallow は §6.8） |
| workspace 系（show / rename / change_id / move を monitor へ / swap_monitors） | ◎ | 方式 B なら全部ロジックで済む |
| special workspace（`toggle_special`） | ◎ | 方式 B で、現在のワークスペースの上に重ねて表示する。dim は自前のオーバーレイ |
| groups（toggle / next / prev / active / move_window / lock） | ◎ | §6.5 |
| cursor.move / move_to_corner | ◎ | `CGWarpMouseCursorPosition` |
| submap | ◎ | §6.3 |
| pass / send_shortcut / send_key_state | ◎ | `CGEventPostToPid`、または T1 の `SLPSPostEventRecordTo` |
| global（アプリが登録するグローバルショートカット） | ✕ | macOS に対応するプロトコルがない。IPC で代替する |
| exec_cmd（ルール付き）/ exec_raw | ◎ | `posix_spawn`。`open -a` 経由なら NSWorkspace の完了ハンドラから pid を得て、ルールを pid に結び付ける |
| layoutmsg / exit / reload_config / event / no_op | ◎ | — |
| dpms / force_idle | △ | ディスプレイ全体のスリープは可能。モニター単位は不可 |
| force_renderer_reload / release_input_capture | ✕ | 対象外 |

### 6.3 キーバインド（MeguriWM 単体で管理）

> **[PoC 5](poc-results.md#poc5) 合格。** 固定バインドの判定は合成2000件で中央値0.125µs / p95 0.291µs / 最大4.125µs、物理一致50件で0.500 / 1.416 / 2.166µs。実際のTimeout / ByUserInput通知から自動復帰し、物理repeatを判別した。Secure Input中は入力先61件に対して監視側0件、解除後は再開。複雑なchordやコマンド実行時間はこの測定に含まない。

| 機能 | 判定 | 手段・備考 |
|---|---|---|
| キー入力の取得と消費 | ◎ | 能動 `CGEventTap`。固定バインドの消費/透過と無効化復帰を実測（[PoC 5](poc-results.md#poc5)）。callbackは判定とキュー投入に限定しAX/Luaを呼ばない |
| `release` / `repeating` / `non_consuming` / `transparent` / `ignore_mods` / `description` | ◎ | `kCGKeyboardEventAutorepeat`で物理長押しのrepeatを確認。固定バインドの透過も実測。全設定オプションを実装・試験したわけではない（[PoC 5](poc-results.md#poc5)） |
| `long_press` / `click` / `drag` | ◎ | タイマーと状態機械 |
| `mouse`（`bindm` 相当）、スクロールのバインド | ◎ | マウス用の event tap |
| chord（複数キーの同時押し） | ◎ | Hyprland の chord 解決を移植する。Hyprland には vim 型の順次キー列はない（submap で代替できる） |
| submap（`reset`、`catchall`） | ◎ | — |
| `device`（デバイスごとのバインド） | △ | `CGEvent` からはデバイスを判別できない。IOHIDManager（入力監視権限）と突き合わせる必要がある |
| `switch:`（蓋の開閉など） | △ | IOKit のクラムシェル状態の通知 |
| `locked`（ロック画面中も有効） | ✕ | loginwindow の安全な入力領域には介入できない |
| `dont_inhibit`（入力の抑止を無視） | ✕ | Secure Input中はtapの受信0件。Carbon hotkeyも登録成功だが通知0件で、fallbackには採用しない。Secure Input中はバインドを停止し、迂回しない（[PoC 5](poc-results.md#poc5)） |
| キー名（xkb の keysym） | ◎ | 仮想キーコードと `UCKeyTranslate` / TIS で、レイアウトを考慮して変換する |
| gesture（swipe / pinch、ワークスペース移動、移動・リサイズ） | ○ / △ | トラックパッドは event tap のジェスチャーイベントか、Private の `MultitouchSupport.framework`（SIP 有効で使える）。ジェスチャーに 1:1 で追従するには T2a の transform が必要。macOS 標準の 3・4 本指ジェスチャーは設定で無効にしてもらう |
| `hl.on("input.keyboard.key")`（Lua でキーを横取り） | △ | event tap のコールバックで Lua を呼ぶと遅延の原因になる。非同期の通知だけにする |

### 6.4 ルール

| 機能 | 判定 | 手段・備考 |
|---|---|---|
| matcher: `class`（bundle id / アプリ名）、`title`、`initial_class` / `initial_title`、`float`、`fullscreen`、`pin`、`focus`、`group`、`tag`、`workspace` | ◎ | AX の title、`NSRunningApplication` |
| matcher: `modal` | ◎ | AX の `AXModal` 属性、シートの subrole |
| matcher: `content`（video / game） | △ | `LSApplicationCategoryType` などから推定する |
| matcher: `xwayland` / `xdg_tag` | ✕ | 代わりに macOS 固有の `role` / `subrole`（AXStandardWindow / AXDialog / AXFloatingWindow）を matcher に**追加すべき** |
| 配置系の effect: `float`, `tile`, `move`, `size`（式を使える）, `center`, `pseudo`, `monitor`, `workspace`, `group`, `persistent_size`, `keep_aspect_ratio`, `scrolling_width` | ◎ | — |
| `min_size` / `max_size` | △ | レイアウト上の制約としては ◎。アプリ自体の最小サイズは変えられない |
| `pin` | ◎ / ○ | 方式 B なら ◎ |
| `stay_focused` / `focus_on_activate` / `no_follow_mouse` | ◎ | フォーカスを制御するロジック |
| `no_initial_focus` / `no_focus` | △ | アプリが自分でアクティブになるのは止められない。直後にフォーカスを戻すので、一瞬ちらつく |
| `suppress_event`（fullscreen / maximize / activate） | △ | 起きた後で打ち消すことしかできない |
| `idle_inhibit` | ◎ | `IOPMAssertionCreateWithName` |
| `confine_pointer` | △ | event tap でカーソルを押し戻す |
| `scroll_mouse` / `scroll_touchpad`（スクロール倍率） | ◎ | event tap でスクロールイベントを書き換える |
| `no_close_for` | △ | WM 経由で閉じる操作は止められる。アプリ自身の閉じるボタンは止められない |
| `opacity` | ○ | T2a の alpha |
| `border_color` / `border_size` | ◎ | 自前のオーバーレイウィンドウ（T1）。T2a と同じ Transaction で動かせばずれない |
| `rounding` / `rounding_power` | △ / ✕ | [PoC 1](poc-results.md): 他プロセスへの `SLSTransactionSetWindowCornerRadius`（System 版・標準／枠なし）では描画に変化なし。角丸は自前オーバーレイ側で近似する。squircle の power は不可 |
| `dim_around` | ◎ | 自前のオーバーレイをフォーカス中のウィンドウの直下に置く |
| `no_dim` / dim 系全般 | ◎ / ○ | オーバーレイなら ◎。[PoC 1](poc-results.md): `SetWindowBrightness` は他プロセスに効く（負値で暗く）ので、より軽い dim が可能 |
| `no_shadow` | ○ | T2a のタグ bit 3 |
| `animation` / `no_anim` | ○ | §6.6 |
| `no_blur` / `opaque` / `xray` / `force_rgbx` / `nearest_neighbor` / `tonemap` / `immediate` / `no_vrr` / `render_unfocused` / `sync_fullscreen` / `no_auto_hdr` | ✕ | レンダラの機能 |
| `no_screen_share` | ✕ / ? | 他アプリのウィンドウの共有状態を変える API があるかは未調査 |
| `allows_input` / `no_shortcuts_inhibit` / `no_xdg_drags` | ✕ | 対象外 |
| ワークスペースルール（`monitor`, `default`, `persistent`, `gaps_*`, `border_size`, `no_border`, `on_created_empty`, `default_name`, `layout`, `layout_opts`, `animation`） | ◎ | `no_rounding` / `no_shadow` は上記に準じる |
| layer rule | ✕ | layer-shell がない。外部バー（SketchyBar など）用には予約領域と IPC イベントを提供する |
| ルールを実行時に有効・無効にする、再評価する | ◎ | — |

### 6.5 ワークスペースとグループ

以下の◎はロジックの実現可能性。非アクティブ窓を隠し続けるbackendは [PoC 3](poc-results.md#poc3) で不合格であり、方式 Bの本採用には§5の追加検証が必要。

| 機能 | 判定 | 手段・備考 |
|---|---|---|
| 番号付き / 名前付き / special（モニターごと）/ persistent / モニターごとの既定ワークスペース | ◎ | 方式 B |
| 指定方法: `+N`, `m+N`, `e+N`, `r+N`, `empty`, `prev`, `previous_per_monitor`, `next` | ◎ | ロジック |
| セレクタ: `r[]`, `s[]`, `n[]`, `m[]`, `w[...]`, `f[]` | ◎ | ロジック |
| `workspace_back_and_forth`, `allow_workspace_cycles`, `hide_special_on_workspace_change`, `close_special_on_empty` | ◎ | — |
| `initial_workspace_tracking`（起動したワークスペースに開く） | ◎ | exec した pid と、起動時に表示していたワークスペースを結び付ける |
| ワークスペースのスワイプジェスチャー | ○ | T2a の transform で指に追従させる |
| グループ（タブ） | ◎ | 全メンバーを同じ矩形に置き、アクティブなもの以外は非表示にする |
| グループバー（タイトル、スクロールでの切替、中クリックで閉じる、ドラッグでの出し入れ） | ◎ | 自前の NSWindow と CALayer。タイトルは AX、アイコンは `NSRunningApplication.icon`。ブラー設定は自前ウィンドウなので可能 |
| macOS 標準のウィンドウタブ（NSWindow tabbing） | 要対応 | タブ 1 つずつが別の AX ウィンドウとして見えるが、表示されるのは 1 つだけ。グループとして扱う必要がある |

### 6.6 アニメーション

| 機能 | 判定 | 手段・備考 |
|---|---|---|
| `windowsMove`（移動・リサイズ） | ○ | §4.2 の transform 方式。SIP 有効時は AX で位置だけを動かすフォールバック（△） |
| `windowsIn`（slide / popin / gnomed / fade） | ○ / ? | SLS のウィンドウ作成通知を受けた直後に alpha を 0 にするか transform を初期値にする。最初の 1 フレームが見えてしまうかは要 PoC |
| `windowsOut` | △ | WM から閉じる場合は、閉じる前にスナップショットを取り（`SLSHWCaptureWindowList`、画面収録権限）、代理ウィンドウを退場させる（yabai の proxy と同じ方式）。アプリ自身が閉じた場合はバッファが消えるので ✕ |
| fade 系（`fadeIn` / `Out` / `Switch` / `Dim` / `Shadow`） | ○ | T2a の alpha（`SetWindowAlphaAnimated` もある） |
| `workspaces`（slide / slidevert / slidefade / fade）、`specialWorkspace` | ○ / △ | transformによる見た目の移動は可能。ただし方式 Bの非表示維持が不合格のため、workspace機能としての本採用は§5の再検証待ち（[PoC 3](poc-results.md#poc3)）。`SetSpaceTransform`は別途未検証 |
| bezier / spring の曲線、`speed`、ワークスペースの wraparound | ◎ | ロジック |
| `border` / `borderangle`（グラデーションの回転） | ◎ | 自前のオーバーレイ |
| wobble | ○ | [PoC 1](poc-results.md): 他プロセスへの `SLSTransactionSetWindowWarp`（2×2 メッシュ）が描画された。物理演算・大メッシュ時の 144Hz 性能、入力領域のメッシュ追従は未計測 |
| `zoomFactor`（カーソル位置での拡大）、`layers*`、`monitorAdded`、`fadeDpms` | ✕ | 対象外 |

### 6.7 装飾

| 機能 | 判定 | 手段・備考 |
|---|---|---|
| ボーダー（グラデーションと角度、active / inactive / group / locked の色） | ◎ | 自前のオーバーレイ。Tahoe ではウィンドウの角丸が大きく、種類ごとに半径も違う。各ウィンドウの角丸半径は `SLSWindowIteratorGetCornerRadii` / `GetResolvedCornerRadii` で取得できる（[PoC 1b](poc-results.md) で記録、[ボーダーの実装](../development/border.md#見た目)で確認）ので、ボーダーの角半径をそれに合わせる |
| `active_opacity` / `inactive_opacity` / `fullscreen_opacity` | ○ | T2a |
| `dim_inactive` / `dim_special` / `dim_modal` / `dim_around` | ◎ / ○ | オーバーレイなら ◎。[PoC 1](poc-results.md) で `SetWindowBrightness` が他プロセスに効いたので brightness 経路も ○ |
| 影のオン・オフ | ○ | T2a のタグ bit 3（[PoC 1](poc-results.md) で確認） |
| 影の形や色 | △ | [PoC 1](poc-results.md): 他プロセスへの `SetWindowShadowProperties`（AppKit の実キー）では効果なし。単純な ON/OFF は上記 ○、任意 RGB 色は未確認 |
| rounding | △ | §4.3 / §6.4（[PoC 1](poc-results.md) で他プロセスには効かず） |
| glow | △ | 自前のオーバーレイで描く |
| 背景ブラー、motion_blur、`screen_shader`、blur の各バリエーション、vibrancy | ✕ | 他アプリのウィンドウの背後を合成し直すことはできない |

### 6.8 フォーカス・カーソル・その他の挙動

| 機能 | 判定 | 手段・備考 |
|---|---|---|
| `follow_mouse` 0 / 1 / 2 | ◎ | マウス移動の event tap と、`SLSFindWindowAndOwner` か `windowNumberAtPoint`、raise しないフォーカス（T1）。ポップアップ（レベル ≥ 101）や Spotlight は除外する（glide `mouse.rs:164`） |
| `follow_mouse` 3（キーボードとマウスのフォーカスを分ける） | △ | macOS のキーフォーカスは 1 つだけ。ただし、スクロールはもともとカーソル下のウィンドウに届く |
| `follow_mouse_threshold` / `mouse_refocus` / `focus_on_close`（next / cursor / mru） / `no_focus_fallback` | ◎ | — |
| カーソルのワープ（各種 `warp_on_*`）、`hide_on_key_press`、`inactive_timeout` | ◎ | `CGWarpMouseCursorPosition`、`CGDisplayHideCursor` と `SetsCursorInBackground`（glide） |
| `cursor:zoom_*` / `setcursor` | ✕ | 対象外 |
| swallow（`enable_swallow`, `swallow_regex`） | △ | ターミナルから直接 exec された GUI（mpv など）は親 pid で判定できる。`open` 経由だと親が launchd になるため、responsible pid（Private API）で補う必要がある |
| 浮動ウィンドウのスナップ、`float_force_onscreen`、`size_limits_tiled` | ◎ | ドラッグ中もリアルタイムにスナップするなら T2a |
| `resize_on_border`（タイル間の境界ドラッグ） | ◎ | 境界の領域をマウスの tap で処理する。アプリ自身のウィンドウ端のリサイズはアプリ側の機能 |
| `animate_manual_resizes` / `animate_mouse_windowdragging` | ○ | — |
| urgent / bell | ? | Dock のバウンス（`requestUserAttention`）を外から検知する手段は未調査 |
| `enable_anr_dialog`（応答しないアプリ） | ◎ | AX のタイムアウトで検知し、自前のダイアログを出す |
| `middle_click_paste`, `vrr`, `render_unfocused_fps`, セッションロック関連 | ✕ | 対象外 |

### 6.9 IPC・プラグイン・設定・モニター

| 機能 | 判定 | 手段・備考 |
|---|---|---|
| hyprctl 相当の CLI（Unix ソケット、`-j`、`--batch`） | ◎ | — |
| クエリ: workspaces / clients / activewindow / monitors / binds / animations / submap / version / cursorpos / configerrors / descriptions / rollinglog / getoption / getprop | ◎ | — |
| `dispatch` / `eval` / `repl` / `reload` / `kill`（クリックで選んで kill）/ `notify` / `switchxkblayout` | ◎ | 入力ソースの切替は `TISSelectInputSource` |
| socket2 相当のイベント（workspace / activewindow / openwindow / closewindow / movewindow / windowtitle / fullscreen / pin / minimized / monitor / group / submap / configreloaded / custom） | ◎ | 名前を合わせれば、既存の Hyprland 向けスクリプトを流用しやすい |
| socket2 の `urgent` / `bell` / `screencast` / `openlayer` | ? / ✕ | — |
| Lua イベント（`hl.on`）と Lua のクエリ API | ◎ | `mlua`。コールバックにはウォッチドッグを付ける（Hyprland はキーバインドに 100ms、イベントに 50ms の上限） |
| プラグイン（C++ の関数フック、`addTiledAlgo` など） | ✕ / 代替 | Rust には安定した ABI がない。Lua の API、IPC、Lua カスタムレイアウトで代替する。必要なら将来 WASM |
| 設定のホットリロード、`require` での分割 | ◎ | FSEvents（`notify` クレート） |
| 権限システム（`hl.permission`） | ✕ | macOS の TCC が担う |
| `hl.monitor`: 位置・モード・ミラー | △ | `CGConfigureDisplay*` は公開 API。ただし MeguriWM の責務外とし、初期版では扱わない |
| `hl.monitor`: scale / transform | △ | HiDPI モードの選択や回転は Private API が必要 |
| `hl.monitor`: bitdepth / cm / HDR / VRR | ✕ | — |
| 予約領域（`reserved_area`）、モニターのセレクタ（`desc:`、方向、±N） | ◎ | メニューバーと Dock の領域は自動で差し引く |
| 仮想出力（`hyprctl output`） | △ | `CGVirtualDisplay`（Private）。対象外を推奨 |

---

## 7. リスクと注意点

- **Dock 注入の運用**
  - 必要な手順: リカバリから `csrutil enable --without fs --without debug --without nvram`、`nvram boot-args=-arm64e_preview_abi`、root でのペイロード読み込み（yabai の手順に準拠）。
  - Dock がクラッシュすると Dock・Mission Control・Space がまとめて再起動する。ペイロードは最小限にし、例外を確実に処理する。
  - ペイロードは arm64e で動く必要がある。Rust の `arm64e-apple-darwin` は tier 3 なので、**ペイロードは小さな C / ObjC で書き、本体は Rust** にするのが現実的。
- **Private API のシグネチャ変更**: 例として、yabai は Tahoe で SubLevel 取得の MIG `msgh_id` を `0x73C3` から `0x76E3` に変えている（`yabai/src/window.c:947`）。起動時に自己診断し、T2a や T1 の機能を個別に無効化できるようにしておく。
- **macOS 27 (Golden Gate) の兆候**
  - Mission Control の通知が `com.apple.WindowManager` 側に移った（glide `c61fbff`）。
  - `_AXUIElementGetWindow` が 0 を返すことがある（glide `97c9993`）。
  - yabai もすでに Golden Gate を Tahoe と同じ経路で扱っている。
- **macOS 標準のタイル機能との競合**: この Mac では `EnableTilingByEdgeDrag` / `EnableTopTilingByEdgeDrag` が未設定（＝有効）。ドラッグ操作と衝突するので、オンボーディングで無効化を案内する。Stage Manager は OFF、`mru-spaces` は 0 で問題ない。
- **Sequoia 以降、AX のウィンドウ破棄通知が欠けることがある**。SLS の 804 番通知で補う（glide `9dcd2cf`、yabai も同様）。
- **ライセンス**: yabai は MIT、glide は MIT / Apache-2.0、Hyprland は BSD-3-Clause。コードを流用するときは著作権表示を引き継ぐ。

---

## 8. 推奨する次のステップ（PoC）

実施状況（詳細と数値は [poc-results.md](poc-results.md)）:

1. ~~**T2a ペイロードの最小 PoC**~~ — **完了（[PoC 1](poc-results.md)）。** transform / alpha / system alpha / 移動 / order / level / tags が他プロセスに効く。brightness ○・warp ○、corner △・shadow △。性能は p95 が予算内だが毎フレーム 144Hz 提示は未保証。sticky の複数 Space 横断は未確認。
2. ~~**AX 書き込みのレイテンシをアプリの種類別に計測**~~ — **完了（[PoC 2](poc-results.md)）。** サイズ反映は中央値 9〜51ms（EUI OFF 必須）。144Hz で追従できる種別はない。移動は WindowServer 側（0.6ms）で行う。
3. **方式 B の非表示処理の挙動確認** — **実施・不合格（[PoC 3](poc-results.md#poc3)）。** 上下左右の退避が引き戻され、order out + system alpha 0も自己再表示で解除された。MC / Exposéの見え方、クリック透過、NSWorkspace / Carbonの検知は確認。次は通知による再隠蔽と描画・入力漏れ、重ね順復元を検証する。
4. ~~**`CADisplayLink` で回すコアループのジッタ**~~ — **完了（[PoC 4](poc-results.md)）。** QoS default 以上で欠落 0・予算超過 0。utility は過負荷で破綻。まとめ読み + 1 Transaction の毎フレーム処理は p99 0.24ms。マルチモニターは 1 枚環境のため未実施。
5. ~~**キー入力の経路**~~ — **完了・合格（[PoC 5](poc-results.md#poc5)）。** 固定バインドの物理入力判定p95 1.416µs、実際のTimeout / ByUserInput通知から自動復帰、物理repeatを確認。Secure Input中は監視0件・解除後再開。Carbon fallbackは採用しない。

**確定状況**:

- **§4 ループ設計は確定**（PoC 1/1b/2/4）。まとめ読み（806/807 の窓だけ）+ 1 Transaction を QoS default 以上の専用スレッドで回し、位置は WindowServer 側、実サイズは AX 非同期（EUI OFF）。逐次 getter を毎フレーム回す初期案は撤回。
- **§5は「現行の静的隠蔽案は不採用」で確定**（[PoC 3](poc-results.md#poc3)）。方式 Bの再検討には非表示維持と復元の追加実証が必要。ネイティブSpace方式が合格したという判断ではない。
- **入力経路は確認済み**（[PoC 5](poc-results.md#poc5)）。Secure Input中は停止する。複雑なbind設定、Lua、実コマンド実行時間は今後の実装で扱う。
- **stickyの複数SpaceとPoC 6は未実施**（[残条件](poc-results.md#poc-remaining)）。既存Space構成を変える操作の明示許可がない。§2 T2a / PoC 1のsticky条件付き判定を維持し、今回のPoC 3/5と独立に扱う。
- Rustのクレート構成へ進む前に、workspace backendの未解決条件を解消する。マルチモニターと実アプリ種別の追加実証も残る（[PoC 3](poc-results.md#poc3)）。

---

## 付録: 参照箇所

- yabai
  - Private API の宣言: `src/misc/extern.h`
  - SA のオペコード: `src/osax/common.h`
  - SA の実装: `src/osax/payload.m`
  - Space 移動（SIP 有効）: `src/space_manager.c:665-705`
  - ジェスチャー合成による Space 切替: `src/space_manager.c:927-983`
  - raise しないフォーカス: `src/window_manager.c:1269-1335`
  - proxy アニメーション: `src/window_manager.c:463-600`
  - AX の EUI 回避: `src/misc/helpers.h:511-530`
  - 他 Space のウィンドウの AX 参照の総当たり: `src/window_manager.c:1655-1700`
  - SLS 通知の登録: `src/yabai.c:310-336`
- glide
  - Private シンボル: `src/sys/window_server.rs:255-376`、`src/sys/screen.rs:382-397`
  - アプリごとのスレッド: `src/actor/app.rs:142`
  - 要求の間引き（最新値だけ残す）: `src/actor/app.rs:236-333`
  - アニメーション: `src/actor/reactor/animation.rs`
  - event tap: `src/sys/event_tap.rs`
- Hyprland
  - レイアウト: `src/layout/algorithm/tiled/{dwindle,master,scrolling,monocle}/`
  - dispatcher: `src/config/lua/bindings/LuaBindingsDispatchers.cpp:1339-1411`
  - キーバインド: `src/keybinds/`
  - ルール: `src/desktop/rule/`
  - ワークスペースのセレクタ: `src/workspace/filter/WorkspaceFilter.cpp`
  - アニメーションツリー: `src/config/shared/animation/AnimationTree.cpp`
  - IPC: `src/ipc/s1/Commands.cpp`, `src/ipc/s2/S2.cpp`
  - プラグイン API: `src/plugins/PluginAPI.hpp`
  - 設定値: `src/config/values/ConfigValues.cpp`
