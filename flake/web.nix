# Tooling for building the browser-only Bevy client.
{
  perSystem =
    { pkgs, ... }:
    {
      devshells.default.nativeBuildInputs = [
        pkgs.trunk
        # Must match the `wasm-bindgen` crate version pinned in crates/client/Cargo.toml.
        pkgs.wasm-bindgen-cli
        pkgs.binaryen
        # Compresses release builds (`crates/client/Trunk.toml`).
        pkgs.brotli
      ];
    };
}
