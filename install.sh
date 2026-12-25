#!/bin/sh
# Build rustcomic and install it for this user, with a menu entry.
set -eu
cd "$(dirname "$0")"

cargo build --release

bin="$HOME/.local/bin/rustcomic"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
install -Dm755 "${CARGO_TARGET_DIR:-target}/release/rustcomic" "$bin"
mkdir -p "$apps"
cat > "$apps/rustcomic.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=rustcomic
Comment=Search and download comics from getcomics.org
Exec="$bin"
Terminal=true
Categories=Network;
EOF
echo "Installed $bin and a menu entry."
