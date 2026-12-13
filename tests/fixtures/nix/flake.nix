{
  description = "agr — summarize structured files into navigable items";

  # Nix has no column-0 declaration at all: the whole file is one expression and
  # every attribute is indented inside it. This fixture is shaped like a real
  # project flake — a `nixConfig` block, dotted `inputs.*`, an `outputs` function
  # whose value is a `let` producing an attrset, and a per-system body.
  nixConfig = {
    extra-substituters = [
      "https://cache.iog.io"
      "https://agr.cachix.org"
    ];
    extra-trusted-public-keys = [
      "agr-cache-1:AAAA"
    ];
  };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    crane = {
      url = "github:ipetkov/crane";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, flake-utils, crane }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs { inherit system; };
        inherit (pkgs) lib;
        version = "0.1.0";
        craneLib = crane.lib.${system};
        agr = craneLib.buildPackage {
          pname = "agr";
          inherit version;
          src = ./.;
        };
      in
      {
        packages.default = agr;
        packages.agr = agr;

        devShells.default = pkgs.mkShell {
          buildInputs = with pkgs; [
            cargo
            rustc
            rust-analyzer
          ];
          RUST_BACKTRACE = "1";
        };

        checks = {
          unit = agr;
        };
      });
}
