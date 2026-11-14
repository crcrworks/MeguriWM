# Dock 注入基盤

## 構成

| 部分 | 実装 | 役割 |
|---|---|---|
| 本体 / CLI | Rust / arm64 | Dock の探索、前提確認、成果物展開、注入の排他、IPC の型検証 |
| FFI ブリッジ | Objective-C / arm64 | NSRunningApplication、プロセスの起動時刻、Unix socket の peer 情報、flock |
| 注入ヘルパー | Objective-C + assembly / arm64e | `task_for_pid`、Mach スレッド生成、pthread 上の `dlopen` と起動関数呼び出し |
| Dock ペイロード | Objective-C / arm64e dylib | SkyLight 接続 ID の取得、Unix socket サーバー、診断・停止、管理対象プロセスのウィンドウの移動（M2） |

実装は `crates/meguri-dock`（Rust と `native/`）、CLI は `crates/meguriwm`。本体を root で起動する必要はない。`PreparedInjection::command()` が生成する sudo コマンドでヘルパーだけを昇格する。ScriptingAddition のインストール、yabai.osax のロード、launchd の設定、`defaults` / NVRAM の変更は行わない。

## 注入の流れ

1. macOS 26、SIP 無効、稼働中のカーネル引数、競合 WM の不在を確認する。NSRunningApplication からログインユーザーの Dock を取得し、PID・UID・起動時刻を保持する。
2. 埋め込んだヘルパーと dylib を `/tmp/meguriwm-<uid>/<build-id>/` に展開する。ディレクトリは 0700、ヘルパーは 0700、dylib は 0600。キャッシュは所有者・モード・実体のバイト列を照合し、一時ファイルから rename して公開する。
3. ユーザーごとの `inject.lock` を取得し、Dock の同一性を再確認する。同じビルドのサーバーへ接続できれば、そのまま返す。別ビルドなら明示的な停止を要求する。停止したソケットの残骸だけを削除する。
4. ヘルパーは実行ファイルが `/System/Library/CoreServices/Dock.app/Contents/MacOS/Dock` であり、PID・UID・起動時刻が要求と一致することを検証する。payload の実在・所有者・書き込み権限も検証してから `task_for_pid` を呼ぶ。
5. コピーした位置独立の bootstrap が `pthread_create_from_mach_thread` を呼ぶ。pthread は自身を detach し、`dlopen` → `dlsym("meguri_dock_start")` → 起動関数の順に実行する。パスはコードとは別領域に格納し、`PATH_MAX` 内で扱う。
6. ヘルパーは実際の起動結果を待つ。失敗時は `dlerror` / 起動エラーコードを報告する。Mach スレッドを停止し、pthread の PC が bootstrap を抜けたことを確認してリモート領域を解放する。別プロセスの PC は SDK の `ptrauth_strip` マクロで署名を除いて範囲比較し、ローカルの鍵では認証しない。完了を確認できない場合はコード・データを保持し、実行中のコードを解放しない。
7. Rust 側が IPC の peer と HELLO 応答を検証してから成功を返す。注入中に Dock の同一性が変わった場合は失敗として返す。

constructor による暗黙の起動は行わない。`meguri_dock_start()` は冪等であり、停止後に `dlopen` が同じイメージを返しても、再度サーバーを起動できる。dylib のアンロードは行わず、Dock 終了時に OS が回収する。

ビルド ID は native ソース・ビルドスクリプト・パッケージバージョンから生成する互換性識別子で、暗号学的な署名ではない。実行時のキャッシュ検証には埋め込み済み成果物とのバイト比較を使う。この仕組みはログインユーザーが信頼してビルドしたコードを、そのユーザーの Dock に読み込ませるためのものである。

## IPC

ソケットは `/tmp/meguriwm-<uid>/dock-<pid>.sock`、0600。同じ UID のクライアントだけを受け入れる。Rust 側では `getpeereid` と `LOCAL_PEERPID`、`proc_pidinfo` によってサーバーの UID・PID・起動時刻を照合する。HELLO 内の同一性も一致しなければ拒否する。

