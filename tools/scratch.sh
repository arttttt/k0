#!/bin/bash
# Run a command in a temporary copy of the sources and delete the copy afterwards.
# tools/scratch.sh [--keep PATH]... COMMAND [ARGUMENT]...
# --keep saves a file or directory of the copy in out/kept, even if the command fails.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD keep=()
while [[ ${1-} == --keep ]]; do
    [[ -n ${2-} ]] || { echo "Pass a path after --keep" >&2; exit 2; }
    keep+=("$2")
    shift 2
done
(( $# )) || { sed -n '2,4s/^# //p' "$0" >&2; exit 2; }
tmp=${TMPDIR:-/tmp}
# A killed run cannot clean up after itself.
find "$tmp" -maxdepth 1 -type d -name 'k0-scratch.*' -user "$(id -u)" -mtime +0 -exec rm -rf {} + 2>/dev/null || true
copy=$(mktemp -d "${tmp%/}/k0-scratch.XXXXXXXX")
trap 'rm -rf "$copy"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP
# Take the working tree, including new and changed files.
git ls-files -coz --exclude-standard | while IFS= read -r -d '' file; do
    if [[ -e $file || -L $file ]]; then printf '%s\0' "$file"; fi
done | tar --null -T - -cf - | tar -xf - -C "$copy"
mkdir "$copy/out"
[[ ! -f out/.config ]] || cp out/.config "$copy/out/"
for tool in cargo-home rustup; do
    [[ ! -d out/$tool ]] || ln -s "$root/out/$tool" "$copy/out/$tool"
done
status=0
(cd "$copy" && exec "$@") || status=$?
for path in ${keep[@]+"${keep[@]}"}; do
    if [[ -e $copy/$path ]]; then
        dest=out/kept/$(basename "$path")
        mkdir -p out/kept
        rm -rf "$dest"
        cp -R "$copy/$path" "$dest"
        echo "Kept $dest" >&2
    else
        echo "Nothing to keep at $path" >&2
        (( status )) || status=1
    fi
done
exit "$status"
