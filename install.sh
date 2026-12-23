#!/bin/sh
# Install dispatch-core from its GitHub release, on macOS or Linux (x86_64 or
# arm64), into ~/.local/bin without sudo:
#
#   curl -fsSL https://raw.githubusercontent.com/Riffle-Works/dispatch-core/main/install.sh | sh
#
# The archive's SHA-256 is checked against the release's checksum file before
# anything is installed. Afterwards `dispatch-core update` keeps it current.
#
# Environment:
#   DISPATCH_VERSION          a release tag such as v0.2.0 (default: the latest)
#   DISPATCH_INSTALL_BIN      where the program goes (default ~/.local/bin/dispatch-core)
#   DISPATCH_INSTALL_TARBALL  install this local archive instead of downloading;
#                             its checksum file must sit beside it as <archive>.sha256

set -eu

REPO="Riffle-Works/dispatch-core"

say() { printf '%s\n' "$*"; }
fail() {
    printf 'install: %s\n' "$*" >&2
    exit 1
}

target() {
    case "$(uname -s)" in
    Darwin) os="apple-darwin" ;;
    Linux) os="unknown-linux-gnu" ;;
    *) fail "this script is for macOS and Linux; on Windows use install.ps1" ;;
    esac
    case "$(uname -m)" in
    x86_64 | amd64) arch="x86_64" ;;
    arm64 | aarch64) arch="aarch64" ;;
    *) fail "no build for $(uname -m)" ;;
    esac
    printf '%s-%s' "$arch" "$os"
}

download() { # url file
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL -o "$2" "$1" || fail "could not download $1"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$2" "$1" || fail "could not download $1"
    else
        fail "needs curl or wget"
    fi
}

latest_tag() {
    # The latest release's page redirects to .../releases/tag/<tag>.
    url="https://github.com/$REPO/releases/latest"
    if command -v curl >/dev/null 2>&1; then
        final=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$url") || fail "could not reach $url"
    else
        final=$(wget -q -S --spider "$url" 2>&1 | sed -n 's/^ *[Ll]ocation: *//p' | tail -n 1)
    fi
    tag=${final##*/}
    case "$tag" in
    v*) printf '%s' "$tag" ;;
    *) fail "found no release at $url" ;;
    esac
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d ' ' -f 1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d ' ' -f 1
    else
        fail "needs sha256sum or shasum to check the download"
    fi
}

main() {
    bin=${DISPATCH_INSTALL_BIN:-"$HOME/.local/bin/dispatch-core"}
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT INT TERM

    if [ -n "${DISPATCH_INSTALL_TARBALL:-}" ]; then
        archive=$DISPATCH_INSTALL_TARBALL
        [ -f "$archive" ] || fail "no archive at $archive"
        [ -f "$archive.sha256" ] || fail "no checksum file at $archive.sha256"
        cp "$archive.sha256" "$work/sum"
    else
        tag=${DISPATCH_VERSION:-$(latest_tag)}
        name="dispatch-core-$tag-$(target).tar.gz"
        base="https://github.com/$REPO/releases/download/$tag"
        say "Downloading $name"
        archive="$work/$name"
        download "$base/$name" "$archive"
        download "$base/$name.sha256" "$work/sum"
    fi

    expected=$(cut -d ' ' -f 1 <"$work/sum" | head -n 1 | tr 'A-F' 'a-f')
    actual=$(sha256 "$archive")
    [ "$actual" = "$expected" ] || fail "checksum mismatch: got $actual, the release says $expected; nothing installed"

    mkdir "$work/x"
    tar -xzf "$archive" -C "$work/x" || fail "could not unpack $archive"
    found=$(find "$work/x" -type f -name dispatch-core | head -n 1)
    [ -n "$found" ] || fail "the archive holds no dispatch-core"

    dir=$(dirname "$bin")
    mkdir -p "$dir"
    cp "$found" "$bin.new.$$"
    chmod 755 "$bin.new.$$"
    mv -f "$bin.new.$$" "$bin"
    say "Installed $("$bin" --version) at $bin"

    case ":$PATH:" in
    *":$dir:"*) ;;
    *)
        say ""
        say "$dir is not on your PATH. Add it, for example:"
        say "  echo 'export PATH=\"$dir:\$PATH\"' >> ~/.profile   # or ~/.zshrc, ~/.bashrc"
        ;;
    esac
}

main "$@"
