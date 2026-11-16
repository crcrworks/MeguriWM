# サービス（launchd エージェント）

`meguriwm service` は、`meguriwm run` をログインユーザーの launchd エージェント（`gui/<uid>`）として動かす。エージェントの定義は `~/Library/LaunchAgents/com.heisannn.meguriwm.plist`。

| コマンド | 動作 |
|---|---|
| `service install [-- <run の引数>]` | アプリバンドル（[アクセシビリティ](#アクセシビリティ)）を作ってから、plist を書く。引数は `run` のものとして検査する（`--commands-stdin`、`--help`、`--version` は不可）。`--config` と `--state` の相対パスは、`install` を実行したディレクトリを基準に絶対パスにする。読み込み済みなら、launchd は読み込んだ定義のまま動かす。エージェントがバンドルのバイナリで動いているときは、バンドルを作り直さない（次の `restart` で作り直す） |
| `service start` | plist が無ければ書く。エージェントが動いていれば、Dock ブリッジを注入するだけ（[sudo と Dock ブリッジ](#sudo-と-dock-ブリッジ)）。動いていなければ、バンドルを作り直し、読み込み済みなら `bootout` し、注入してから `bootstrap` する |
| `service stop` | `launchctl bootout` して、エージェントが消えるまで待つ。plist は残るので、次のログインでまた起動する |
| `service restart` | バンドルを作り直してから、`bootout` して消えるまで待ち、バンドルを入れ替え、注入してから `bootstrap` する。plist を読み直す |
| `service uninstall` | `bootout` して plist とアプリバンドルを消す。署名の証明書は残す。システム設定のアクセシビリティの項目も残るので、`tccutil reset Accessibility com.heisannn.meguriwm` で消すよう案内する |
| `service status` | plist の有無、プログラム、`launchctl print` の state・pid・最後の終了コード・最後の終了シグナル、ログの場所。launchd が読み込んだ定義のプログラムが plist と違えば、それも出す |

`bootout` は、launchd が SIGTERM を送った後、`run` が終わる前に戻ることがある（処理中を表すエラー 36 を返すこともある）。`run` は終わる前に、隠れたワークスペースのウィンドウを戻す。そのため `stop`・`restart`・`uninstall` は、`launchctl print` がエージェントを見つけなくなるまで（最長で `ExitTimeOut` + 2 秒）待つ。待たずに `restart` が別ビルドのブリッジを入れると、戻している途中でブリッジが止まり、ウィンドウが隅に残る。`bootstrap` は、`bootout` の直後にラベルがまだ使われているときのエラー 5 だけを、2 秒まで再試行する。

## plist の内容

- `ProgramArguments`: アプリバンドルの中のバイナリ（`~/Applications/MeguriWM.app/Contents/MacOS/meguriwm`）、`run`、追加の引数。バンドルより前に書いた plist は、書いたバイナリのパスのままで、`start`・`restart` はバンドルを作らずにそれを動かす（`install` で書き直すよう案内する）。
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

launchd から起動したプロセスは、自身が responsible process になる。アクセシビリティの許可は、ターミナルではなくエージェントに要る。MeguriWM は許可のダイアログを出さないので、一覧には自動では載らない。システム設定 > プライバシーとセキュリティ > アクセシビリティの「+」で追加する。

macOS 26 では、「+」で .app でない素のバイナリを追加しても、一覧に出てこない（トグルも出ない）。そのためエージェントは、自分用のアプリバンドル `~/Applications/MeguriWM.app` の中のコピーを動かす（[bundle.rs](../../crates/meguriwm/src/bundle.rs)）。

- `Info.plist` のバンドル ID はエージェントのラベルと同じ `com.heisannn.meguriwm`。`LSUIElement` で Dock のアイコンを出さない。
- バイナリは、`service` を実行した meguriwm（`current_exe`）をコピーする。コピーするのは `install`（エージェントがバンドルのバイナリで動いていなければ）、`start`（エージェントが動いていなければ）、`restart` である。ビルドし直したら `meguriwm service restart` で新しいビルドが動く。
- 動いているエージェントのバイナリは入れ替えない。`start` は、動いているエージェントに、そのバイナリのブリッジを注入する。注入に使うのは、plist ではなく launchd が読み込んだ定義のプログラム（`launchctl print` の `program`）である。動いている間に `install` で plist を書き直しても、別ビルドのブリッジでエージェントのブリッジを奪わない。
- 読み込み済みで止まっているエージェント（失敗して再起動を待っている `spawn scheduled` など）への `start` は、`restart` と同じく `bootout` してから入れ替えて `bootstrap` する。`kickstart` では、launchd が読み込んだ古い定義で起動し、入れ替えの途中で launchd が起動することもある。
- 新しいバンドルは、`~/Applications/.MeguriWM.app.staging-<pid>/` に作り、署名と `codesign --verify --strict` まで済ませてから、`renamex_np` の `RENAME_SWAP` で今のバンドルと入れ替える（無ければ rename）。古いバンドルはステージングのディレクトリごと消す。作るのや署名に失敗したら、今のバンドルはそのまま残る。`restart` は、エージェントを止める前に作るので、失敗してもエージェントは動き続ける。バイナリをその場で上書きしないのは、macOS が覚えている、そのファイルの署名と中身が合わなくなり、プロセスが SIGKILL されるためである。ステージングはプロセスごとに別なので、2 つの端末で同時に実行しても混ざらない。
- 署名は、ログインキーチェーンの自己署名証明書「MeguriWM Local Signing」で行う。信頼の設定は要らない（codesign も TCC も、信頼されていない証明書で動く）。指定要件が `identifier "com.heisannn.meguriwm" and certificate leaf = H"…"` になるので、中身が変わっても許可が残る。ad-hoc 署名の指定要件は cdhash なので、ビルドし直すたびに許可が無効になる。
- 証明書が無ければ、バンドルを作るとき（`install`・`start`・`restart`）に作る。システムの LibreSSL（`/usr/bin/openssl`）で鍵と証明書を作り、`security import -x -T /usr/bin/codesign` でログインキーチェーンに入れる。鍵は書き出せず、codesign は確認なしに使える。Homebrew の OpenSSL 3 は、`security import` が読めない形式の PKCS#12 を既定で書くので使わない。作業用のディレクトリは、ユーザー専用の一時ディレクトリ（`confstr(_CS_DARWIN_USER_TEMP_DIR)`。`/tmp` ではない）に `mkdtemp`（0700）で作り、終わったら消す。暗号化していない鍵は、PKCS#12 にしたらすぐ消す。
- 証明書を探すのと作るのは、同じ一時ディレクトリのロックファイルを `flock` して行う。2 つの端末で同時に実行しても、証明書は 1 つしかできない。
- 同じ名前の証明書が複数あれば、今のバンドルの指定要件の証明書を選ぶ（許可はそれに付いている）。無ければ最初のものを選び、許可が外れうると警告する。証明書はあるのに鍵が無いとき（`security find-certificate` では見つかり、`find-identity` では見つからない）は、作り足さずに、キーチェーンアクセスで消すよう案内する。
- 証明書を見つけられず、作れもしなかったときは、ad-hoc で署名し、ビルドし直すたびに許可が外れると警告する。`install` が出す、許可を追加する案内も、それに合わせる（証明書なら 1 回、ad-hoc ならビルドのたび）。

端末が無いときに許可が無ければ、`run` は追加するアプリバンドル（バンドルの外のバイナリならそのフルパス）を示して終わる。