| ヘッダー項目 | バイト数 |
|---|---:|
| magic `MGRD` | 4 |
| protocol version `1` | 2 |
| opcode（応答は `0x8000` を OR） | 2 |
| request ID | 8 |
| body length | 4 |
| status | 4 |

すべて big-endian。構造体のメモリ表現を転送しない。浮動小数点数は IEEE 754 のビット列（8 bytes）で送る。要求の body は opcode ごとに上限があり、`HELLO` と `STOP` は長さ 0 のみ。応答の opcode・ID・version・status・正確な body 長を検証する。

- `HELLO (1)`: 応答は 56 bytes。PID / UID / SkyLight main connection ID / capabilities（各4）、起動時刻（8）、build ID（32）。
  - capabilities bit 0: SkyLight 接続を取得できた
  - capabilities bit 1: 移動に使う SkyLight の関数をすべて解決できた。`SLSGetWindowOwner`、`SLSConnectionGetPID`、`SLSMoveWindowWithGroup`、`SLSTransactionCreate`、`SLSTransactionMoveWindowWithGroup`、`SLSTransactionCommit`、`SLSReassociateWindowsSpacesByGeometry` の 7 つである。`MOVE` はこれが立つときだけ使える
- `STOP (2)`: body なし。応答後に全クライアントと listener を閉じ、自身が作ったソケットを inode の照合後に削除する。
- `MANAGE (3)`: body は、件数（4）と pid（各4、最大 64）。この接続が動かしてよいプロセスを置き換える。接続した直後は空で、何も動かせない。Dock 自身の pid と 0 以下の pid があれば、全体を拒否する。応答の body はない。
- `MOVE (4)`: body は、flags（4）、件数（4、1〜256）、各ウィンドウの wid（4）・x（8）・y（8）。座標はグローバルの左上原点。
  - 各ウィンドウについて、`SLSGetWindowOwner` と `SLSConnectionGetPID` で所有者を調べ、`MANAGE` で受け取った pid のものだけを動かす。確かめた wid は接続ごとに 512 件まで覚える（`MANAGE` で消える）。
  - 既定では、全件を 1 つの `SLSTransaction` に入れ（`SLSTransactionMoveWindowWithGroup`）、最後に 1 回 commit する。flags bit 0（DIRECT）では、1 枚ずつ `SLSMoveWindowWithGroup` を呼ぶ。flags bit 1（REASSOCIATE）では、動かしたウィンドウを `SLSReassociateWindowsSpacesByGeometry` に渡す。
  - 応答の body は、件数（4）と、各ウィンドウの状態（各4）。0 は移動、1 は拒否（管理外、所有者が取れない、座標が有限でない）、それ以外は DIRECT のときの CGError。
  - transaction の経路では、`SLSTransactionMoveWindowWithGroup` と commit の戻り値を見ていない。そのため、WindowServer が動かせなかったウィンドウも 0（移動）になる。

**クライアントの制限は uid だけである。** 同じユーザーのプロセスなら、アクセシビリティの許可がなくても接続し、任意の pid を `MANAGE` して、そのウィンドウを動かせる（TCC を経由しない）。`--manage` による絞り込みは、meguriwm 自身の動作を制限するもので、ブリッジの利用者を制限するものではない。対策（`LOCAL_PEERTOKEN` によるクライアントのコード署名の確認など）は未定。

サーバーは非ブロッキング I/O と `poll` を使い、最大8接続を持つ。要求の途中（ヘッダーや body の一部だけ届いた、または応答を読み切っていない）で 3 秒止まったクライアントは切断する。要求の合間で待っているクライアントは切断しない（`run` は接続を保ったまま使う）。部分的な要求を保持したクライアントがいても他のクライアントを処理する。不正な magic / version / 長さ / opcode / body にはエラー応答後に切断する。Objective-C の例外は捕まえて `FAILED (4)` を返す。Rust の I/O タイムアウトは2秒。長時間保持した `DockClient` が切断された場合は再接続する。

