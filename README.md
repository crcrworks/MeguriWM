# MeguriWM

macOS 26 / Apple silicon 向けの Rust 製ウィンドウマネージャ。現在は実機 PoC、Dock 内で動作するペイロードの注入・IPC 基盤、観測パイプライン（M1。M1.5 でウィンドウの発見・状態・種別を SkyLight に移行）、タイル配置（M2）、見た目だけを transform で動かすアニメーション（M3）、ウィンドウのボーダーと、仮想ワークスペースを実装している。

| クレート | 内容 |
|---|---|
| `crates/meguri-core` | macOS に依存しない状態モデル（`Event` → `World` → `Change`）、WindowServer の tags などによるウィンドウ分類、dwindle レイアウトとタイル配置の状態、アニメーションの曲線、ボーダーの色と形 |
| `crates/meguri-sys` | AX・SkyLight（in-process）・ディスプレイ・イベントタップ・フォーカスの FFI、自前で描くウィンドウ（ボーダー） |
| `crates/meguri-dock` | Dock 注入ヘルパー・ペイロード・IPC（ウィンドウの移動と transform を含む） |
| `crates/meguriwm` | CLI、観測スレッド、コアスレッド、配置、アニメーションのフレームの時計、ボーダーの描画スレッド、キー入力 |

## ビルドと実行

Rust（edition 2024 対応）と Xcode Command Line Tools / macOS 26 SDK が必要。Cargo のビルド時に `xcrun clang` で arm64e の注入ヘルパーと Objective-C dylib を作り、ad-hoc 署名して Rust バイナリに埋め込む。外部クレートは objc2 系のバインディング（`objc2`、`objc2-*`、`block2`）だけを使う。

```sh
cargo build
cargo run -- doctor
cargo run -- debug windows --redact
cargo run -- debug watch --redact
cargo run -- dock inject
cargo run -- dock status
cargo run --release -- run
cargo run -- run --manage <bundle-id> --redact
cargo run -- dock stop
```

通常ユーザーとして実行する。注入時だけヘルパーを `sudo` で昇格する。同じビルドが稼働中なら `dock inject` は既存接続を再利用する。

注入には SIP 完全無効と、再起動後のカーネルに `-arm64e_preview_abi` が必要。`doctor` は前提を確認する。MeguriWM はシステム設定を書き換えない。yabai / skhd など他の WM が稼働している場合は注入を拒否する。

`dock stop` は IPC とワーカースレッドを停止する。dylib 自体は Dock が終了するまで残る。Dock の再起動後は、`dock inject` を再実行すると新しい PID を取得して注入する。

`service install` / `start` / `stop` / `restart` / `uninstall` / `status` は、`run` をログインユーザーの launchd エージェントとして動かす。ログは `~/Library/Logs/meguriwm/meguriwm.log` に書く。launchd 下では sudo がパスワードを聞けないので、ログイン後と Dock の再起動後は、端末で `service start` を実行してブリッジを注入する（[サービス](docs/development/service.md)）。

`debug windows` / `debug watch` はアプリ・ウィンドウ・ディスプレイを観測して表示するだけで、ウィンドウを操作しない。実行するターミナルにアクセシビリティの許可が必要。タイトルの取得には画面収録の許可も要る（ない場合はタイトルなしで動く）。`--redact` はタイトルを文字数に置き換える。詳細は [観測パイプライン](docs/development/observation.md) を参照。

`run` は、通常のアプリ（Dock にアイコンのあるアプリ）すべてのウィンドウを、現在の Space でタイル配置する。`--exclude <bundle-id>` で指定したアプリは除く。`--manage <bundle-id>` を指定すると、そのアプリだけを配置する（開発と E2E 用）。位置は Dock ブリッジ経由で WindowServer が動かし、サイズはアプリごとの AX スレッドで変える。Dock にブリッジがなければ、`run` が先に注入する（`sudo` がパスワードを尋ねる）。別のビルドのブリッジが入っていれば、それを止めてこのビルドのものを入れる。ウィンドウは、Hyprland の既定値（800ms、曲線 `default`）のアニメーションで目標へ向かう。動くのは見た目（WindowServer の transform）だけで、実際の位置は最初に目標へ変わる。`--no-animations` で無効にできる。ウィンドウの周りには、Hyprland の既定値（1pt、フォーカスのあるウィンドウは白、ほかは灰色）のボーダーを描く。`--no-borders` で無効にできる（[ボーダー](docs/development/border.md)）。Space ごとに 10 個の仮想ワークスペースがあり、隠れたワークスペースのウィンドウは、ディスプレイの隅に 1pt だけ残して置いておく。終了のシグナル（SIGHUP・SIGINT・SIGTERM）を受けると、それらを戻してから終わる。ワークスペースの状態（各ウィンドウのワークスペース、木の形、浮動のウィンドウの戻り先など）は `~/.local/state/meguriwm/session` に保存し、起動し直したときに、まだ開いているウィンドウを元のワークスペースと位置に戻す（`--state <file>` で場所を変え、`--no-restore` で復元せずに始める。[仮想ワークスペース](docs/development/workspace.md)）。キーバインドは Option + h/j/k/l（フォーカス）、Option + Shift + h/j/k/l（入れ替え）、Option + Shift + Space（浮動化の切り替え）、Option + P（浮動のウィンドウのピン留めの切り替え。ピン留めしたウィンドウは、どのワークスペースにも付いてくる）、Option + - / =（ウィンドウを縮める / 広げる）、Option + 1〜0（ワークスペースの表示）、Option + Shift + 1〜0（ウィンドウをワークスペースへ移す）、Option + S（Hyprland と同じスペシャルワークスペース `magic` を、表示しているワークスペースの上に開く / 閉じる）、Option + Shift + S（ウィンドウを `magic` へ移す）で、配置の対象のアプリが前面にあるときだけ働く（`--exclude` で除いたアプリが前面のときは、キーをそのまま通す）。ポインタを動かすと、その下のウィンドウにフォーカスが移る（Hyprland の `input.follow_mouse` と同じ既定で、関係する設定のキーも同じ意味で効く）。Option + 左ボタンのドラッグで、ポインタの下のウィンドウを動かせる。持ち上げたウィンドウにはフォーカスを移して前面に出し、離した点で、タイルは木に戻り、浮動のウィンドウはそこに置く。Option + 右ボタンのドラッグで、ポインタの下のウィンドウのサイズを変えられる（どちらも、動かさずに離したクリックは、アプリへ返す）。Option + 左右のボタンのドラッグは、どのウィンドウの上でも MeguriWM が受け取るので、アプリ自身の Option + ドラッグ（Finder のコピーなど）は使えない。ドラッグの間と、離してアプリがリサイズし終えるまでは、ウィンドウのスクリーンショットを代役として重ねる。これには画面収録の許可が要る（ない場合は代役なしで動き、離した直後に 1 フレームだけ大きさのずれたウィンドウが見えることがある）。詳細は [タイル配置](docs/development/tiling.md) を参照。

