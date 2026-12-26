# Installing rustcomic

Unpack a [prebuilt binary](#prebuilt-binaries), or build it with [Cargo](#install-with-cargo) or [from source](#build-from-source). Building needs [Rust and build tools](#rust-and-build-tools).

## Prebuilt binaries

Each [release](https://github.com/BorNaja/RustComic/releases) has an archive for Linux (x86_64 and aarch64, statically linked) and macOS (Apple silicon and Intel), with checksums in `SHA256SUMS.txt`. Unpack the one for your system and run `./rustcomic`.

| System | Archive ends in |
|--------|-----------------|
| Linux x86_64 | `x86_64-unknown-linux-musl.tar.gz` |
| Linux aarch64 | `aarch64-unknown-linux-musl.tar.gz` |
| macOS, Apple silicon | `aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `x86_64-apple-darwin.tar.gz` |

The macOS binaries are not signed, so Gatekeeper blocks a downloaded one. To allow it:

```bash
xattr -d com.apple.quarantine ./rustcomic
```

## Install with Cargo

Let Cargo fetch and build it, without a menu entry. This needs the [tools below](#rust-and-build-tools).

```bash
cargo install --git https://github.com/BorNaja/RustComic
```

This puts `rustcomic` in `~/.cargo/bin`. Run it again to update, and `cargo uninstall rustcomic` to remove it.

## Build from source

This needs the [tools below](#rust-and-build-tools) too.

```bash
git clone https://github.com/BorNaja/RustComic
cd RustComic
./install.sh
```

`install.sh` builds the release binary, copies it to `~/.local/bin/rustcomic` and adds a menu entry.

`./uninstall.sh` removes both and keeps your comics, settings and cache.

`./update.sh` clones the newest code from GitHub and copies it over the folder; it lists what differs, asks first and saves the old folder as `RustComic-backup-<time>.tar.gz` beside it.

## Rust and build tools

rustcomic needs Rust 1.91 or newer, a C compiler and `git`.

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

NixOS (25.11 or newer) needs no system-wide install. Open a shell with the tools and run the [build commands](#build-from-source) inside it:

```bash
nix-shell -p cargo rustc gcc git
```

The built binary uses libraries from the Nix store. If it stops starting after `nix-collect-garbage`, build it again.

On older releases and other distros, install the C compiler and `git` with your package manager, then install Rust with [rustup](https://rustup.rs/).

## Optional tools

`rustcomic` runs without these. Each is needed only for the feature beside it:

| Tool | Used for |
|------|----------|
| `unrar`, `7z` or `bsdtar` | Repacking `.cbr` as `.cbz`, with **Convert .cbr → .cbz** in [Options](CONFIGURATION.md#options-screen). The first one found at startup is used |
| `rsync` | Sending downloads to a server, NAS or other directory; see [Rsync](CONFIGURATION.md#rsync) |
| `notify-send` (from `libnotify`) | Desktop notifications on Linux; see [Notifications](CONFIGURATION.md#notifications). Without it, the terminal is used |
