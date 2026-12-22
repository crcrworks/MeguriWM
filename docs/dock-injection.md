# Dock 注入とサービス運用

Dock ブリッジの注入、launchd エージェントの運用、障害時の復旧手順をまとめる。インストールと権限付与の基本は [README](../README.md) を参照。プロトコルの定義は `crates/meguri-dock/native/protocol.h` にある。

## 構成

| コンポーネント | 実装 | 役割 |
|---|---|---|
| 本体 / CLI | Rust / arm64（`crates/meguriwm`） | Dock の特定、要件確認、バイナリ展開、注入の排他制御、IPC 検証 |
| FFI ブリッジ | Objective-C / arm64（`crates/meguri-dock/native`） | `NSRunningApplication`、起動時刻取得、ソケットの peer 情報、`flock` |
| 注入ヘルパー | Objective-C + assembly / arm64e | `task_for_pid`、Mach スレッド生成、pthread 上での `dlopen` |
| Dock ペイロード | Objective-C / arm64e dylib | SkyLight 接続の取得、Unix ソケットサーバー、ウィンドウ操作 |

本体は root 権限で実行しない。`sudo` で昇格するのは注入ヘルパーのみであり、ScriptingAddition、yabai.osax、`defaults`、NVRAM には一切変更を加えない。

## 注入の流れ

1. macOS 26 または 27（対応メジャーは Dock ブリッジの `SUPPORTED_MACOS` で管理）、SIP の無効化（`csrutil status` が `disabled`、または Custom Configuration で Debugging / NVRAM / Boot-arg Restrictions がすべて disabled）、カーネル引数 `-arm64e_preview_abi`、競合 WM の不在を確認し、ログインユーザーの Dock の PID・UID・起動時刻を取得する。
2. 埋め込まれたヘルパーと dylib を `/tmp/meguriwm-<uid>/<build-id>/` に展開する（ディレクトリとヘルパーは `0700`、dylib は `0600`）。
3. ユーザー単位の `inject.lock` を取得する。同一ビルドのサーバーが応答すれば再利用し、別ビルドが稼働中なら `--replace` 指定がない限りエラーとする。
4. ヘルパーが Dock の実行ファイルパスと PID・UID・起動時刻を再検証し、`task_for_pid`、Mach スレッド生成、`pthread_create_from_mach_thread`、`dlopen`、`meguri_dock_start` の順に実行する。
5. Rust 側でソケットの peer 情報と `HELLO` 応答（PID・UID・起動時刻・ビルド ID）を検証して完了する。

IPC にはソケット `/tmp/meguriwm-<uid>/dock-<pid>.sock`（`0600`）を使う。接続を受け付けるのは同一 UID のクライアントのみで、コード署名は検証しない。そのため、同一ユーザーのプロセスはアクセシビリティ権限なしでブリッジ経由のウィンドウ操作が可能になる。

クライアント接続が閉じた際、ペイロードはその接続が変更した transform・system alpha・sublevel・影・クリップを初期状態に戻す。ウィンドウの位置は変更後の座標に留まる。注入された dylib は Dock が終了するまでアンロードされない。

## コマンド

```sh
meguriwm doctor                     # 前提条件と現在の Dock を確認する
meguriwm dock prepare               # 展開先と実行コマンドを表示する（注入しない）
meguriwm dock inject                # 現在ビルドのブリッジを注入する（sudo）
meguriwm dock inject --replace      # 別ビルドのブリッジを停止してから注入する
meguriwm dock inject --sudo-stdin   # sudo のパスワードを標準入力から渡す
meguriwm dock status                # 稼働中のブリッジの PID・ビルド ID・capabilities を表示する
meguriwm dock stop                  # ブリッジを停止する（dylib は Dock 終了まで残る）
```

開発中は `meguriwm` を `cargo run -p meguriwm --` に置き換える。

## launchd サービス

`meguriwm service` は `meguriwm run` をログインユーザーの launchd エージェント（`gui/<uid>`、ラベル `com.heisannn.meguriwm`）として管理する。

| コマンド | 動作 |
|---|---|
| `service install [-- <run の引数>]` | アプリバンドルと plist を生成する。`--config` / `--state` は絶対パスへ変換する |
| `service start` | ブリッジを注入してからエージェントを起動する。稼働中なら注入のみ行う |
| `service stop` | エージェントを `bootout` して終了を待つ。plist は残るため次回ログイン時に起動する |
| `service restart` | バンドルを再生成して差し替え、注入後に `bootstrap` する。再ビルド後の反映に使う |
| `service uninstall` | `bootout` 後に plist とバンドルを削除する。署名証明書と TCC の許可項目は残る |
| `service status` | plist パス、実行バイナリ、状態・PID・直近の終了コード、ログパスを表示する |

### plist の要点

