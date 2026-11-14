# MeguriWM PoC 検証要件書

- 作成日: 2026-11-14
- 対象: この文書だけを読んで PoC を実施する担当エージェント
- 背景: [hyprland-feasibility.md](hyprland-feasibility.md) の §8 で挙げた PoC を、実機で検証可能な形に落とし込んだもの。判定が「?（要 PoC）」の項目に根拠を与え、§4 のループ設計と §5 のワークスペース方式の採否を確定することが目的。

---

## 0. 前提と環境

検証開始前に、次がすべて満たされていることを確認する（確認コマンドは各項目に記載）。

| 前提 | 期待値 | 確認方法 |
|---|---|---|
| OS | macOS 26.2 (25C56), arm64, Apple M5 | `sw_vers; uname -m` |
| SIP | 完全に無効 | `csrutil status` → `disabled` |
| boot-args | `-arm64e_preview_abi` を含む | `nvram boot-args` |
| 最終再起動 | boot-args 設定後に再起動済み | `uptime`（SIP/boot-args 変更後に再起動していること） |
| アクセシビリティ権限 | 検証バイナリに付与 | `AXIsProcessTrusted()` → 1 |
| 入力監視権限 | PoC 5 で必要 | システム設定 |
| 画面収録権限 | 退場アニメの PoC（任意）で必要 | システム設定 |
| 競合 WM | yabai / skhd / AeroSpace などが**動いていない** | `pgrep -lf -i 'yabai\|skhd\|aerospace\|amethyst\|glide'` |

参照クローン（読む前に `git fetch` して HEAD を控える）:
- yabai: `~/ghq/github.com/asmvik/yabai`
- Hyprland: `~/ghq/github.com/hyprwm/Hyprland`
- glide: `~/ghq/github.com/glide-wm/glide`

読み取り専用の既存プローブ: [probes/README.md](probes/README.md)。再計測の基準値は [hyprland-feasibility.md](hyprland-feasibility.md) §3 にある。

---

## 1. 全体のルール（厳守）

1. **すべてのウィンドウを自由に検証対象にしてよい**（ユーザー承認済み, 2026-11-14）。実際に開いているどのアプリのウィンドウに対しても、移動・変形・不透明度変更などを試してよい。ただし次の配慮はする: (a) 検証前に対象ウィンドウの元の矩形・不透明度・重ね順を記録し、各項目の後に元へ戻す（戻せない操作は報告に明記）。(b) 未保存の作業を失う恐れのある操作（ウィンドウを閉じる・アプリを kill する等）は、PoC が自分で起動したテスト用ウィンドウに限定する。(c) 検証に使ったウィンドウ集合（PID / ウィンドウ ID）を記録し、報告に残す。
2. **yabai の scripting addition を Dock に読み込ませない。** `/Library/ScriptingAdditions/yabai.osax` が残っているが、PoC 独自の注入と衝突する。PoC 中は yabai・skhd を起動しない。
3. **Dock がクラッシュしても復旧可能な形にする。** 注入するコードは最小限にし、全エントリポイントを `@try`/例外安全で囲む。各 PoC の後に Dock が生きていることを確認する（`pgrep -x Dock`）。異常時は Dock を再起動して復帰する手順を用意する。
4. **システム設定を書き換えない。** `defaults write` でのタイル機能無効化などは行わず、必要なら「推奨設定」として報告に書くだけにする。
5. **測定は再現可能にする。** 使ったソースと計測スクリプトは `docs/research/probes/` に残し、[probes/README.md](probes/README.md) にビルド・実行手順を追記する。生の数値（中央値・p95・最大・サンプル数）を報告する。平均だけにしない。
6. **各 PoC は独立に合否を出す。** 1 つが失敗しても他を続行する。失敗時は「何がどう失敗したか（エラーコード、OS のログ、再現条件）」を残す。
7. **破壊的・不可逆な操作の前に対象を確認する。** 特に Space の作成・削除・並べ替え（PoC 6）は既存の Space 構成を変える。実施前に現状を記録し、検証後に元へ戻すか、戻せない旨を明記する。

