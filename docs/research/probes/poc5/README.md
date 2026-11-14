# PoC 5 — キーバインドの入力経路

macOS 26.2 (25C56) / Apple M5 で実施済み。**合格**。詳細と測定値は [結果](../../poc-results.md#poc5)。
要件は [要件書 §6](../../poc-requirements.md)、全体ルールは同 §1。

## ビルド・実行

```sh
sh docs/research/probes/poc5/run.sh /tmp/mg-p5
# 物理キーと Secure Input の観察を加える場合
sh docs/research/probes/poc5/run.sh /tmp/mg-p5 /tmp/poc5-results --physical
# 保存した数値の再集計
python3 docs/research/probes/poc5/summarize.py docs/research/probes/poc5/results-20261114-repeat
```

Xcode clang、Python 3、アクセシビリティ／入力監視権限が必要。sudo・Dock 注入は不要。
自動試験は約15秒。`--physical` では続けて通常25秒・Secure Input 25秒・解除後15秒の案内を専用ウィンドウに出す。
入力時はそのウィンドウをクリックし、Control+Option+Command+J を数回押し、最後は約2秒長押しする。
**実際のパスワードは入力しない。** 自動試験だけでは物理キーの遮断・オートリピートの実証にはならない。

## 構成と計測

- `tap.m`: 専用 user-interactive スレッドの能動 `kCGSessionEventTap` / `kCGHeadInsertEventTap`。
  固定3バインド（J/K/L、Control+Option+Command）のうち ID 1/3 を消費、ID 2 は透過する。
  fixture が前面にある区間だけを扱い、キーコード・文字列・修飾キーの値を記録しない。
  bounded 配列（65536件）へ時刻、判定ID、透過、repeat、合成区分、phase、判定時間だけを記録し、終了時に CSV 化する。
- `fixture.m`: 別プロセスの専用 AppKit アプリ。受信回数・repeat の回数だけを集計する。
  Secure Input は専用の `NSSecureTextField` と `EnableSecureEventInput` で有効にし、非アクティブ化・終了時に解除する。
- `stimulate.m`: 固定3バインドと固定1非バインドだけを合成する。前面PIDとbundle IDを毎回照合し、
  Secure Input 中は送信を拒否する。合成 repeat はフラグ判別の対照であり、物理 repeat と分ける。
- `run.py`: 所有プロセスの起動・phase制御・終了・Dock生存確認。`finally` で Secure Input を解除し、tap/hotkey を除去する。

`processing_ns` は callback 入口の時計から、判定と repeat 読み取り完了まで。配列記録、OSの配送待ち、アプリへの到達時間は含まない。
時計は `mach_absolute_time`。中央値は通常のmedian、p95はnearest rank、最大は全標本から算出する。
通常計測は2000件。タイムアウトを誘発する1.2秒の意図的なstallは別phaseで行い、通常の判定時間へ混ぜない。

`CGEventTapEnable(tap,false)` に対して実際の `kCGEventTapDisabledByUserInput` 通知が発生し、
callback が再有効化した。採用試行では疑似通知の直接呼び出しは **0回**。タイムアウト通知も実際に1回発生した。
`RegisterEventHotKey` は同じ固定バインドを**観測だけ**する（操作を起動しない）。Secure Input を回避する入力経路には使わない。

## 生データと初回試行

- 採用: [results-20261114-repeat/](results-20261114-repeat/)。通常・Secure Input・解除後の物理入力を観察した。
- 初回: [results-20261114/](results-20261114/)。送信元PIDフィルタが厳しすぎ、解除後の入力が集計されなかったため、
  物理入力の結論には使わない。最終版は「専用fixtureが前面」の制限を保ち、入力内容を記録せず判定結果だけを扱う。

初回と採用試行を混ぜて集計しない。`samples.csv` の列は
`ticks,processing_ns,binding_id,pass,repeat,synthetic,phase` のみ。

## 残る制約

Carbon fallback はこの条件では Secure Input 中の通知が0回だった。Secure Input 中はバインドを停止する設計にする。
複雑な設定、chord、Lua、キュー投入や実コマンド実行の処理時間は測っていない。
APIの復帰挙動は [Apple CGEventTapEnable](https://developer.apple.com/documentation/coregraphics/cgevent/tapenable(tap:enable:))、
参照コードは glide `ce1593d4eb3ef464fa90e582ae1d47b0cac93788` の `src/sys/event_tap.rs`（fetch後に確認）。