ペイロードは、診断用の `HELLO` と `STOP` に加えて、移動してよいプロセスを登録する `MANAGE`、そのプロセスのウィンドウを動かす `MOVE`、移動と transform と重ね順の変更（持ち上げたウィンドウを前面に出す、ボーダーや代役をウィンドウのすぐ上に出す）を 1 つの transaction にする `UPDATE` を提供する。接続が閉じると、その接続が変えた transform を元に戻す。alpha はまだ本体に移植していない（[PoC 1](docs/research/probes/poc1/README.md)）。

## 検証

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

`cargo test` は専用の arm64e テストプロセスを使う。Dock への注入や sudo、ユーザーのウィンドウ操作は行わない。テストプロセスの実行には `-arm64e_preview_abi` が有効なカーネルが必要。WindowServer に接続するテスト（自前のウィンドウを作って捨てるものなど）があるので、ログインした GUI セッションで流す。

観測の E2E は `tools/fixture/build.sh` で作る fixture アプリを使い、`tools/fixture/e2e.py`（`--scenario basic|kinds`）で結果を照合する。fixture は自分のウィンドウだけを変化させる。手順は [observation.md](docs/development/observation.md#e2e-fixture) にある。タイル配置の E2E は `tools/fixture/tile_e2e.py` で、fixture のウィンドウだけを画面右下の矩形に配置して照合する（Dock ブリッジが必要。手順は [tiling.md](docs/development/tiling.md#e2e)）。native コードは `xcrun clang-format --dry-run --Werror` で確認する。

### 仮想ディスプレイで E2E を実行する

物理モニターを使わずに E2E を実行するには、ログイン済みでロックされていない macOS の GUI セッションで、テストコマンドを `with_virtual_display.py` に渡す。

```sh
cargo build
tools/fixture/build.sh
tools/fixture/with_virtual_display.py -- tools/fixture/e2e.py --scenario basic
tools/fixture/with_virtual_display.py -- tools/fixture/e2e.py --scenario kinds
tools/fixture/with_virtual_display.py -- tools/fixture/tile_e2e.py
```

ランナーはテスト中だけ `CGVirtualDisplay` で 1920×1080 の仮想ディスプレイを作り、macOS がミラーリングにした場合は解除して拡張ディスプレイにしてから、`MEGURIWM_TEST_DISPLAY_ID` で対象画面を渡す。fixture のウィンドウとタイル配置の検証範囲は、その ID の画面を使う。`close_e2e.py`、`shadow_e2e.py`、`opacity_e2e.py` も同じランナーで実行できる。普段使いの meguriwm（launchd エージェント）が動いていれば、仮想ディスプレイを作る前に `service stop` で止め、仮想ディスプレイを外した後にエージェントのバイナリで `service start` して戻す。ほかのウィンドウマネージャーが稼働している場合は、fixture を操作しない状態にしてから実行する。Dock ブリッジやアクセス権限は各 E2E の手順を参照。

- [プラットフォーム方針（SIP 無効前提・SkyLight 優先）](docs/design/platform-policy.md)
- [観測パイプラインの構成・検証結果](docs/development/observation.md)
- [タイル配置（M2）の構成・使い方・検証結果](docs/development/tiling.md)
- [アニメーション（M3）の構成・使い方・検証結果](docs/development/animation.md)
- [ボーダーの構成・使い方・検証結果](docs/development/border.md)
- [仮想ワークスペースの構成・使い方・検証結果](docs/development/workspace.md)
- [注入の構成・API・復旧手順](docs/development/dock-injection.md)
- [サービス（launchd エージェント）](docs/development/service.md)
- [SkyLight による観測の検証（M1.5）](docs/research/skylight-observation.md)
- [PoC 検証結果](docs/research/poc-results.md)
- [実現可能性調査](docs/research/hyprland-feasibility.md)
- [yabai 由来部分のライセンスと出典](third_party/yabai/README.md)
