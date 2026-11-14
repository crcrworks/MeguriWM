# PoC 1: Dock の SLS 代理

macOS 26.2 (25C56)、Apple M5 / arm64、SIP 無効、`-arm64e_preview_abi` 設定済み・再起動済みの実機用。**他プロセスのウィンドウを変更する能動的プローブ**。yabai / skhd は起動しない。既存の yabai.osax は使わず、インストール先やシステム設定も変更しない。

本体側は Rust、注入部分は arm64e ObjC。Unix stream socket を1接続で使い、毎フレーム Rust が `SLSGetWindowBounds` を20回読み、transform を計算し、1216 bytes の要求を送る。Dock が1つの Transaction に20枚分を追加し、コミット後に176 bytesの応答を返す。

## 実行

Xcode の `xcrun clang`、`rustc`、Python 3、`rg` が必要。Nix の `clang` を拾わないようビルドは `xcrun clang` を使う。外部 Rust/Python パッケージは通常の検証には不要。

```sh
cd /Users/heisannn/ghq/github.com/heisannn/MeguriWM
sh docs/research/probes/poc1/run.sh /tmp/mg-p1
```

`run.sh` は sudo を用いて独自ペイロードを読み込み、テスト用 Cocoa ウィンドウを20枚作る。1-1〜1-10、枠なしウィンドウの補助試験、コミット反映確認、各方式10秒の計測、切断復元試験を実行する。未知の影プロパティの影響を性能測定へ持ち込まないため、測定前にテストウィンドウを作り直す。終了・通常エラー・SIGINT/SIGTERM でテストウィンドウを終了し、Dock を再起動してペイロードを除去する。結果は日時付きの `results-*` に残る。約3分。再測定はログイン中の既存作業を保存した状態で行う。

個別にビルド・実行する場合:

```sh
sh docs/research/probes/poc1/build.sh /tmp/mg-p1
sudo /tmp/mg-p1/loader /tmp/mg-p1/payload.dylib
/tmp/mg-p1/fixture /tmp/mg-p1   # 別のターミナル。終了時はこの PID に TERM

python3 docs/research/probes/poc1/operations.py /tmp/mg-p1 /tmp/poc1-operations
python3 docs/research/probes/poc1/validate-methods.py /tmp/mg-p1 /tmp/poc1-validation
python3 docs/research/probes/poc1/benchmark.py /tmp/mg-p1 /tmp/poc1-benchmark --modes=-1,0,1,2,3,6,7
python3 docs/research/probes/poc1/summarize.py /tmp/poc1-benchmark
python3 docs/research/probes/poc1/verify.py /tmp/mg-p1 /tmp/poc1-restored.json
```

ソケットは `/tmp/meguri-poc1-<uid>.sock`、0600、同一 uid の peer に限定。SNAPSHOT でウィンドウの owner PID を検証し、そのセッションの20枚だけを操作する。初期状態の矩形・transform・alpha・level/sublevel・tags と背後の重ね順基準を保存する。API の未知の戻り値を成功判定にせず、状態の読み戻しと画像を使う。

影プロパティには取得 API を実装していないため、変更後は空辞書で解除し、そのテストウィンドウを終了する。一般のユーザーウィンドウへこのプローブを転用しない。system alpha / brightness / corner / warp の初期値についても、**この fixture が作る新規ウィンドウ**を前提にしている。

## 方式番号

| クライアント mode | 実際のコミット | この Dock ワーカーでの反映 |
|---:|---|---|
| -1 | 空 CADisplayLink | 対照。ウィンドウ操作なし |
| 0 | `SLSTransactionCommit(tx, 0)` | 反映する |
| 1 | `SLSTransactionCommit(tx, 1)` | 反映する |
| 2 | `CommitUsingMethod(tx, 1)` | 反映する（同期側） |
| 3 | `CommitUsingMethod(tx, 2)` | 反映する（非同期側） |
| 4 | `CommitUsingMethod(tx, 3)` | **flush なしでは反映しない** |
| 5 | `CommitUsingMethod(tx, 4)` | **flush なしでは反映しない** |
| 6 | `CommitUsingMethod(tx, 3)` + 同スレッドの `CATransaction.flush()` | 反映する |
| 7 | `CommitUsingMethod(tx, 4)` + 同スレッドの `CATransaction.flush()` | 反映する |

`validate-methods.py` の読み戻しとスクリーンショットで有効な方式を判別する。4/5 は負の対照として測っているだけで、低レイテンシの成功例に数えてはいけない。非同期の commit 時間は送信側からの復帰時間であり、表示完了時間ではない。6/7 の commit 時間には明示 flush を含める。

採用データには4/5の10秒試行も残したが、未flushの大量送信後にWindowServerのtransaction timeoutログが集中したため、再実行の既定値からは除外した。単発の負の対照は `validate-methods.py` に残す。無効な10秒経路自体の再現が必要な場合だけ `benchmark.py --modes=4,5` を明示する。

## 計測定義

