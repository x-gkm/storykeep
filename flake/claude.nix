{
  perSystem =
    { pkgs, ... }:
    {
      devshells.default = {
        nativeBuildInputs = [ pkgs.claude-code ];
      };
    };
}
