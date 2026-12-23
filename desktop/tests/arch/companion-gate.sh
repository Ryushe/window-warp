#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
source "$root/packaging/arch/kwin-companion-manager"
temporary=$(mktemp -d "${TMPDIR:-/tmp}/window-warp-gate-test.XXXXXX")
trap 'rm -rf -- "$temporary"' EXIT
mkdir -p "$temporary/run" "$temporary/proc" "$temporary/bin"
module="$temporary/companion.so"
link="$temporary/run/companion.so"
marker="$temporary/run/updating"
printf 'owned test module\n' > "$module"
printf 'installed KWin\n' > "$temporary/bin/kwin_wayland"

active() { [[ -L "$link" && $(/usr/bin/readlink -- "$link") == "$module" ]]; }
inactive() { [[ ! -e "$link" && ! -L "$link" ]]; }
reconcile() { warp_reconcile "$link" "$module" "$1" "$2" "$temporary/proc" "$temporary/bin" "$marker" >/dev/null; }

reconcile 6.5.5-3 6.5.5-3
active || { echo 'matching package did not activate' >&2; exit 1; }
reconcile 6.5.5-3 6.8.2-2
inactive || { echo 'outdated companion remained active' >&2; exit 1; }
reconcile 6.5.5-3 ''
inactive || { echo 'unknown package version was accepted' >&2; exit 1; }
mkdir "$marker"
reconcile 6.5.5-3 6.5.5-3
inactive || { echo 'transaction marker did not block activation' >&2; exit 1; }
rmdir "$marker"

mkdir "$temporary/proc/1"
printf 'kwin_wayland\n' > "$temporary/proc/1/comm"
ln -s "$temporary/bin/kwin_wayland" "$temporary/proc/1/exe"
reconcile 6.5.5-3 6.5.5-3
active || { echo 'current compositor was not accepted' >&2; exit 1; }
rm "$temporary/proc/1/exe"
printf 'old compositor\n' > "$temporary/old-kwin"
ln -s "$temporary/old-kwin" "$temporary/proc/1/exe"
reconcile 6.5.5-3 6.5.5-3
inactive || { echo 'old running compositor was accepted' >&2; exit 1; }
rm -rf "$temporary/proc/1"
reconcile 6.5.5-3 6.5.5-3
active || { echo 'activation did not recover after compositor exit' >&2; exit 1; }

rm "$module"
reconcile 6.5.5-3 6.5.5-3
inactive || { echo 'missing module remained active' >&2; exit 1; }
printf 'owned test module\n' > "$module"
ln -s "$temporary/other-module" "$link"
if reconcile 6.5.5-3 6.5.5-3 2>/dev/null; then
    echo 'an unrelated companion link was replaced' >&2; exit 1
fi
[[ $(/usr/bin/readlink -- "$link") == "$temporary/other-module" ]] || exit 1
rm "$link"
printf 'unmanaged\n' > "$link"
if reconcile 6.5.5-3 6.5.5-3 2>/dev/null; then
    echo 'an unrelated companion file was replaced' >&2; exit 1
fi
[[ $(cat "$link") == unmanaged ]] || exit 1
pacman() { printf 'kwin %s\n' "$test_kwin_version"; }
test_kwin_version=6.5.5-3
source "$root/packaging/arch/PKGBUILD"
ensure_kwin_sdk
test_kwin_version=6.8.2-2
if ensure_kwin_sdk 2>/dev/null; then
    echo 'a changed KWin SDK was accepted during the build' >&2; exit 1
fi
printf '%s\n' 'Companion gate: matching, upgrade, cancellation, live-session and ownership checks passed.'