- `read_ns`: 本体側で20枚の実 bounds を逐次取得。
- `calc_ns`: 取得した実 bounds と時刻から20個の transform を計算。
- `rtt_ns`: 本体で要求送信開始〜応答受信完了。Dock の構築・commit を**含む**。
- `build_ns`: Dock 内の Transaction 作成＋20個の setter。getter や IPC は含まない。
- `commit_ns`: commit 呼び出し〜復帰。mode 6/7 は直後の flush も含む。
- `service_ns`: Dock の要求処理区間。`rtt_ns - service_ns` は輸送・待機・本体処理を含む差分推定であり、別個の純粋 IPC 測定とは区別する。
- `total_ns`: 本体の bounds 読み取り開始〜応答完了。p95 のフレーム予算判定にはこれを使う。
- ping: 毎試行前に空要求の往復を1000回測る。これは本計測10秒の外。
- 各方式は60フレーム相当の予熱後、NSScreen の CADisplayLink を `preferredFrameRateRange=(144,144,144)`、user-interactive QoS で10秒実行。標本はメモリへ保存し、測定後にCSVへ出力。
- 欠落: CADisplayLink の timestamp 差について `max(0, round(delta * 144) - 1)` を合計。別途、`callback_now + total > targetTimestamp` の表示期限超過と `total > 1000/144 ms` も数える。欠落0だけで表示期限達成を主張しない。
- 中央値は通常の median、p95 は nearest rank (`ceil(.95*N)-1`)、最大は全標本から取得。
- CPU は `proc_pid_rusage` の差分／壁時計時間。Mach tick を `mach_timebase_info` で ns へ変換する。100%が1コア。WindowServer は `ps time` の差分（0.01秒精度）、fixture は同じ方法。CPU は各10秒窓の平均であり、フレーム別中央値ではない。

初回の `benchmark/` 生 stdout は CPU の tick→ns 変換前。実機の `125/3 ns/tick` を `cpu-calibration.m` と `getrusage` の一致で検証し、metadata の `cpu_counter_correction` を経て summary に適用した。stdout は書き換えていない。最終ソースと `benchmark-flush/` は取得時点で変換済み。

## 復旧と後片付け

1. IPC が EOF、例外、3秒無通信になると、ペイロードは保存した状態を復元してセッションを破棄する。`disconnect-test.py` と `verify.py` で実測確認済み。
2. Dock が生存していれば、同じペイロードへ RESTORE/STOP を送れる（`operations.exchange` の command 4/5）。復元の順序は**位置→transform**。逆順では移動が transform を変えてしまう。
3. Dock が落ちたら launchd が再起動する。`pgrep -x Dock` で新 PID を確認する。自動復帰しない場合は `open -a Dock`。`killall` で他アプリを巻き込まず、必要時は確認した Dock PID だけに `kill -TERM <pid>`。
4. 新しい Dock に再注入し、PoC が作った fixture だけを終了・作り直して再 SNAPSHOT する。**Dock 再起動前の transform 状態は新しい Dock で同一とは限らない**。古い実 bounds と変化した transform の組合せを、そのまま新しい初期状態として扱わない。
5. 終了時は20枚の復元を `verify.py` で確認し、fixture PID に TERM。最後に Dock を再起動して残留 dylib を除去する。ソケット不在、Dock 生存、fixture / yabai / skhd が未起動であることを確認する。

SIGKILL やハーネス自体の停止では shell の trap は走らない。上記の手順で後片付けする。既存アプリを閉じたり kill したりする必要はない。

## ソースと証拠

- `loader.m`: yabai `b2dc8b4c892d74738a6e865d73048ed2dc3c9ed1` の loader をパス引数化・例外ラップ。`LICENSE.yabai.txt` と元の Jeremy Legendre の帰属を保持。
- `payload.m`, `protocol.h`, `sky.h`: 最小 SLS 代理と固定長プロトコル。Dock 内部関数のパターン検索や Space 操作は行わない。
- `client.rs`, `displaylink.m`: Rust の読み取り・transform 計算・IPC と、CADisplayLink / CPU の小さな ObjC ブリッジ。
- `fixture.m`, `observe.m`: 自前テストウィンドウ、クリック記録、外部からの状態観測。
- `shadow-schema.m`: **fixture 内だけ**で AppKit が渡す影辞書を観測する補助 dylib。setter を抑制する観測専用版。Dock へ読み込んではいけない。
- `abi.m`: シンボル存在、既存権限、timebase と関数先頭の調査補助。通常の再実行には不要。
- `operations.py`, `supplemental.py`, `validate-methods.py`, `benchmark.py`, `summarize.py`, `verify.py`, `disconnect-test.py`: 操作、負の対照、性能集計、復元の再現用。
- [results-20261114](results-20261114/): 実測 CSV / JSON / 画像。`attempt*` は初期実装の失敗・修正過程で、採用結果と混ぜない。
- 画像の扱い: `screencapture -R` の切り抜きでも、テストウィンドウの周囲に検証者自身の窓（チャットのサイドバーやスレッド名など）が写る。リポジトリの PNG 53 枚は [redact-screenshots.py](redact-screenshots.py) で fixture の窓以外を約 12px のモザイクにした版で、ファイル名は元と同じ（影の比較画像だけ窓の周囲 10px を残す）。元画像と `attempt*` の画像 78 枚（採用結果に使っていない）は、2026-11-14 にリポジトリ外へ移した。再実行で画像を撮り直したら、同じスクリプトで処理して一覧画像で目視確認してから元画像を外へ移す。
- [../../poc-results.md](../../poc-results.md): 合否、数値、調査資料への差分提案。
