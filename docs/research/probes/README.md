# probes

macOS の Private API が使えるかを確かめる小さなプログラム群。

> **スクリーンショットの扱い**: 能動プローブ（PoC 1・3）は実機の画面を撮るため、検証者自身の窓・メニューバー・デスクトップが写る。リポジトリには、PoC の窓などの根拠部分以外をモザイク化した画像だけを置く（[poc1/redact-screenshots.py](poc1/redact-screenshots.py)、[poc3/redact-screenshots.sh](poc3/redact-screenshots.sh)）。元画像はリポジトリの外に保管する。再実行したら、コミット前に同じ処理と目視確認を行う。
この節の `probe.m` / `axwarm.m` / `symdump.c` は**読み取り専用**で、ウィンドウを動かしたりシステム設定を変えたりはしない。
macOS を更新するたびに再実行し、[../hyprland-feasibility.md](../hyprland-feasibility.md) の前提がまだ成り立つかを確かめる。

```sh
cd docs/research/probes
OUT=$(mktemp -d)

# yabai が使っている SkyLight / AX の Private シンボルが存在するか + 読み取りクエリのコスト
clang -fobjc-arc -O2 -o "$OUT/probe" probe.m \
  -framework Cocoa -framework ApplicationServices \
  -F/System/Library/PrivateFrameworks -framework SkyLight
"$OUT/probe" $(grep -vE '^(CGSizeMake|CGSetLocalEventsSuppressionInterval|CGSGetConnectionPortById|SLSPerformAsynchronousBridgedWindowManagementOperation)$' syms.txt)

# AX 読み取りのレイテンシ（初回接触 / 2 回目以降）。アクセシビリティ権限が必要
clang -fobjc-arc -O2 -o "$OUT/axwarm" axwarm.m -framework Cocoa -framework ApplicationServices
"$OUT/axwarm"

# SkyLight のシンボル表から部分一致で列挙する（例: Transaction 系 API）
clang -O2 -o "$OUT/symdump" symdump.c
"$OUT/symdump" _SLSTransaction | sort -u
```

- `syms.txt` は yabai (asmvik/yabai b2dc8b4) のソースから抜き出したシンボル名の一覧。

## M1.5 — SkyLight の通知と tags（fixture）

[m15/](m15/) の `observe.m`・`survey.m`・`titles.m`。結果は [../skylight-observation.md](../skylight-observation.md)。

- `observe.m` は fixture（`tools/fixture`）を起動し、fixture のウィンドウに関する通知と状態だけを記録する。他のウィンドウは所有者の pid を調べるだけで、出力しない。タイトルは長さだけを出力する。
- `survey.m` は、現在の Space にある実アプリのウィンドウについて、tags と AX の subrole を突き合わせる。読み取り専用。出力にはアプリの bundle ID が含まれるので、リポジトリには置かない。
- `titles.m` は、指定した pid のウィンドウのタイトルが SkyLight と CGWindowList から取れるかを、長さだけで出力する。
  - 画面収録の許可を持つターミナルから実行した場合と、許可を持たない独立した .app として `open` で起動した場合を比べる。
  - 対象は `--hold` で残した fixture にする。

```sh
OUT=$(mktemp -d)
tools/fixture/build.sh
clang -fobjc-arc -O2 -o "$OUT/observe" docs/research/probes/m15/observe.m \
  -framework Cocoa -framework ApplicationServices \
  -F/System/Library/PrivateFrameworks -framework SkyLight
"$OUT/observe" target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture
"$OUT/observe" --no-subscribe target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture
clang -fobjc-arc -O2 -o "$OUT/survey" docs/research/probes/m15/survey.m \
  -framework Cocoa -framework ApplicationServices \
  -F/System/Library/PrivateFrameworks -framework SkyLight
"$OUT/survey" --all

# titles.m: the same binary from the terminal and as an app without screen recording
mkdir -p "$OUT/Titles.app/Contents/MacOS"
clang -fobjc-arc -O2 -o "$OUT/Titles.app/Contents/MacOS/titles" docs/research/probes/m15/titles.m \
  -framework Cocoa -F/System/Library/PrivateFrameworks -framework SkyLight
cat > "$OUT/Titles.app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.meguri.probe.titles</string>
<key>CFBundleExecutable</key><string>titles</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
</dict></plist>
PLIST
codesign --force --sign - "$OUT/Titles.app"
target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture --hold > "$OUT/fixture.log" &
sleep 5; PID=$(grep -o 'pid=[0-9]*' "$OUT/fixture.log" | cut -d= -f2)
"$OUT/Titles.app/Contents/MacOS/titles" "$PID"
open -n -W --stdout "$OUT/own.log" "$OUT/Titles.app" --args "$PID"; cat "$OUT/own.log"
kill "$PID"
```

## M2 — 移動とサイズ変更の順序（fixture）

`crates/meguriwm/examples/move_resize.rs`。fixture のウィンドウ 1 枚だけを、Dock ブリッジの `MOVE` と AX で動かす。移動とサイズ変更をいくつかの順序で適用し、WindowServer と AppKit の最終的な frame を目標と比べる。fixture のメインスレッドを 200ms 止めた場合（SIGUSR2）も試す。

移動はすべて VERIFY 付きで送る。Dock 側の読み戻しの判定（`verified`）と、プローブ自身が応答の直後に読んだ位置（`at once`）が一致するかも数える。

