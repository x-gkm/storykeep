# `build-release`: one self-contained server binary that also serves the client
# (built with trunk, embedded by the server's `bundle` feature). Postgres and the S3
# store stay external; configure them with the usual env vars.
{
  perSystem =
    { pkgs, ... }:
    {
      devshells.default.packages = [
        (pkgs.writeShellApplication {
          name = "build-release";
          runtimeInputs = [ pkgs.git ];
          text = ''
            root=$(git rev-parse --show-toplevel)
            (cd "$root/crates/client" && trunk build --release)
            (cd "$root" && SQLX_OFFLINE=true cargo build --release -p storykeep-server --features bundle)
            echo "built $root/target/release/storykeep-server"
          '';
        })
      ];
    };
}
