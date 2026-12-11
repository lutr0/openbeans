#!/bin/sh
set -eu

fail() {
    printf 'openbeans installer: %s\n' "$*" >&2
    exit 1
}

download() {
    curl -q --proto '=https' --proto-redir '=https' --connect-timeout 10 -fsSL "$@"
}

checksum_for() {
    LC_ALL=C awk -v name="$1" '
        $2 == name || $2 == "*" name {
            if (NF != 2 || length($1) != 64 || $1 ~ /[^[:xdigit:]]/) invalid = 1
            hash = tolower($1)
            matches++
        }
        END {
            if (matches == 0) exit 2
            if (matches != 1 || invalid) exit 1
            print hash
        }
    ' "$tmp/SHA256SUMS.txt"
}

stage_binary() {
    binary=$1
    asset=$2
    expected=$3
    staged=$4
    archive=$tmp/$asset

    download -o "$archive" "$release/$asset" || fail "Could not download $asset."
    if [ "$hash_tool" = sha256sum ]; then
        actual=$(sha256sum < "$archive") || fail "Could not compute SHA-256 for $asset."
    else
        actual=$(shasum -a 256 < "$archive") || fail "Could not compute SHA-256 for $asset."
    fi
    [ "${actual%% *}" = "$expected" ] || fail "SHA-256 mismatch for $asset."

    members=$(LC_ALL=C tar -tzf "$archive") || fail "Could not read $asset."
    [ "$members" = "$binary" ] || fail "$asset must contain only the bare $binary executable."
    entry=$(LC_ALL=C tar -tvzf "$archive") || fail "Could not read $asset."
    case $entry in
        -*) ;;
        *) fail "$binary in $asset is not a regular file." ;;
    esac
    # Write only the expected member's bytes, never archive-controlled paths or modes.
    tar -xOzf "$archive" "$binary" > "$staged" || fail "Could not extract $binary."
    chmod 755 "$staged" || fail "Could not make $binary executable."
}

desktop=false
case $# in
    0) ;;
    1)
        case $1 in
            --desktop) desktop=true ;;
            -h|--help)
                printf '%s\n' 'Usage: sh install.sh [--desktop]' \
                    'OPENBEANS_VERSION selects a release tag; OPENBEANS_INSTALL_DIR sets the destination.'
                exit 0
                ;;
            *) fail "Unknown option: $1 (use --help)." ;;
        esac
        ;;
    *) fail 'Expected at most one option (use --help).' ;;
esac

os=$(uname -s)
arch=$(uname -m)
case "$os:$arch" in
    Linux:x86_64) target=x86_64-unknown-linux-gnu ;;
    Linux:aarch64|Linux:arm64) target=aarch64-unknown-linux-gnu ;;
    Darwin:x86_64) target=x86_64-apple-darwin ;;
    Darwin:aarch64|Darwin:arm64) target=aarch64-apple-darwin ;;
    *) fail "No installer archive for $os/$arch. See https://github.com/lutr0/openbeans/releases or build from source." ;;
esac

command -v curl >/dev/null 2>&1 || fail 'curl is required.'
if command -v sha256sum >/dev/null 2>&1; then
    hash_tool=sha256sum
elif command -v shasum >/dev/null 2>&1; then
    hash_tool=shasum
else
    fail 'Install sha256sum or shasum to verify downloads.'
fi

repo=lutr0/openbeans
tag=${OPENBEANS_VERSION:-}
if [ -z "$tag" ]; then
    metadata=$(download -H 'Accept: application/vnd.github+json' \
        "https://api.github.com/repos/$repo/releases/latest") || fail 'Could not find the latest stable release. Try again or set OPENBEANS_VERSION to an existing tag.'
    tag=$(printf '%s\n' "$metadata" | LC_ALL=C awk '
        {
            while (match($0, /"([^"\\]|\\.)*"|[{}]/)) {
                token = substr($0, RSTART, RLENGTH)
                $0 = substr($0, RSTART + RLENGTH)
                if (tag_value) {
                    if (token ~ /^"/) print substr(token, 2, length(token) - 2)
                    exit
                }
                if (token == "{") depth++
                if (token == "}") depth--
                if (depth == 1 && token == "\"tag_name\"" && $0 ~ /^[[:space:]]*:/) tag_value = 1
            }
        }
    ')
fi
case $tag in
    ''|*[!abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-]*)
        fail 'Release tag must be in vMAJOR.MINOR.PATCH format, optionally with a prerelease suffix.' ;;
