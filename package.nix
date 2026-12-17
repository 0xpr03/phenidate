{
  lib,
  rustPlatform,
  apple-sdk_26,
}:
rustPlatform.buildRustPackage {
  pname = "phenidate";
  version = "0.1.0";

  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./crates
    ];
  };

  cargoLock.lockFile = ./Cargo.lock;

  # Core Audio process taps need the macOS 14.2+ SDK.
  buildInputs = [ apple-sdk_26 ];

  cargoBuildFlags = [
    "-p"
    "phenidated"
    "-p"
    "phenidate-settings"
  ];
  # gpui_platform_apple's build script finds gpui as a `../gpui` sibling and
  # otherwise runs `cargo metadata`, which cannot work offline. Vendored crates
  # are named with their version.
  preBuild = ''
    vendor="$NIX_BUILD_TOP/$(stripHash "$cargoDeps")"
    chmod u+w "$vendor"
    ln -s gpui-0.3.0 "$vendor/gpui"
  '';

  cargoTestFlags = [ "--workspace" ];

  meta = {
    description = "Music-analytics dashboard as a macOS desktop background";
    homepage = "https://github.com/0xpr03/phenidate";
    license = lib.licenses.asl20;
    mainProgram = "phenidated";
    platforms = [ "aarch64-darwin" ];
  };
}
