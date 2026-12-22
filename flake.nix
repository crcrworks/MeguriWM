{
  description = "MeguriWM and MeguriBar for Apple Silicon Macs";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      system = "aarch64-darwin";
      pkgs = nixpkgs.legacyPackages.${system};
      manifest = builtins.fromTOML (builtins.readFile ./Cargo.toml);

      # The Dock helpers require Apple's arm64e toolchain and the host SDK.
      xcrun = pkgs.writeShellScriptBin "xcrun" ''
        unset SDKROOT MACOSX_DEPLOYMENT_TARGET
        exec /usr/bin/xcrun "$@"
      '';

      buildPackage =
        pname:
        pkgs.rustPlatform.buildRustPackage {
          inherit pname;
          inherit (manifest.workspace.package) version;
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./crates
            ];
          };
          cargoLock.lockFile = ./Cargo.lock;
          cargoBuildFlags = [ "-p" pname ];
          nativeBuildInputs = pkgs.lib.optional (pname == "meguriwm") xcrun;

          # Integration tests require a logged-in macOS session.
          doCheck = false;

          meta = {
            mainProgram = pname;
            platforms = [ system ];
          };
        };
    in
    {
      packages.${system} = rec {
        default = meguriwm;
        meguriwm = buildPackage "meguriwm";
        meguribar = buildPackage "meguribar";
      };
    };
}
