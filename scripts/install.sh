#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# Minimal first-use bridge. Release selection and host setup belong to release-source.py.
set -eu
umask 077
PATH=/usr/sbin:/usr/bin:/sbin:/bin
export PATH
term=${TERM:-dumb}
case "$term" in *[!A-Za-z0-9+._-]*) term=dumb ;; esac
accent='' plain=''
if [ -t 1 ] && [ "$term" != dumb ] && [ -z "${NO_COLOR+x}" ]; then
    accent=$(printf '\033[1;36m') plain=$(printf '\033[0m')
fi

fail() { printf '[FAILED] AChrix / %s\n' "$*" >&2; exit 1; }

confirm() {
    while :; do
        printf '%s [y/N] ' "$1"
        IFS= read -r answer || answer=
        case "$answer" in
            :details) if [ "${2:-}" = details ]; then apt_plan details; verbose=1; fi ;;
            y|Y|[Yy][Ee][Ss]) return 0 ;;
            ''|n|N|[Nn][Oo]|:cancel|:back) printf 'Cancelled.\n'; exit 1 ;;
            *) printf 'Choose yes or no, or :cancel.\n' ;;
        esac
    done
}

ready() {
    python3 -I -c 'import sys, ssl; sys.exit(sys.version_info < (3, 11))' 2>/dev/null
}

verbose=0
apt_run() {
    # Never inherit APT_CONFIG, debconf policy, or a caller's search path.
    set -- "$@" -q=1 -o APT::Get::Assume-Yes=false -o quiet::NoUpdate=true -o Dpkg::Use-Pty=false
    if [ "$1" = -s ]; then
        env -i PATH="$PATH" LC_ALL=C apt-get "$@" > "$work/plan" 2>&1
    elif [ "$verbose" = 0 ] && command -v perl >/dev/null; then
        # Debian perl-base can forward a prompt without waiting for a newline.
        # Keep stdin and stderr on the terminal, and fail if the child fails.
        # shellcheck disable=SC2016 # Perl variables belong to the child.
        env -i PATH="$PATH" LC_ALL=C TERM="$term" ${NO_COLOR+NO_COLOR=1} perl -e '
            use strict;
            $| = 1;
            my %planned;
            open(my $plan, "<", shift @ARGV) or exit 1;
            while (<$plan>) { $planned{$1} = 1 if /^Inst (\S+)/; }
            close($plan) or exit 1;
            open(my $apt, "-|", "apt-get", @ARGV) or exit 1;
            my ($block, $listing);
            while (1) {
                my $n = sysread($apt, $block, 65536);
                defined($n) or exit 1;
                last unless $n;
                for (split /(?<=\n)/, $block) {
                    if (/^(?:Suggested packages:|Recommended packages:|The following (?:additional|NEW) packages will be installed:)\r?\n\z/) {
                        $listing = /^The following/ ? 2 : 1;
                        next;
                    }
                    if ($listing && /^  [a-z0-9.+: |\-]+\r?\n\z/) {
                        next if $listing == 1;
                        my @extra = grep { !$planned{$_} } split;
                        print "APT added packages outside the review. Decline and retry: @extra\n" if @extra;
                        next;
                    }
                    $listing = 0;
                    next if /^\r?\n\z/;
                    next if /^(?:Reading package lists|Building dependency tree|Reading state information)\.\.\.\z/;
                    next if /\n\z/ && /^(?:Adding .diversion of \/lib|running python (?:post-)?rtupdate hooks for |Reading (?:package lists|state information)|Building dependency tree|Get:\d+ |Hit:\d+ |Selecting previously unselected package |Preparing to unpack |Unpacking |Setting up |Processing triggers for |\(Reading database )/;
                    print;
                }
            }
            close($apt) or exit 1;
        ' -- "$work/plan" "$@"
    else
        env -i PATH="$PATH" LC_ALL=C TERM="$term" ${NO_COLOR+NO_COLOR=1} apt-get "$@"
    fi
}

apt_plan() {
    installs=0 upgrades=0 removals=0
    planned=' '
    while read -r action name rest; do
        if [ "$action" = Inst ]; then planned="$planned$name "; fi
    done < "$work/plan"
    while read -r action name version rest; do
        case "$action" in
            Inst|Remv|Purg|Conf) ;;
            *) continue ;;
        esac
        case "$name" in ''|*[!a-zA-Z0-9.+:-]*) fail 'Unexpected APT package name. Check repository metadata.' ;; esac
        case "$action:$version" in
            Inst:\[*) label=upgrade; upgrades=$((upgrades + 1)) ;;
            Inst:*) label=install; installs=$((installs + 1)) ;;
            Conf:*)
                case "$planned" in *" $name "*) continue ;; esac
                label=configure
                if [ "$1" = summary ]; then printf 'APT will also configure previously unpacked package: %s\n' "$name"; fi ;;
            *) label=remove; removals=$((removals + 1)) ;;
        esac
        if [ "$1" = details ]; then
            case "$version" in
                \[*) new=${rest%% *} ;;
                *) new=$version ;;
            esac
            new=${new#\(}
            case "$new" in *[!A-Za-z0-9.+:~-]*) new= ;; esac
            printf '  %s %s %s\n' "$label" "$name" "$new"
        fi
    done < "$work/plan"
}

prepare_python() {
    printf '\n%sAChrix / Python prerequisite%s\nPython 3.11+ with TLS support is required. Checking python3 dependencies…\n' "$accent" "$plain"
    command -v apt-get >/dev/null || fail 'Install Python 3.11+ with TLS support and retry.'
    set -- install --no-install-recommends python3
    if ! apt_run -s "$@"; then
        confirm 'APT simulation failed. Refresh package indexes and retry?'
        printf 'Refreshing package indexes…\n'
        apt_run update || fail 'Could not refresh APT indexes. Check repositories, connectivity and locks.'
        apt_run -s "$@" || fail 'Cannot prepare python3. Check package sources and dpkg --audit before retrying.'
    fi
    apt_plan summary
    printf 'APT for python3: install %s, upgrade %s, remove %s.\n' "$installs" "$upgrades" "$removals"
    if [ "$removals" -ne 0 ]; then
        apt_plan details
        fail 'Resolve APT removals before retrying.'
    fi
    confirm 'Continue to APT? It may ask again. (:details for packages and full output)' details
    printf 'Starting native APT installation…\n'
    apt_run install --no-install-recommends --no-remove python3 ||
        fail 'Python installation declined or failed. Check APT sources, locks and dpkg --audit before retrying.'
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
cleanup() { rm -f "$launcher" "$work/plan"; rmdir "$work"; }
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