ソケットは、まず `dock-<pid>.sock.new` に bind して listen し、それから `renamex_np(…, RENAME_EXCL)` で正式な名前にする。名前が見えた時点で接続を受け付けられるため、再起動の直後に `ECONNREFUSED` にならない。

`DockBridge::ensure_injected()` はバージョン・ビルド一致を要求する。`DockBridge::status()` / `stop()` は同じプロトコルの旧ビルドも扱うため、更新前のサーバーを停止できる。将来 protocol version を変更する場合は移行手順も更新する。

## 利用方法

```rust,no_run
use meguri_dock::{DockBridge, Result, SudoMode};

fn main() -> Result<()> {
    let mut dock = DockBridge::ensure_injected(SudoMode::Interactive)?;
    let info = dock.info()?;
    println!("Dock {} / SkyLight {}", info.process.pid, info.skylight_connection);
    DockBridge::stop()?;
    Ok(())
}
```

`cargo run -- dock prepare` は対象の同一性と展開先だけを表示し、注入しない。自動化で必要な場合は `dock inject --sudo-stdin` により sudo の `-S -p ''` を使える。パスワードは sudo が標準入力から受け取り、Rust 側は読み取り・保存しない。

## 停止・Dock 再起動・復旧

通常は `cargo run -- dock stop` で停止する。dylib が残った同じ Dock に対して `dock inject` を実行すると、明示的な起動関数を再度呼ぶ。root ヘルパーをもう一度実行するため sudo は必要。

Dock が再起動した場合は、`cargo run -- doctor` で新 PID と前提を確認し、`dock inject` を実行する。各操作で現在の Dock を探索し、古い PID / 起動時刻は再利用しない。Dock 再起動を監視する常駐サービスは含めていない。突然の終了では旧 PID のソケットが残る場合があるが、新 PID の接続には使わない。旧 PID のソケットを一括削除する GC は未実装。同じ PID の停止済みソケットは、注入時に接続不能と所有者を確認して削除する。

完全に dylib を除去する場合や IPC 応答不能の場合は、Dock の PID を確認したうえで、その PID だけに TERM を送る。Dock は launchd によって再起動される。例:

```sh
pgrep -x Dock
# 上で確認した PID だけを指定する
kill -TERM <確認したDockのPID>
pgrep -x Dock
cargo run -- doctor
```

再起動しない場合は `open -a Dock` で起動し、PID を再確認する。`killall` は使用しない。

M2 のペイロードが変えるのは、管理対象のウィンドウの位置だけである。transform・alpha・明度は変えないので、切断時に元へ戻す状態はない。動かしたウィンドウは、その位置のまま残る。M3 でアニメーションに transform などを使うときは、PoC で検証した状態保存と、切断時の復元を同時に入れる。

## 自動テスト

`cargo test` はプロトコルの境界検証と、専用の arm64e プロセスに読み込んだ実ペイロードを使う統合テストを実行する。Rust / Objective-C 間の HELLO、peer 不一致の拒否、不正・分割ヘッダー、遅延クライアントとの並行処理、停止時の切断・ソケット除去、同じイメージの再起動、非 Dock プロセスへの注入拒否を確認する。別の discriminator で署名した PC の読み取りと、8スレッドによるキャッシュの同時公開も検証する。

`MANAGE` / `MOVE` は、テスト自身が作った SkyLight ウィンドウ（画面には出さない）で確かめる。

- 管理外のプロセスのウィンドウは拒否され、管理したプロセスのものは所有者の確認を通る。
- NaN の座標は拒否される。
- Dock 自身の pid を `MANAGE` するとエラーになり、切断される。
- 長さの合わない body はエラーになり、切断される。上限を超える body の宣言も拒否される。
- 何回かに分けて届いた body も組み立てられる。
- 要求の合間で待つクライアントは 3 秒を過ぎても切断されず、要求の途中で止まったクライアントは切断される。
- `MANAGE` で置き換えると、それまでに確認したウィンドウの記憶も消え、前の pid のウィンドウは拒否される。
- 境界値: 256 件の `MOVE` は通り、257 件は拒否される。64 件の `MANAGE` は通り、65 件は拒否される。
- 9 本目の接続はすぐに閉じられ、1 本閉じると新しい接続を受け付ける。

