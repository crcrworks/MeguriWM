# MeguriWM

macOS（Apple Silicon）向けの Rust 製タイリングウィンドウマネージャ。

## 概要

- **パフォーマンス重視**: SkyLight などの macOS 非公開 API や Dock への注入を活用し、低遅延なウィンドウ操作・アニメーション・ボーダー描画・仮想ワークスペースなどを実現しています。
- **SIP 要件**: 現状は **SIP の完全無効化** が必須です。今後は SIP 有効な環境にも対応予定です。
- **対応バージョン**: **macOS 26.2 / 27.2.1** で開発・確認しています。非公開 API を多数利用しているため、他の macOS バージョンでは機能しない可能性があります。

## 前提条件

- Apple Silicon Mac / macOS 26.2 または 27.2.1
- SIP 完全無効化（`csrutil status` が `disabled`）およびカーネル引数 `-arm64e_preview_abi` の設定（設定後の再起動が必要）
- Xcode Command Line Tools（Cargo でインストールする場合は edition 2024 対応の Rust も必要）
- yabai / skhd などの他のウィンドウマネージャが稼働していないこと

`meguriwm doctor` で前提条件を満たしているか確認できます。

## インストール

### Nix Flakes

Apple Silicon Mac（`aarch64-darwin`）で利用できます。既定のパッケージは `meguriwm` です。

```sh
nix run github:heisannn/MeguriWM -- --help
nix profile add github:heisannn/MeguriWM
```

nix-darwin や Home Manager で管理する場合は、利用側の `flake.nix` に入力を追加します。

```nix
inputs.meguriwm.url = "github:heisannn/MeguriWM";
```

`outputs` で受け取った `inputs` を参照できるモジュールで、次のように指定します。Home Manager では `environment.systemPackages` を `home.packages` に置き換えてください。

```nix
{ pkgs, ... }:
{
  environment.systemPackages = [
    inputs.meguriwm.packages.${pkgs.stdenv.hostPlatform.system}.default
    # ステータスバーも使う場合
    # inputs.meguriwm.packages.${pkgs.stdenv.hostPlatform.system}.meguribar
  ];
}
```

Dock 用のネイティブコードはビルドする Mac の `/usr/bin/xcrun` と `/usr/bin/codesign` を使います。Nix のサンドボックスでこれらのツールへのアクセスが制限されている場合はビルドできません。

### Cargo

```sh
cargo install --path crates/meguriwm
```

### サービスの登録と起動

どちらの方法でも、インストール後にターミナルで実行します。

```sh
meguriwm service install
meguriwm service start
```

- `meguriwm service install` は `~/Applications/MeguriWM.app` と launchd エージェント（`~/Library/LaunchAgents/com.heisannn.meguriwm.plist`）を作成します。
- `meguriwm service start` は Dock ブリッジの注入（`sudo` のパスワード入力が必要）とサービスの起動を行います。ログイン後や Dock の再起動後も、ブリッジを再注入するため `meguriwm service start` を実行してください。

## プライバシーとセキュリティの設定

インストール後、macOS の **システム設定 > プライバシーとセキュリティ** から `~/Applications/MeguriWM.app` に権限を付与してください。

- **アクセシビリティ（必須）**: **アクセシビリティ** の「+」から `~/Applications/MeguriWM.app` を追加して有効化します。
  - ローカルの自己署名証明書で署名されるため、通常は再ビルドしても許可が維持されます。
  - ターミナルから `meguriwm run` 等を直接実行する場合は、実行元のターミナルアプリにも許可が必要です。
- **画面収録（任意・推奨）**: **画面収録とシステムオーディオ録音** に `~/Applications/MeguriWM.app` を追加すると、ウィンドウタイトルの取得やマウスリサイズ時の描画補完が有効になります（未許可でも動作します）。

## 設定と運用

- **設定ファイル**: `~/.config/meguriwm/meguriwm.lua`（Hyprland 互換の Lua 設定）。未作成時は組み込み設定で動作します。見本は [default.lua](crates/meguriwm/src/config/default.lua) を参照してください。
- **サービス操作**: `meguriwm service status` / `stop` / `restart` / `uninstall` が利用できます。再ビルド後は `meguriwm service restart` で反映されます。
- **ログ**: `~/Library/Logs/meguriwm/meguriwm.log`

## Agent Skill (`skills/meguriwm`)

コーディングエージェント向けに、MeguriWM の Lua 設定ファイル（`meguriwm.lua`）の作成・編集・デバッグ・検証（`meguriwm config check`）を支援するスキルを [skills/meguriwm](skills/meguriwm/SKILL.md) に同梱しています。`hl.config` のオプション、キーバインド、ルール、アニメーション、Hyprland 設定からの移植などに必要なリファレンスやテンプレートが含まれています。

配置先としては `~/.config/meguriwm/skills/meguriwm` を推奨します（コピーまたはシンボリックリンク）。お使いのエージェントの設定に合わせて参照してください。

## ドキュメント

- [サービス（launchd エージェント）](docs/development/service.md)
- [Lua の設定](docs/development/config.md)
- [タイル配置](docs/development/tiling.md)
- [仮想ワークスペース](docs/development/workspace.md)
- [アニメーション](docs/development/animation.md)
- [ボーダー](docs/development/border.md)
- [Dock 注入の構成・復旧手順](docs/development/dock-injection.md)
- [観測パイプライン](docs/development/observation.md)
- [yabai 由来部分のライセンスと出典](third_party/yabai/README.md)
