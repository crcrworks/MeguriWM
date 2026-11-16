# サービス（launchd エージェント）

`meguriwm service` は、`meguriwm run` をログインユーザーの launchd エージェント（`gui/<uid>`）として動かす。エージェントの定義は `~/Library/LaunchAgents/com.heisannn.meguriwm.plist`。

| コマンド | 動作 |
|---|---|
| `service install [-- <run の引数>]` | plist を書く。引数は `run` のものとして検査する（`--commands-stdin`、`--help`、`--version` は不可）。`--config` と `--state` の相対パスは、`install` を実行したディレクトリを基準に絶対パスにする。読み込み済みなら、launchd は読み込んだ定義のまま動かす |
| `service start` | plist が無ければ書き、Dock ブリッジを注入する。動いていなければ `launchctl bootstrap`（読み込み済みで止まっていれば `kickstart`）。動いていても注入はする（[sudo と Dock ブリッジ](#sudo-と-dock-ブリッジ)） |
| `service stop` | `launchctl bootout` して、エージェントが消えるまで待つ。plist は残るので、次のログインでまた起動する |
| `service restart` | `bootout` して消えるまで待ち、注入してから `bootstrap` する。plist を読み直す |
| `service uninstall` | `bootout` して plist を消す |
| `service status` | plist の有無、プログラム、`launchctl print` の state・pid・最後の終了コード・最後の終了シグナル、ログの場所 |

`bootout` は、launchd が SIGTERM を送った後、`run` が終わる前に戻ることがある（処理中を表すエラー 36 を返すこともある）。`run` は終わる前に、隠れたワークスペースのウィンドウを戻す。そのため `stop`・`restart`・`uninstall` は、`launchctl print` がエージェントを見つけなくなるまで（最長で `ExitTimeOut` + 2 秒）待つ。待たずに `restart` が別ビルドのブリッジを入れると、戻している途中でブリッジが止まり、ウィンドウが隅に残る。`bootstrap` は、`bootout` の直後にラベルがまだ使われているときのエラー 5 だけを、2 秒まで再試行する。

## plist の内容

- `ProgramArguments`: `install` を実行したバイナリの実パス（`current_exe` を canonicalize したもの）、`run`、追加の引数。
- `ProgramArguments` の `--config` と `--state` の値は絶対パスにする。launchd はエージェントを `/` で起動するので、相対パスのままだと見つからず、失敗と再起動を繰り返す。
- `EnvironmentVariables`: `install` 時の `PATH`、`MEGURIWM_CONFIG`、`XDG_CONFIG_HOME`、`XDG_STATE_HOME`（設定されているものだけ。`PATH` 以外は絶対パスにする）。launchd は最小の環境で起動するので、設定ファイルの場所と、設定から起動するコマンドの探索先をそろえる。
- `RunAtLoad`、`KeepAlive = { SuccessfulExit = false }`、`ThrottleInterval = 10`: ログイン時に起動し、`run` が失敗・クラッシュ・シグナルで終わったら 10 秒以上空けて起動し直す。設定の exit ディスパッチャ（終了コード 0）で終わったときは起動しない。
- `ProcessType = Interactive`: バックグラウンドのエージェントのような CPU・タイマーの抑制を受けない。
- `ExitTimeOut = 5`: `bootout` の SIGTERM のあと、`run` が隠れたワークスペースのウィンドウを戻す時間（`STOP_PATIENCE` は 3 秒）を残す。
- 標準出力（`run` が表示するウィンドウの変化）と標準エラー（警告とエラー）は、どちらも `~/Library/Logs/meguriwm/meguriwm.log` に追記する。1 つのファイルにするのは、起きた順に読めるようにするため。`~/Library/Logs` の下なので、コンソール.app の「ログレポート」からも見られる。launchd はログをローテーションしないので、大きくなったら消すか空にする（`: > ~/Library/Logs/meguriwm/meguriwm.log`。`run` は O_APPEND で開かれているので、動いている間に空にしてよい）。

## sudo と Dock ブリッジ

launchd はエージェントに制御端末を与えないので、sudo はパスワードを聞けない。`run` は `/dev/tty` を開けないとき sudo を `-n` で呼ぶ（`SudoMode::NonInteractive`）。sudo がパスワードを要求すると（標準エラーの `a password is required` で見分ける。injector 自身の失敗も終了コード 1 なので、終了コードでは区別できない）、`Error::PasswordRequired` になり、`run` は終了コード 1 で終わる。端末が無いときは、別ビルドのブリッジも止めない（止めた後で注入できず、ブリッジが無くなるのを避ける）。

injector の sudoers に NOPASSWD を書くことは勧めない。injector は `/tmp/meguriwm-<uid>/<build-id>/` にあり、ユーザーが書き込めて、パスもビルドごとに変わる。ここに NOPASSWD を書くにはワイルドカードが要り、ユーザー権限で動く任意のプロセスが root を取れるようになる。

Dock はログインのたびに新しいプロセスになり、ブリッジを持たない。そのため、ログイン時に起動したエージェントは、注入されるまで失敗して終わり、10 秒ごとに起動し直す。ブリッジが無い間にエージェントを起動したときも同じである。`meguriwm service start` は、この端末で `<plist のプログラム> dock inject --replace` を実行してパスワードをここで聞き、エージェントが動いていなければ起動する。動いていても注入はする。待っているエージェントは、次の起動でブリッジを使う。plist のバイナリで注入するのは、`service` を実行したバイナリと別のビルドかもしれないからである。`run` のエラーが案内する注入のコマンドも、同じ理由で、実行中のバイナリをフルパスで示す（PATH の `meguriwm` が別のビルドだと、そのブリッジは使えず、同じエラーを繰り返す）。

動いている `run` は、Dock が再起動しても終わらない。ブリッジに 1 秒ごとに接続し直し、それまではウィンドウを動かさない（[bridge.rs](../../crates/meguriwm/src/bridge.rs) の `reconnect`）。このときも `meguriwm service start` で注入すれば、すぐに続ける。

## アクセシビリティ

launchd から起動したプロセスは、自身が responsible process になる。アクセシビリティの許可は、ターミナルではなく meguriwm のバイナリに要る。MeguriWM は許可のダイアログを出さないので、バイナリは一覧に自動では載らない。システム設定 > プライバシーとセキュリティ > アクセシビリティの「+」で追加する。ad-hoc 署名の許可は cdhash で照合されるので、ビルドし直して中身が変わるたびに無効になり、追加し直す必要がある。端末が無いときに許可が無ければ、`run` はバイナリのフルパスを示して終わる。