成果物は最終的に [hyprland-feasibility.md](hyprland-feasibility.md) の各判定（特に `?` 項目）を確定させる。判定を更新する差分も提案すること。

---

## 2. PoC 1 — Dock 注入と「他アプリのウィンドウ」への SLS 操作（最優先）

**目的**: SIP 無効 + Dock 注入で、他プロセスのウィンドウに対して WindowServer 側の操作が効くことを確認する。これが通れば [hyprland-feasibility.md](hyprland-feasibility.md) の §6 にある「○（SIP 無効で可）」と「?」の大半が確定する。

**方式**: MeguriWM 本体から Dock.app にペイロードを注入し、Dock が持つ universal owner の SLS 接続を使って対象ウィンドウを操作する。注入経路・ペイロード常駐・本体との IPC の実装方式は担当エージェントの裁量でよいが、§1 のルールを満たすこと。

> 参考（MIT ライセンス、著作権表示を引き継ぐこと）: yabai の `src/osax/loader.m`（注入）、`src/osax/payload.m:595-930`（各 SLS 操作）、`src/sa.m`（インストールと Dock 再起動）。これらは arm64e ペイロード、Mach スレッド生成、ソケット経由のメッセージングの実装例。ビルドは arm64e（`-arch arm64e`）が必須。

**検証対象の操作**（対象 = 任意のウィンドウ。§1-1 の配慮に従い、検証後に元の状態へ戻す）:

| # | 操作 | 使う API（候補） | 合否基準 |
|---|---|---|---|
| 1-1 | 変形（移動・拡縮） | `SLSTransactionSetWindowTransform` | 対象が指定どおり変形して見える |
| 1-2 | 不透明度 | `SLSTransactionSetWindowAlpha` / `SetWindowSystemAlpha` | 半透明になる。system alpha 0 でクリックが透過するかも確認 |
| 1-3 | WindowServer 側の移動 | `SLSMoveWindowWithGroup` | アプリの協力なしに移動できる。移動後にクリック領域がずれないか（`SLSReassociateWindowsSpacesByGeometry` 要否） |
| 1-4 | 重ね順 | `SLSTransactionOrderWindow` / `OrderWindowGroup` | 任意のウィンドウの上下に差し込める |
| 1-5 | レベル / サブレベル | `SLSSetWindowLevel` / `SetWindowSubLevel` | 変更が反映される |
| 1-6 | タグ（sticky / 影なし） | `SLSSetWindowTags`（bit 11 / bit 3） | sticky・影の有無が変わる |
| 1-7 | **角丸** | `SLSTransactionSetWindowCornerRadius` | 他アプリのウィンドウに効くか（効けば `rounding` が ○ に） |
| 1-8 | **明度** | `SLSTransactionSetWindowBrightness` | 効くか（効けば dim が軽量化できる） |
| 1-9 | **ワープ** | `SLSTransactionSetWindowWarp` | 効くか（効けば wobble が可能に） |
| 1-10 | 影のプロパティ | `SLSTransactionSetWindowShadowProperties` | 影の形・色を変えられるか |

**性能測定（1 フレーム = 6.94ms の予算に対して）**:
- テストウィンドウを **20 枚**開き、毎フレーム全ウィンドウの実 bounds を SkyLight で読み（基準値 5.6µs/枚）、transform を計算して **1 回の `SLSTransaction` でまとめてコミット**する処理を 10 秒間回す。
- 記録: 本体→Dock の IPC 往復、Transaction 構築、`SLSTransactionCommit` の各所要時間（中央値 / p95 / 最大）。`CADisplayLink` 基準でのフレーム落ち回数。CPU 使用率。
- コミット方式は同期・非同期（`SLSTransactionCommit` の第 2 引数、`CommitUsingMethod`）の両方を比較する。

**合否基準**: 1-1〜1-6 がすべて効く。かつ 20 枚・144Hz で p95 がフレーム予算内に収まる経路（同期/非同期のいずれか）が存在する。1-7〜1-10 は効く/効かないを明記（効かなくても PoC 1 自体は合格）。

