# Installing Rust and build tools

rustcomic needs Rust 1.89 or newer, a C compiler and `git`.

Arch Linux:

```bash
sudo pacman -S --needed rustup base-devel git
rustup default stable
```

Debian 13+ and Ubuntu 24.04+:

```bash
sudo apt update
sudo apt install rustup gcc libc6-dev git
rustup default stable
```

Fedora:

```bash
sudo dnf install rustup gcc git
rustup-init
source "$HOME/.cargo/env"
```

openSUSE:

```bash
sudo zypper install rustup gcc git
rustup default stable
```

Void Linux:

```bash
sudo xbps-install -S rustup gcc git
rustup-init
source "$HOME/.cargo/env"
```

Alpine Linux (with the `community` repository enabled, run as root):

```bash
apk add rustup build-base git
```

Then, as your user:

```bash
rustup-init
source "$HOME/.cargo/env"
```

Gentoo:

```bash
sudo emerge --ask --noreplace dev-lang/rust dev-vcs/git
```

NixOS (25.11 or newer) needs no system-wide install. Open a shell with the tools and run the [build commands](README.md#installation) inside it:

```bash
nix-shell -p cargo rustc gcc git
```

The built binary uses libraries from the Nix store. If it stops starting after `nix-collect-garbage`, build it again.

On older releases and other distros, install the C compiler and `git` with your package manager, then install Rust with [rustup](https://rustup.rs/).
