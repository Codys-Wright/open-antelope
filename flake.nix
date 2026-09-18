{
  description = "antelope-galaxy32-linux dev shell";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, flake-utils, rust-overlay }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ rust-overlay.overlays.default ];
        };

        rustToolchain = pkgs.rust-bin.stable.latest.default.override {
          extensions = [ "rust-src" "rust-analyzer" "clippy" "rustfmt" ];
        };

        # tcpdump on macOS is provided by the OS at /usr/sbin/tcpdump and
        # needs BPF privileges; we still ship the nixpkgs version for Linux
        # and as a fallback on macOS.
        capturePkgs = with pkgs; [
          tcpdump
          wireshark-cli   # tshark
        ];

        commonPkgs = with pkgs; [
          rustToolchain
          pkg-config
          cargo-watch
          cargo-edit
          cargo-nextest
          git
          jq
          xxd
        ];
      in
      {
        devShells.default = pkgs.mkShell {
          name = "antelope-galaxy32-linux";

          packages = commonPkgs ++ capturePkgs;

          shellHook = ''
            echo "antelope-galaxy32-linux dev shell"
            echo "  rust:    $(rustc --version)"
            echo "  cargo:   $(cargo --version)"
            echo "  tcpdump: $(tcpdump --version 2>&1 | head -n1)"
            echo "  tshark:  $(tshark --version 2>&1 | head -n1)"
            echo
            echo "Quickstart:"
            echo "  cargo check"
            echo "  sudo ./tools/capture.sh -i en0 -d 30 -n idle-discovery"
            echo "  cargo run -p pcap-summary -- captures/<file>.pcap"
          '';
        };

        formatter = pkgs.nixpkgs-fmt;
      });
}
