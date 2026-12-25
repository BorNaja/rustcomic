#!/bin/sh
# Copy the newest code from GitHub over this folder.
set -eu

main() {
    dir=$(cd "$(dirname "$0")" && pwd)
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    git clone --quiet --depth 1 https://github.com/BorNaja/RustComic "$tmp/repo"
    # Copying it would replace this folder's own history, if it has one
    rm -rf "$tmp/repo/.git"

    changed=$(cd "$tmp/repo" && find . -type f | sort | while IFS= read -r file; do
        cmp -s "$file" "$dir/$file" || printf '  %s\n' "${file#./}"
    done)
    if [ -z "$changed" ]; then
        echo "Already up to date."
        return
    fi
    printf 'GitHub differs from this folder in:\n%s\n' "$changed"
    printf 'Overwrite these with the GitHub copies, even if yours are newer? [y/N] '
    read -r answer
    case $answer in
        [Yy]*) ;;
        *) echo "Nothing changed."; return ;;
    esac

    backup="$dir-backup-$(date +%Y%m%d-%H%M%S).tar.gz"
    tar -czf "$backup" -C "$dir" --exclude=./target .
    cp -a "$tmp/repo/." "$dir/"
    echo "Updated. The folder as it was is in $backup"
    echo "Run ./install.sh to rebuild."
}

# One line after a function: the shell has read it all before this file is overwritten
main "$@"; exit
