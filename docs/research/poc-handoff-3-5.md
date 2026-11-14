# 引き継ぎプロンプト — PoC 3 / PoC 5 の実施

> 2026-11-14 実施済み。[PoC 3](poc-results.md#poc3) は静的隠蔽の維持に失敗し不合格、[PoC 5](poc-results.md#poc5) は合格。
> [方式 Bの確定判断](hyprland-feasibility.md) と各READMEを更新済み。以下は実施前の依頼文を保存したもの。

次セッションの冒頭にそのまま貼れる依頼文。MeguriWM（macOS 26 向け・性能最優先の Rust 製タイル型 WM）の
残りの PoC（3・5）を実施し、調査文書の判定を仕上げる。

---

MeguriWM の残りの PoC（3・5）を実施してほしい。リポジトリは `/Users/heisannn/ghq/github.com/heisannn/MeguriWM`（未コミット。コミットは指示があるまでしない）。

## 最初に読むもの（この順で）

1. `docs/research/poc-requirements.md` — 各 PoC の要件と全体ルール（§1 は厳守）
2. `docs/research/poc-results.md` — PoC 1 / 1b / 2 / 4 の結果。末尾に PoC 3/5 の扱いと調査文書への反映状況
3. `docs/research/probes/poc3/README.md` — **PoC 3 の要件と、前セッションで確認済みの技術的事実**
4. `docs/research/probes/poc5/README.md` — **PoC 5 の要件と参照実装**
5. `docs/research/probes/poc1/README.md` — 流用元の基盤（loader / payload / fixture の落とし穴と復旧手順）
6. `docs/research/hyprland-feasibility.md` — §4 ループ設計（確定済み）、§5 方式 B（PoC 3 待ち）、§6 判定表

## 現状（2026-11-14 時点）

- 完了: PoC 1（Dock 注入と他プロセスへの SLS 操作）、PoC 1b（まとめ読み）、PoC 2（AX 遅延）、PoC 4（144Hz ループ）。
- 未実施: **PoC 3（方式 B の非表示）**、**PoC 5（キー入力経路）**、PoC 6（Space パッチ・任意・破壊的）、PoC 1 の sticky（bit 11）複数 Space 横断表示。
- PoC 3/5 は要件だけ残してある（上記 README）。前セッションで PoC 3 の payload/fixture の下書きを作ったが、要件のみ残す方針で削除済み。README の技術的事実をもとにコードを作り直す。
- `hyprland-feasibility.md` は PoC 1/1b/2/4 の結果を反映済み。残りは PoC 3/5 の結果と sticky の確認。

## 環境

- macOS 26.2 (25C56)、Apple M5、ディスプレイ 1 枚（3440×1440 @144Hz）、ネイティブ Space 1 つ。
- SIP は完全に無効、boot-args は `-arm64e_preview_abi`。`cargo run -- doctor` で前提確認。
- 注入には sudo が必要。パスワードはユーザーに入力してもらう（`sudo -S` で使い、保存しない）。
- yabai / skhd はインストール済みだが停止中。起動しないこと。`/Library/ScriptingAdditions/yabai.osax` も読み込まない。
- 参照クローン（読む前に `git fetch` して HEAD を控える）: yabai `~/ghq/github.com/asmvik/yabai`、glide `~/ghq/github.com/glide-wm/glide`、Hyprland `~/ghq/github.com/hyprwm/Hyprland`。

## タスク（優先順。各 PoC は独立に合否を出す）

### 1. PoC 3 — 方式 B（仮想ワークスペース）のウィンドウ非表示

`docs/research/probes/poc3/README.md` の検証項目 3-1〜3-5 を実施する。PoC 1 の fixture（自前テストウィンドウ 20 枚）を基本に使い、実アプリが必要な項目は PoC 2 の `launch.sh` 方式（一時プロファイルで新規起動）を使う。

- 3-1: `SLSMoveWindowWithGroup`（Dock 経由）で画面外へ完全退避できるか、戻せるか、アプリに引き戻されないか（806 通知と bounds で確認）。
- 3-2: system alpha 0 のクリック透過（PoC 1 で単体確認済み）と画面外退避の組み合わせ。
- 3-3: 隠したウィンドウの cmd+tab・Exposé・Mission Control での見え方（スクリーンショットを残す）。
- 3-4: Dock クリック・cmd+tab での他アプリのアクティブ化を検知できるか、検知までの遅延。
- 3-5: マルチモニターの退避先戦略（1 枚環境なので設計案のみ）。
- 結論: 方式 B を採用してよいか。採用するなら隠す手段と退避の具体手段。
- **非表示の候補手段は README に 3 つ（画面外移動 / order out / system alpha 0）と根拠がある。** `SLSTransactionMoveWindowWithGroup(tx, wid, CGPoint)` の引数も確認済み。
- 3-3 / 3-4 はキー・クリックの合成か手動操作を伴う。合成する場合は対象を fixture と PoC 起動アプリに限定し、固定ショートカット（cmd+tab / Mission Control / Dock クリック）だけにする。手動操作で済ませてもよい（その場合はこちらは通知の記録とスクリーンショットを担当）。

### 2. PoC 5 — キーバインドの入力経路

`docs/research/probes/poc5/README.md` の 5-1〜5-4 を実施する。

- 能動 `CGEventTap` でのバインド判定→消費／透過の処理時間（中央値 / p95 / 最大）。
- `kCGEventTapDisabledByTimeout` / `ByUserInput` からの自動再有効化（glide `event_tap.rs` 参照）。
- オートリピート（`kCGKeyboardEventAutorepeat`）の判別。
- Secure Event Input が有効な間の挙動は**観察して記録するだけ**。迂回は試みない。
- **入力したキーの内容はログに残さない（厳守）。** 記録するのは時刻と判定結果（一致したバインド ID / 透過したか）だけ。
- 固定の少数バインドだけを登録し、一般のキーロガーにならない設計にする。テストは自前ウィンドウか PoC 起動アプリ。

### 3. 調査文書の判定を仕上げる

PoC 3/5 の結果と sticky の残条件を `hyprland-feasibility.md` の §5・§6・§8 に反映する。各変更に根拠（`poc-results.md` の該当節）へのリンクを付ける。**§5（方式 B）の確定版**を提示する（§4 は反映済み）。結果は中央値 / p95 / 最大 / N で `poc-results.md` に追記（平均だけにしない）。

### 任意: PoC 6 / sticky の複数 Space 確認

どちらも既存の Space 構成を変える破壊的操作。**実施前にユーザーの明示的な許可を取る。** 許可がなければ未実施と報告。

## ルール（要件書 §1 の要約。詳細は原文に従う）

- 操作前に対象ウィンドウの元の矩形・alpha・重ね順を記録し、各項目の後に元へ戻す。戻せなかったものは報告に書く。
- 閉じる・kill するのは PoC が自分で起動したものだけ。システム設定（`defaults write` 等）は変更しない。推奨設定は報告に書くだけ。
- 各 PoC の後に Dock の生存を確認（`pgrep -x Dock`）。最後は fixture・テストアプリを終了し、Dock を再起動してペイロードを除去する。
- ソースと計測スクリプトは `docs/research/probes/poc3/`・`poc5/` に置き、手順を `probes/README.md` に追記する。

## 既知の落とし穴（前セッションで実際に踏んだもの）

- PoC 1 の loader は dylib パスが **104 バイト未満**でないと拒否する。実行ファイル類は `/tmp/mg-p3` のような短いパスに置く（`build.sh <dir>` 方式）。
- ペイロードは **3 秒間要求がないとセッションを閉じて状態を復元する**。長い待ちの間は PING を送る。クライアント側で `signal(SIGPIPE, SIG_IGN)`。
- `SLSMoveWindowWithGroup` 等の戻り値は信頼できない。成否は読み戻しと通知で判断する。
- シェルは zsh。`kill $PIDS` の単語分割は効かない。PID は配列か 1 行ずつ処理する。
- `sed` は GNU 版が PATH にあり `sed -i ''` が壊れる。編集は Edit ツールか python。`ls` は eza エイリアスなので機械処理は `/bin/ls -1`。
- Firefox は起動直後に自分を起動し直す。プロファイルのパスで本体プロセスを探し直す。
- AX でフレームを復元するときは、フレームを戻してから EUI を元に戻す。サイズ→位置の順だと画面端でサイズが切り詰められることがある（PoC 2 で確認）。
- 検知経路（3-4）は 26.2 では NSWorkspace / Carbon `kEventAppFrontSwitched` / SLS 1202・1204 が候補。macOS 27 では MC 通知が `com.apple.WindowManager` 側へ移る兆候（glide `c61fbff`）。

## 完了時の報告

PoC ごとに合否と主要な数値（中央値 / p95 / 最大 / N）。`hyprland-feasibility.md` で更新した判定の一覧と、残った未確認事項。
