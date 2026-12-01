{ inputs, ... }:
{
  perSystem =
    { pkgs, lib, ... }:
    let
      rust-toolchain = pkgs.rust-bin.selectLatestNightlyWith (
        toolchain:
        toolchain.default.override {
          extensions = [
            "rust-src"
            "rust-analyzer"
          ];
          targets = [ "wasm32-unknown-unknown" ];
        }
      );
    in
    {
      nixpkgs.overlays = [ inputs.rust-overlay.overlays.default ];

      devshells.default = {
        nativeBuildInputs = [ rust-toolchain ];
        env = {
          RUST_SRC_PATH = "${rust-toolchain}/lib/rustlib/src/rust/library";
        };
      };
    };

  flake-file.inputs.rust-overlay = {
    url = "github:oxalica/rust-overlay";
    inputs.nixpkgs.follows = "nixpkgs";
  };
}