- パス: `~/Library/LaunchAgents/com.heisannn.meguriwm.plist`
- `ProgramArguments`: `~/Applications/MeguriWM.app/Contents/MacOS/meguriwm run …`
- `EnvironmentVariables`: `install` 時の `PATH`、`MEGURIWM_CONFIG`、`XDG_CONFIG_HOME`、`XDG_STATE_HOME`
- `RunAtLoad`、`KeepAlive = { SuccessfulExit = false }`、`ThrottleInterval = 10`: 異常終了時は 10 秒空けて再起動する。終了コード 0 なら再起動しない
- `ProcessType = Interactive`、`ExitTimeOut = 5`: SIGTERM 受信後、非表示ワークスペースの退避ウィンドウを復元する猶予を残す
- ログ: 標準出力と標準エラーを `~/Library/Logs/meguriwm/meguriwm.log` に追記する。自動ローテーションはないため、肥大化したら `: > ~/Library/Logs/meguriwm/meguriwm.log` で空にする

### sudo と Dock ブリッジ

launchd 配下には制御端末がないため、`run` は `sudo -n` でヘルパーを呼ぶ。パスワードが必要な状態では終了コード 1 で終了し、launchd が 10 秒間隔で再起動する。Dock はログインや再起動のたびに別プロセスとなりブリッジを持たないため、ログイン後および Dock 再起動後はターミナルで次を実行する。

```sh
meguriwm service start
```

`service start` は plist（稼働中なら launchd が読み込んだ定義）のバイナリで `dock inject --replace` を実行し、ここでパスワードを求める。稼働中の `run` は 1 秒間隔でブリッジへの再接続を試みるため、注入が完了すればそのまま復帰する。

注入ヘルパーに `sudoers` の `NOPASSWD` を設定してはならない。ヘルパーはユーザーが書き込み可能なパスに展開されるため、任意のプロセスに root 権限を渡すことになる。

### アクセシビリティ権限の維持

アクセシビリティ権限はターミナルアプリではなく `~/Applications/MeguriWM.app` に付与する。バンドルはログインキーチェーンの自己署名証明書「MeguriWM Local Signing」で署名されるため、TCC の指定要件が証明書に紐付き、再ビルド後も権限が維持される。

- 証明書が存在しない場合はバンドル生成時に自動作成する。取得も作成もできない場合は ad-hoc 署名へフォールバックして警告を出し、再ビルドのたびに権限の再付与が必要になる。
- 同名の証明書が複数ある場合は、既存バンドルの署名に使われている証明書を優先する。秘密鍵を持たない証明書はキーチェーンアクセスから削除する。
- 稼働中のバイナリはその場で上書きせず、`~/Applications/.MeguriWM.app.staging-<pid>/` で新バンドルの署名と検証を済ませてから差し替える。
- 権限をリセットするには `tccutil reset Accessibility com.heisannn.meguriwm` を実行する。

## 停止・復旧

### ブリッジだけを停止・再注入する

```sh
meguriwm service stop
meguriwm dock stop
meguriwm dock inject     # 同一の Dock に再注入する（sudo が必要）
meguriwm service start
```

別ビルドのブリッジが残っていて注入に失敗する場合は `meguriwm dock inject --replace` を使う。

### Dock が再起動したとき

各コマンドは実行時に現在の Dock プロセスを再探索するため、古い PID は参照されない。

```sh
meguriwm doctor
meguriwm service start
```

### IPC が応答しないとき・dylib を完全に外すとき

Dock の PID を確認し、その PID を指定して `TERM` を送る。`killall` は使わない。終了後は launchd が Dock を自動起動する。

```sh
pgrep -x Dock
kill -TERM <確認した Dock の PID>
pgrep -x Dock            # 新しい PID を確認する。出なければ open -a Dock
meguriwm doctor
meguriwm service start
```

Dock プロセスが終了すると WindowServer 側のクリップ設定は解除されるが、transform が戻らない点は既知の課題である。

### サービスが再起動を繰り返すとき

```sh
meguriwm service status
tail -n 50 ~/Library/Logs/meguriwm/meguriwm.log
```

ログに `sudo needs a password to run the injector helper` が出力されていればブリッジが未注入であるため、`meguriwm service start` で注入する。アクセシビリティ権限のエラーが出ている場合は、表示されたバンドルをシステム設定で許可する。

## 自動テスト

```sh
cargo test -p meguri-dock
cargo test --workspace
```

`meguri-dock` のテストは、プロトコルの境界値検証と、専用の arm64e テストプロセスへ実ペイロードをロードする統合テストを含む。テスト用ホストは Dock ではないため、WindowServer への実適用までは検証せず、IPC 応答の状態のみを検証する。実 Dock での検証には `sudo` による注入が必要なため、`cargo test` には含まれない。