**成果物**: 各操作の可否表、性能数値、推奨コミット方式、Dock 再起動からの復帰手順。

---

## 3. PoC 2 — AX 書き込みのアプリ種別レイテンシ

**目的**: フレームループから AX を外す設計（§4.2）の裏付け。AX 書き込みがアプリ依存でどれだけ遅いか、種別ごとに把握する。

**手順**:
1. 対象アプリを種別ごとに 1 つずつ開く: ネイティブ Cocoa（TextEdit など）、Electron（VS Code / Discord など）、Chromium 系ブラウザ、Firefox、Java（あれば）、GPU ターミナル（kitty / Alacritty）。
2. 各ウィンドウに対し、`AXUIElementSetAttributeValue` で kAXSize → kAXPosition の順に新しい矩形を設定し、**SkyLight の bounds 変化通知**（`SLSRequestNotificationsForWindows` + 接続通知）が届くまでの時間を測る。
3. `AXEnhancedUserInterface` を OFF にした場合としない場合を比較する（yabai `src/misc/helpers.h:511-530`、glide `app.rs:505-521`）。
4. サイズ変更を伴う連続移動（アニメーション相当、30 フレーム分）を流し、アプリが追従しきれずに取りこぼす・引き戻す挙動（glide の `MAX_FRAME_ATTEMPTS` 問題）を観察する。

**記録**: アプリ種別 × {初回接触, 2 回目以降の書き込み→反映, EUI 有無} の中央値 / p95 / 最大。引き戻しが起きたアプリ。

**合否基準**: 合否ではなく計測。「どのアプリ種別なら実サイズ変更が何 ms で追いつくか」を表にまとめ、§4.2 の「見た目は transform、実サイズは AX 非同期」という分離が妥当かを結論づける。

---

## 4. PoC 3 — 仮想ワークスペース方式（方式 B）のウィンドウ隠蔽

**目的**: [hyprland-feasibility.md](hyprland-feasibility.md) §5 の方式 B の未確認点を潰す。

**検証項目**:
| # | 確認内容 | 合否基準 |
|---|---|---|
| 3-1 | WindowServer 側の移動（`SLSMoveWindowWithGroup`）でウィンドウを完全に画面外へ出せるか（AX 移動はアプリの `constrainFrameRect` で引き戻される） | 画面外に出し、戻せる |
| 3-2 | `SetWindowSystemAlpha` = 0 のウィンドウのクリックが背後に透過するか | 透過する／しない を明記 |
| 3-3 | 隠したウィンドウが cmd+tab・Exposé・Mission Control にどう出るか | 挙動を記録 |
| 3-4 | 他アプリがアクティブ化（Dock クリック等）したとき、所属ワークスペースへ自動で切り替える検知ができるか（`NSWorkspace` / SLS 通知） | 検知できる |
| 3-5 | マルチモニター時の退避先が、他ディスプレイの可視領域に重ならないか | 重ならない退避戦略を示す（モニター 1 枚環境なら設計案のみ） |

**成果物**: 方式 B を採用してよいかの結論。採用する場合の隠蔽・退避の具体手段。

---

## 5. PoC 4 — 144Hz コアループのジッタ

**目的**: §4.4 のコアループが実際に 6.94ms 予算を安定して守れるか。

**手順**:
1. `NSScreen.displayLink`（macOS 14+）でコアループを駆動する。`CVDisplayLink` は macOS 15 で非推奨のため使わない。
2. 10 秒間、各フレームの「前フレームからの間隔」と「コールバック内処理時間」を記録。空ループ、20 ウィンドウの SkyLight 読み取りあり、PoC 1 の Transaction コミットありの 3 条件で比較。
3. 可能なら、リフレッシュレートの異なる外部ディスプレイを足してマルチ `displayLink` のジッタも測る（1 枚環境なら単一で可）。

**記録**: フレーム間隔の中央値 / p95 / 最大、6.94ms 超過フレームの割合、QoS クラスごとの差。