テストプロセスは終了時に回収する。

## 実機検証

2026-11-14、macOS 26.2 (25C56)、Apple M5 / arm64、UID 501、SIP disabled、稼働中カーネルに `-arm64e_preview_abi` がある実機で実施した。最終 native build ID は `f5b32395fc840db3`。

| 確認 | 結果 |
|---|---|
| Rust → sudo ヘルパー → Dock → HELLO | 成功。ヘルパー exit 0、protocol 1、capabilities `0x1` |
| 稼働中に `dock inject --sudo-stdin < /dev/null` | 成功。認証入力なしで同じ PID / build を再利用 |
| `dock stop` | 成功。ソケット消失、status は ENOENT、Dock 自体は生存 |
| 同じ Dock で停止後に再注入 | 成功。constructor に依存せず listener を再起動 |
| 不正な Mach-O ファイルを直接ヘルパーに指定 | exit 1、`payload startup failed (-1)` と `dlopen` の理由を取得。Dock PID 99462 は生存し、次の正常注入も成功 |
| 解決後223 bytes の dylib パス | 成功。PoC の固定長パス制限を超えて読み込み、HELLO / STOP も成功 |
| listener 稼働中に Dock PID 99462 へ TERM | launchd が PID 5464 を起動。新 PID に同じ最終ビルドを再注入し、SkyLight CID 721939 を取得 |
| 最終後片付け | STOP 後に Dock を再起動。PID 6577 で生存、bridge socket 0、専用テストプロセス 0。検証用の不正 dylib / 長いパスのコピーを削除 |
| `cargo test` | 7 件合格、失敗・無視 0 |
| Clippy / rustfmt / clang-format | 警告・差分なし。native は `-Wall -Wextra -Werror` でビルド |

修正前の初回実機試験では、注入自体は成功したが、ヘルパーが後片付け時の `code_is_idle` で `EXC_ARM_PAC_FAIL` / SIGBUS となった。Dock は生存し、HELLO と STOP が可能だった。クラッシュログと SDK の accessor 実装から、別プロセスの PC をローカルで認証していたことを特定した。署名を除去して範囲比較する実装に変更し、回帰テストを追加した。以降の実機注入ではヘルパーは正常終了し、scratch 保持警告も発生していない。

ユーザーのウィンドウ、システム設定、既存の yabai.osax は変更していない。yabai / skhd も起動していない。ヘルパー / dylib の通常のビルドキャッシュは 0700 のユーザー専用ディレクトリに残る。今回の確認対象は注入とライフサイクルであり、本体側のウィンドウ操作・144Hz フレームループはまだ含まない。その性能の根拠は既存の [PoC 1 記録](../research/poc-results.md) に限る。

### M2（2026-11-15）

`MANAGE` / `MOVE` を加えたペイロードを、同じ Dock に `dock stop` → `dock inject --sudo-stdin` で入れ直した（3 回。最後の build は `38cdec5b9d75bead`）。

| 確認 | 結果 |
|---|---|
| `dock status` | protocol 1、capabilities `0x3`（移動に使う関数をすべて解決） |
| `tools/fixture/tile_e2e.py` | fixture のウィンドウだけが動いた。`move!`（拒否・失敗）は 0 件。詳細は [tiling.md](tiling.md) の「実機検証」 |
| `examples/move_resize.rs` | Dock 経由の移動は中央値 0.16ms 前後（transaction でも direct でも同じ） |

修正の前は、`run` の接続が 3 秒の無通信タイムアウトで切られ、次の `MOVE` が broken pipe になった。待っているだけのクライアントは切らないように変えた。
