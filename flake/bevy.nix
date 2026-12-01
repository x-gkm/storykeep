{
  perSystem =
    { pkgs, lib, ... }:
    with pkgs;
    let
      libs = [
        vulkan-loader
        libx11
        libxi
        libxcursor
        libxkbcommon
        wayland
      ];

      linux-deps = [
        alsa-lib
        vulkan-tools
        libudev-zero
        libxrandr
      ]
      ++ libs;

      deps = [
        pkg-config
      ]
      ++ lib.optionals stdenv.hostPlatform.isLinux linux-deps;
    in
    {
      devshells.default = {
        nativeBuildInputs = deps;
        env = {
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath libs;
        };
      };
    };
}
