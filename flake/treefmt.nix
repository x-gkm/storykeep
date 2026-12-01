{
  perSystem =
    { pkgs, ... }:
    {
      formatter = pkgs.nixfmt-tree;

      devshells.default.nativeBuildInputs = [ pkgs.nixfmt-tree ];
    };
}