このビルドの Dock ブリッジ（`meguriwm dock inject`）と、ターミナルのアクセシビリティの許可が必要。結果と、そこから決めた順序（移動 → AX で同じ位置 → サイズ）は [tiling.md](../../development/tiling.md#プローブ-移動とサイズ変更の順序) にある。

```sh
tools/fixture/build.sh
cargo run --example move_resize -- target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture 20
```

[m2/readback.m](m2/readback.m) は、移動が効いたかをどの読み取りで確かめられるかを調べる。自分で作った 1×1 のウィンドウ（画面には出さない）を、別のプロセス（Dock ではないので、WindowServer はその移動を適用しない）と、所有者自身が動かす。そして、どちらの接続からも、`SLSGetWindowBounds`、`SLSWindowQueryWindows`、`CGWindowListCreateDescriptionFromArray` で読む。`SLSTransactionCommit` の戻り値も表示する。Dock ブリッジも権限も要らない。結果は [dock-injection.md](../../development/dock-injection.md#ipc) にある。

```sh
OUT=$(mktemp -d)
clang -fobjc-arc -O2 -o "$OUT/readback" docs/research/probes/m2/readback.m \
  -framework Foundation -framework CoreGraphics \
  -F/System/Library/PrivateFrameworks -framework SkyLight
"$OUT/readback"
```

## M3 — transform で見た目だけを動かす（fixture）

`crates/meguriwm/examples/transform.rs`。fixture のウィンドウ 1 枚だけに、Dock ブリッジの `UPDATE` を送る。別の場所に見せる、移動と元の位置に見せることを 1 回で行う、RESET、`run` と同じ手順の 144Hz の動き、接続を閉じたときの復元を確かめ、1 フレームの往復を測る。transform は `SLSGetWindowTransform` で読む。ウィンドウは、最後に開始時の位置と transform に戻る。

このビルドの Dock ブリッジ（`meguriwm dock inject`）が必要。結果は [animation.md](../../development/animation.md#実機検証) にある。

```sh
tools/fixture/build.sh
cargo run --example transform -- target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture [frames]
```

## ボーダー — 自前のウィンドウをウィンドウの直上に重ねる（fixture）

`crates/meguriwm/examples/border.rs`。fixture のウィンドウ 1 枚と、このプロセスが作るオーバーレイだけを使う。ウィンドウの角丸の半径を読み、オーバーレイに輪を描いてウィンドウの直上に重ね、Dock ブリッジの `UPDATE` 1 回で両方を動かし、別の矩形に見せ、RESET する。オーバーレイの作成・描画・変形のコストを、画面外と画面上で測る。hit test と ordering group は参考として出力する。fixture のウィンドウは、最後に開始時の位置に戻る。

このビルドの Dock ブリッジ（`meguriwm dock inject`）が必要。結果は [border.md](../../development/border.md#実機検証) にある。

```sh
tools/fixture/build.sh
cargo run --example border -- target/fixture/MeguriFixture.app/Contents/MacOS/MeguriFixture
```

## PoC 1 — Dock 注入・操作・20枚144Hz測定

[poc1/README.md](poc1/README.md) にビルド・実行・測定定義・復旧手順がある。こちらは **能動的な検証**で、SIP 無効と root の loader 実行を前提とし、専用のテストウィンドウを変更する。yabai / skhd は起動せず、システム設定も変更しない。

```sh
sh docs/research/probes/poc1/run.sh /tmp/mg-p1
```

- [実機結果](../poc-results.md)
- [2026-11-14 の生データ](poc1/results-20261114/)
- Rust の本体側クライアント: [poc1/client.rs](poc1/client.rs)
- arm64e の独自ペイロード: [poc1/payload.m](poc1/payload.m)
- 同期・非同期だけでなく `CommitUsingMethod` も測定。**method 3/4 は同スレッドの明示 flush がないと今回のワーカーでは描画されない**ため、戻り時間だけで成功判定しない。

## PoC 1b — 描画負荷下での bounds 読み取り方式（PoC 1 の追試）

[poc1b/](poc1b/) に client / bench / notify / reads がある。まとめ読み（`SLSWindowQueryWindows` + `SLSWindowIteratorGetBounds`）と逐次 getter を描画負荷下で比較し、806/807 通知の計測も行った。結果は [../poc-results.md](../poc-results.md)。

## PoC 2 — AX 書き込みのアプリ種別レイテンシ

[poc2/](poc2/) の `axlat.m`（計測）と `launch.sh`（種別ごとに一時プロファイルで新規インスタンスを起動）。ユーザーのウィンドウには触れない。結果は [../poc-results.md](../poc-results.md)。

## PoC 3 — 方式 Bの非表示（実施・静的隠蔽は不合格）

[poc3/README.md](poc3/README.md) にソース、測定定義、復元と後片付けの手順がある。
PoC専用アプリ2つを使い、移動・クリック・cmd+tab・MC / Exposé・Dockクリックを自動試験する。
上下左右の画面外退避は引き戻された。order outはMCから消せるが、アプリ自身の再表示に対して維持できない。
重ね順の完全復元も未解決。結果は [PoC 3](../poc-results.md#poc3)。

```sh
sh docs/research/probes/poc3/run.sh /tmp/mg-p3
# 生データを再集計（GUI操作・sudo不要）
python3 docs/research/probes/poc3/summarize.py docs/research/probes/poc3/results-20261114-ui-final
```

## PoC 5 — キーバインドの入力経路（実施・合格）

[poc5/README.md](poc5/README.md) にソースと手順。能動tapの固定バインド判定、実際の無効化通知からの復帰、repeatを計測する。
物理キーとSecure Inputの観察は `--physical` を付け、専用ウィンドウの案内に沿って入力する。
**入力内容をログに残さず、Secure Input中は合成も迂回もしない。** 結果は [PoC 5](../poc-results.md#poc5)。

```sh
sh docs/research/probes/poc5/run.sh /tmp/mg-p5
sh docs/research/probes/poc5/run.sh /tmp/mg-p5 /tmp/poc5-results --physical
python3 docs/research/probes/poc5/summarize.py docs/research/probes/poc5/results-20261114-repeat
```
