#!/bin/sh
# Remove what install.sh added. Comics, settings and the cache stay.
set -eu
rm -f "$HOME/.local/bin/rustcomic" \
    "${XDG_DATA_HOME:-$HOME/.local/share}/applications/rustcomic.desktop"
echo "Removed rustcomic. Kept your comics, ${XDG_CONFIG_HOME:-$HOME/.config}/rustcomic and ${XDG_CACHE_HOME:-$HOME/.cache}/rustcomic."
