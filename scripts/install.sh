#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# Minimal first-use bridge. Release selection and host setup belong to release-source.py.
set -eu
umask 077
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH

fail() { printf '[FAILED] AChrix / %s\n' "$*" >&2; exit 1; }

confirm() {
    while :; do
        printf '%s [y/N] ' "$1"
        IFS= read -r answer || answer=
        case "$answer" in
            y|Y|[Yy][Ee][Ss]) return 0 ;;
            ''|n|N|[Nn][Oo]|:cancel|:back) printf 'Cancelled.\n'; exit 1 ;;
            *) printf 'Choose yes or no, or :cancel.\n' ;;
        esac
    done
}

ready() {
    python3 -I -c 'import sys, ssl; sys.exit(sys.version_info < (3, 11))' 2>/dev/null
}

prepare_python() {
    printf '\nAChrix / Python prerequisite\nPython 3.11+ with TLS support is required.\n'
    command -v apt-get >/dev/null || fail 'Install Python 3.11+ with TLS support and retry.'
    set -- install --no-install-recommends --no-remove python3
    if ! apt-get -s "$@"; then
        confirm 'APT simulation failed. Refresh package indexes and retry?'
        apt-get update || fail 'Could not refresh APT indexes. Check the repositories and retry.'
        apt-get -s "$@" || fail 'APT cannot prepare Python without removals. Check the package errors above.'
    fi
    confirm 'Apply the reviewed native package changes?'
    apt-get "$@" || fail 'Python installation stopped. Check APT output and retry.'
    ready || fail 'System python3 still needs Python 3.11+ with TLS support. Check the system interpreter before retrying.'
}

[ "$(id -u)" = 0 ] || fail 'Run as an authorized root operator.'
[ -t 0 ] && [ -t 1 ] || fail 'Open an interactive terminal to review installation.'
# A private child alone cannot protect its name in an unsafe parent.
[ -d /tmp ] && [ ! -L /tmp ] && [ "$(stat -c %u /tmp)" = 0 ] ||
    fail 'Expected a root-owned /tmp directory, not a symlink.'
mode=$(stat -c %a /tmp)
[ "$((0$mode & 0022))" -eq 0 ] || [ "$((0$mode & 01000))" -ne 0 ] ||
    fail 'Writable /tmp needs the sticky bit for protected staging.'
work=$(mktemp -d /tmp/achrix-launch.XXXXXXXX) || fail 'Cannot prepare temporary launcher directory.'
launcher=$work/release-source.py
cleanup() { rm -f "$launcher"; rmdir "$work"; }
trap cleanup EXIT
trap 'printf "\nCancelled. Check any approved APT changes before retrying.\n" >&2; exit 1' HUP INT TERM
url=https://raw.githubusercontent.com/AChWorks/achrix/main/scripts/release-source.py
if command -v curl >/dev/null; then
    curl -qfsSL --proto '=https' --proto-redir '=https' -o "$launcher" "$url"
elif command -v wget >/dev/null; then
    wget --no-config --https-only --max-redirect=0 -O "$launcher" "$url"
else
    fail 'Install curl or wget to download the official launcher.'
fi
[ -s "$launcher" ] || fail 'Empty launcher download. Check connectivity and retry.'
if ! ready; then
    prepare_python
fi
# Hand off this terminal and PID directly, with no staging pathname left
# to clean up on cancellation. Linux procfs exposes the already open file.
exec 3<"$launcher"
cleanup
trap - EXIT HUP INT TERM
exec python3 -I /proc/self/fd/3 install --channel development "$@"