esac
printf '%s\n' "$tag" | LC_ALL=C grep -Eq '^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$' ||
    fail 'Release tag must be in vMAJOR.MINOR.PATCH format, optionally with a prerelease suffix.'

install_dir=${OPENBEANS_INSTALL_DIR:-${HOME:+$HOME/.local/bin}}
[ -n "$install_dir" ] || fail 'Set HOME or OPENBEANS_INSTALL_DIR.'
case $install_dir in
    /*) ;;
    *) install_dir=$PWD/$install_dir ;;
esac

release=https://github.com/$repo/releases/download/$tag
cli_asset=openbeans-$tag-$target.tar.gz
desktop_asset=openbeans-desktop-$tag-$target.tar.gz
cli_stage=
desktop_stage=
tmp=$(mktemp -d "${TMPDIR:-/tmp}/openbeans.XXXXXXXX") || fail 'Could not create a download directory.'
cleanup() {
    rm -rf "$tmp"
    if [ -n "$cli_stage" ]; then rm -f "$cli_stage"; fi
    if [ -n "$desktop_stage" ]; then rm -f "$desktop_stage"; fi
}
trap cleanup 0
trap 'exit 1' HUP INT TERM

download -o "$tmp/SHA256SUMS.txt" "$release/SHA256SUMS.txt" || fail "Could not download SHA256SUMS.txt for $tag. Nothing was installed."
if cli_digest=$(checksum_for "$cli_asset"); then
    :
else
    case $? in
        2) fail "No prebuilt CLI for $target in $tag. From an OpenBeans checkout, run: cargo build --release -p openbeans-cli" ;;
        *) fail "Invalid SHA-256 entry for $cli_asset." ;;
    esac
fi
desktop_digest=
if [ "$desktop" = true ]; then
    if desktop_digest=$(checksum_for "$desktop_asset"); then
        :
    else
        case $? in
            2) printf 'No desktop archive for %s in %s; installing only the CLI. To build the desktop app: cargo build --release -p openbeans-desktop\n' "$target" "$tag" >&2 ;;
            *) fail "Invalid SHA-256 entry for $desktop_asset." ;;
        esac
    fi
fi

mkdir -p "$install_dir" || fail "Could not create $install_dir."
[ ! -d "$install_dir/openbeans" ] || fail "$install_dir/openbeans is a directory."
cli_stage=$(mktemp "$install_dir/.openbeans.XXXXXXXX") || fail 'Could not stage the CLI.'
stage_binary openbeans "$cli_asset" "$cli_digest" "$cli_stage"
if [ -n "$desktop_digest" ]; then
    [ ! -d "$install_dir/openbeans-desktop" ] || fail "$install_dir/openbeans-desktop is a directory."
    desktop_stage=$(mktemp "$install_dir/.openbeans-desktop.XXXXXXXX") || fail 'Could not stage the desktop app.'
    stage_binary openbeans-desktop "$desktop_asset" "$desktop_digest" "$desktop_stage"
fi

# Verify the CLI runs before replacing an existing installation.
version=$("$cli_stage" --version) || fail 'The verified CLI cannot run on this machine.'
[ "$version" = "openbeans ${tag#v}" ] || fail "Expected openbeans ${tag#v}; got $version."
mv -f "$cli_stage" "$install_dir/openbeans" || fail 'Could not replace the CLI.'
cli_stage=
printf 'Installed %s at %s/openbeans\n' "$version" "$install_dir"
if [ -n "$desktop_stage" ]; then
    mv -f "$desktop_stage" "$install_dir/openbeans-desktop" || fail 'Could not replace the desktop app.'
    desktop_stage=
    printf 'Installed openbeans-desktop at %s/openbeans-desktop\n' "$install_dir"
fi
case :${PATH:-}: in
    *":$install_dir:"*) ;;
    *) printf 'Add %s to your PATH to run OpenBeans by name.\n' "$install_dir" ;;
esac
