{
  description = "Pinned tools for the Linux 4.9 QEMU compatibility CI job";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { nixpkgs, ... }:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs { inherit system; };
      muslCc = pkgs.pkgsCross.musl64.stdenv.cc;
      staticBusybox = pkgs.pkgsStatic.busybox;
      alpineIso = pkgs.fetchurl {
        name = "alpine-vanilla-3.7.3-x86_64.iso";
        url = "https://dl-cdn.alpinelinux.org/alpine/v3.7/releases/x86_64/alpine-vanilla-3.7.3-x86_64.iso";
        sha256 = "098fa2b280be15da8ab829ca69e5aeaf8cf4c0107b50fe6fe1a8b6ff871bd13b";
      };
    in
    {
      devShells.${system}.qemu-kernel-4-9 = pkgs.mkShell {
        packages = [
          pkgs.qemu
          muslCc
          staticBusybox
          pkgs.cpio
          pkgs.gzip
          pkgs.p7zip
          pkgs.file
          pkgs.jq
          pkgs.coreutils
          pkgs.findutils
          pkgs.gnugrep
        ];

        ALPINE_ISO = "${alpineIso}";
        BUSYBOX = "${staticBusybox}/bin/busybox";
        CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER = "${muslCc}/bin/${muslCc.targetPrefix}gcc";
      };
    };
}
