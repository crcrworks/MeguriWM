# PoC 3 — 仮想ワークスペース方式 B の非表示

macOS 26.2 (25C56) / Apple M5 で実施済み。**画面外退避を維持する案は不合格**。
上下左右と遠方への移動を比較したが、画面に一部が重なる位置へ引き戻された。
order out で Mission Control / App Exposé から消せる一方、アプリ自身の再表示で復活した。
方式 B の採用は、通知に応じて非表示を維持する処理を追加検証するまで見送る。
詳細・数値・画像は [結果](../../poc-results.md#poc3)。

要件は [要件書 §4](../../poc-requirements.md)、全体ルールは同 §1。

## 実行

```sh
sh docs/research/probes/poc3/run.sh /tmp/mg-p3
```

Xcode clang、Python 3、SIP 無効、`-arm64e_preview_abi`、アクセシビリティ・画面収録権限が必要。
独自の小さな arm64e dylib を sudo で Dock に読み込む。yabai / skhd / yabai.osax は使わない。
実行ファイルと dylib は loader の制限で104バイト未満の短いパスに置く。

個別の試行（それぞれ終了時に Dock を再起動するため、毎回再注入が必要）:

```sh
sh docs/research/probes/poc3/build.sh /tmp/mg-p3
sudo /tmp/mg-p3/loader /tmp/mg-p3/payload.dylib
python3 docs/research/probes/poc3/run.py /tmp/mg-p3 /tmp/poc3-parking --parking-only

sudo /tmp/mg-p3/loader /tmp/mg-p3/payload.dylib
python3 docs/research/probes/poc3/run.py /tmp/mg-p3 /tmp/poc3-ui --ui-only

sudo /tmp/mg-p3/loader /tmp/mg-p3/payload.dylib
python3 docs/research/probes/poc3/run.py /tmp/mg-p3 /tmp/poc3-policy --policy-only

python3 docs/research/probes/poc3/summarize.py /tmp/poc3-ui
# 集計値から比較図を再生成（matplotlibはuvの一時環境で使用）
uv run --with matplotlib python docs/research/probes/poc3/plot.py
```

`--skip-ui` は MC / Exposé / cmd+tab / Dock の操作を省略する。
`--parking-only` は今回の3440×1440・単一ディスプレイ向けの上下左右と遠方の座標を比較する。
**別のディスプレイ構成では座標を修正してから実行する。**
通常実行は移動比較・20枚一括・アプリからの再表示・クリック透過・4候補のUI表示・アクティブ化検知を測る。
`--policy-only` は画面外移動を使わない system alpha 0 + order out の20回試行と再表示耐性を確認する。
結果ディレクトリは既存のものを上書きしない。

## 構成

| ソース | 役割 |
|---|---|
| `protocol.h` / `payload.m` | 固定長IPC（最大32枚、複数owner PID）、移動 / system alpha / alpha / order を1 Transactionに束ねる |
| `fixture.m` | regular policy の専用 `.app` 2つ（A=20枚、B=2枚）。クリック先だけを記録。USR1=自分で再表示、USR2=自分でframeを書き戻す |
| `monitor.m` | NSWorkspace / Carbon / 対象窓のSLS通知、DockのAXExpose通知を記録。PID/WIDはfixtureのmanifestで限定 |
| `action.m` | 固定のcmd+tab、MC起動、Dockアイコンのクリック、AXShowExpose。任意キー入力APIは提供しない |
| `order.m` | PoC所有ウィンドウだけの重ね順を読み取り、復元前後を照合 |
| `inspect.m` | PoCのDockアイコンだけのAX action一覧を調べる読取専用補助 |
| `run.py` / `summarize.py` | 試行・復元・後片付け、nearest-rank p95 の再集計 |

loader は [PoC 1 の loader](../poc1/loader.m) を再利用。
SLSの宣言・慣習は yabai `b2dc8b4c892d74738a6e865d73048ed2dc3c9ed1` をfetch後に参照。
MITの帰属はソースと [LICENSE.yabai.txt](../poc1/LICENSE.yabai.txt) に保持している。

## 復元と対象制限

- socket は `/tmp/meguri-poc3-<uid>.sock`、0600、同一UIDのpeerのみ。
- SNAPSHOT 時にWIDのownerとPID、`dev.meguri.poc3.*` のbundle IDを検証する。
  新規fixtureのみを対象にし、system alpha の初期値は1という既知の条件を使う（getterは用意していない）。
- 初期bounds / transform / alpha / ordered-inと、重ね順のアンカーを保存する。
  位置を先に戻し、transform / alpha / order をTransactionで復元する。
- 3秒無通信、EOF、例外、RESTOREで復元。STOPでサーバを終了する。長い待機ではPINGを送る。
- 通常終了・例外時とも fixture とmonitorだけを終了し、注入したDock PIDへTERMを送ってペイロードを除去する。
  Dockが既に再起動していれば、新しいDockにはTERMを送らない。
- **重ね順の完全復元は実測で一致しなかった試行がある。** `restoration.json` の `order_equal` を確認し、成功扱いしない。
  本プローブは新規fixtureだけを終了するため、ユーザーの既存ウィンドウにこの復元処理を転用しない。

復旧手順は [PoC 1](../poc1/README.md#復旧と後片付け) と同じ。
Dockが生存していれば切断でfixtureを復元し、所有fixtureを終了後、確認したDock PIDだけを再起動する。
システム設定と既存のSpace構成は変更しない。

## 計測とUIの注意

- 非Transaction版は `SLSMoveWindowWithGroup(cid,wid,&point)`、Transaction版は `SLSTransactionMoveWindowWithGroup(tx,wid,point)`（CGPoint値渡し）。
- setterの戻り値を成功判定にせず、bounds・ordered-in・806通知・クリック先・画像で判断する。
- IPC RTTは要求送信前〜応答受信後。commit時間は非同期APIの復帰時間で、提示完了ではない。
- アクティブ化遅延は合成操作の送信直前〜通知callback入口。OSのアプリ切替時間を含み、純粋な通知配送時間ではない。
  Dock自動非表示からの表示待ちは基準時刻より前。cmd+tabで実際に対象へ切り替わらなかった試行は欠測とする。
- この環境ではCtrl+矢印の合成ではMC遷移を確認できなかった。採用試行は `/System/Applications/Mission Control.app` を開いて切替え、
  App Exposéは対象Dockアイコンの `AXShowExpose` を使う。AXExposeのenter/exit通知と画像で遷移を確認した。
- DockクリックはAXからPoCアイコンを特定→マウス移動でDockを表示→座標再取得→クリック。
  範囲外座標やPoC以外の前面アプリへのキー合成は拒否する。

## 採用した生データ

- 移動・クリック・再表示: [results-20261114-repeat/](results-20261114-repeat/)
- 実際のMC / Exposé・Dock / cmd+tab検知: [results-20261114-ui-final/](results-20261114-ui-final/)（画像はモザイク版を [screenshots/](screenshots/) に置いた）
- 画面外移動なしの隠蔽と自己再表示: [results-20261114-policy/](results-20261114-policy/)
- 上下左右の退避と最終復元: [results-20261114-parking/](results-20261114-parking/)

初回 `results-20261114/` はDockアイコン探索で中断し、復元・終了済み。
`results-20261114-repeat/` のMC/Exposé画像は遷移が起きていないため判定に使わない。
`results-20261114-ui/` はsudo認証切れで未注入の試行で、性能値には使わない。
`results-20261114-restore/` は重ね順復元の再試行で、他の測定と混ぜない。

## スクリーンショットの扱い

`run.py` は全画面（3440×1440）の PNG を各 `results-*` に保存するため、検証者自身の窓・メニューバー・デスクトップが写る。
**リポジトリには元画像を置かない。** 3-3 の根拠になる ui-final の12枚だけを、[redact-screenshots.sh](redact-screenshots.sh) で
PoC の窓・cmd+tab の PoC アイコン・App Exposé 本体以外をモザイク化し（約67pxブロック、復元不可）、1720px 幅の JPEG にして
[screenshots/](screenshots/) に置いた。2026-11-14 の元画像55枚（212MB、全 `results-*` 分）はリポジトリ外へ移した。
再実行したら同じスクリプトで縮小版を作り、残す矩形は画像ごとに見て調整してから、元画像をリポジトリの外へ移す。
`results-*` の JSON / CSV / ログにはアプリ名や窓タイトルは含まれていない（2026-11-14 に確認）。

## マルチモニターの設計案

1枚環境のため未実測。退避方式を再研究する場合、全active displayのCG座標の和集合を囲む矩形Uを取り、
ウィンドウ群の高さHと余白mに対して `y = minY(U) - H - m` とすれば、**要求する矩形**は全画面と交差しない。
ただし今回のようにOS側が座標を引き戻す場合は成立しない。読み戻しで全displayとの非交差を必ず検証する。
ディスプレイの追加・取り外し・配置変更では退避先を再計算し、先に非表示にしてから移動する。
order out を基本にすれば退避領域自体は不要だが、アプリの再表示への対処が別途必要。
