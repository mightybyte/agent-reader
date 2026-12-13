{ pkgs, lib, ... }:

# A NixOS module: the file-level argument set, a `let` block, and a `config`
# attribute whose value is a `mkIf`. The derivation below carries the shape that
# breaks a naive scanner: an `installPhase` written as a `''…''` string whose
# contents are shell, where every `#` is string content rather than a comment.
let
  cfg = config.services.agr;
  # `import ./default.nix` is the include shape the issue names, so the fixture
  # carries one: a real module composes its package out of its own files.
  packageSrc = import ./default.nix;
  inherit (lib) mkIf mkOption types;

  agrPackage = pkgs.stdenv.mkDerivation {
    pname = "agr";
    version = "0.1.0";
    src = packageSrc;

    installPhase = ''
      runHook preInstall
      # Sentinel read by Seal.Gateway.Embedded.distManifest: identifies
      # which UI build is baked into a binary. Do not reorder these.
      install -Dm755 target/release/agr $out/bin/agr
      ( cd $out && find . -type f -print0 | xargs -0 sha256sum > .seal-manifest )
      # The ''${CARGO_HOME} below is an escaped interpolation, so it is text.
      echo "built with ''${CARGO_HOME}" > $out/share/build-stamp
      # Three quotes in a row are an escaped quote, not a terminator.
      echo 'three: ''' > $out/share/quotes
      runHook postInstall
    '';
  };
in
{
  options.services.agr = {
    enable = mkOption {
      type = types.bool;
      default = false;
      description = "Whether to enable the agr service.";
    };

    package = mkOption {
      type = types.package;
      default = agrPackage;
    };
  };

  config = mkIf cfg.enable {
    environment.systemPackages = [ cfg.package ];
    systemd.services.agr = {
      wantedBy = [ "multi-user.target" ];
      serviceConfig.ExecStart = "${cfg.package}/bin/agr --serve";
    };
  };
}