**合否基準**: 20 ウィンドウ読み取り + コミットありで、6.94ms 超過が実用上許容できる割合（目標: p99 で予算内）に収まる構成を 1 つ以上示す。

---

## 6. PoC 5 — キー入力経路のレイテンシ

**目的**: キーバインドを MeguriWM 単体で持つ（§6.3）前提の裏付け。

**手順**:
1. `CGEventTap`（能動・`kCGHeadInsertEventTap`、アクセシビリティ or 入力監視権限）でキーダウンを捕捉し、バインド判定 → 消費 or 透過 までの処理時間を測る。
2. タイムアウトによる tap 無効化（`kCGEventTapDisabledByTimeout` / `ByUserInput`）後に自動再有効化できることを確認する（glide `0236981`）。
3. Secure Event Input が有効な状態（パスワード入力欄にフォーカス）では tap にキーが届かないことを確認し、`RegisterEventHotKey`（Carbon）フォールバックが機能するか試す。
4. オートリピート（`kCGKeyboardEventAutorepeat`）を判別できることを確認する。

**記録**: tap コールバック内の判定時間（中央値 / p95 / 最大）、再有効化の成否、Secure Input 時の挙動とフォールバック可否。

**合否基準**: 判定が十分低遅延（目標: p95 で 1ms 未満、かつ体感で入力遅延を感じない）で、tap 無効化から自動復帰できる。Secure Input 時の挙動を明記。

---

## 7. PoC 6 — Space の作成・削除・切替（Dock 内部関数パッチ, T2b, 任意・低優先）

**目的**: 方式 B を採る限り Space の作成・削除は不要（ロジックで済む）。この PoC は、将来ネイティブ Space 方式も併用する可能性に備えた**情報収集**であり、優先度は低い。**既存の Space 構成を変える破壊的操作**なので §1-7 に従う。

**手順**:
1. 実施前に現在の Space 構成を記録する（`SLSCopyManagedDisplaySpaces`）。
2. yabai の `src/osax/arm64_payload.m` が macOS 26.2 向けに持つバイトパターン（`get_*_pattern` / `get_*_offset`）で、Dock 内の add_space / remove_space / move_space / set_front_window / animation_time のアドレスが**解決できるか**だけを確認する（実行はテスト用の 1 操作に留める）。
3. T1+ の代替（SIP 有効でも動く `SLSPerformAsynchronousBridgedWindowManagementOperation` と高速ジェスチャー合成）との比較を記録する。

**記録**: 26.2 でパターンが解決できたか、解決できたアドレスの数、OS 更新耐性の所見。

**合否基準**: 合否ではなく情報収集。「T2b は 26.2 で動くが OS 更新で壊れる」という前提を再確認できれば十分。

---

## 8. 報告フォーマット

各 PoC について次を埋めて、`docs/research/poc-results.md` に新規作成する:

- PoC 番号と名前
- 実施日時、OS ビルド、HEAD（参照クローンを読んだ場合）
- 合否（または「計測のみ」）
- 測定値の表（中央値 / p95 / 最大 / サンプル数）
- 判明したこと、想定と違った点
- [hyprland-feasibility.md](hyprland-feasibility.md) の判定を更新すべき箇所（`?` → ◎/○/△/✕ の差分提案）
- 使用したソース・スクリプトのパス（`docs/research/probes/` 配下）

全 PoC 終了後、[hyprland-feasibility.md](hyprland-feasibility.md) §4（ループ設計）と §5（ワークスペース方式）の確定版を提案する。

---

## 9. 優先順位

1. **PoC 1**（他アプリへの SLS 操作 + 性能）— 設計全体の前提。最優先。
2. **PoC 2**（AX 書き込みレイテンシ）— §4.2 の分離設計の裏付け。
3. **PoC 3**（方式 B の隠蔽）— ワークスペース方式の採否。
4. **PoC 4**（144Hz ジッタ）— ループ構成の確定。
5. **PoC 5**（キー入力）— キーバインド内蔵の裏付け。
6. **PoC 6**（Space パッチ, 任意）— 低優先・破壊的。時間が余れば。
