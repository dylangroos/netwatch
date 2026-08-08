#!/bin/sh
# netwatch installer (macOS)
#
#   curl -fsSL https://raw.githubusercontent.com/dylangroos/netwatch/main/install.sh | sh
#
# Set NETWATCH_BIN_DIR to install somewhere other than ~/.local/bin.

set -eu

REPO="dylangroos/netwatch"
BIN_DIR="${NETWATCH_BIN_DIR:-$HOME/.local/bin}"

os="$(uname -s)"
arch="$(uname -m)"

if [ "$os" != "Darwin" ]; then
    echo "This installer is for macOS. On Windows use install.ps1:" >&2
    echo "  irm https://raw.githubusercontent.com/$REPO/main/install.ps1 | iex" >&2
    exit 1
fi

case "$arch" in
    arm64 | aarch64) target="aarch64-apple-darwin" ;;
    x86_64)          target="x86_64-apple-darwin" ;;
    *) echo "Unsupported architecture: $arch" >&2; exit 1 ;;
esac

asset="netwatch-$target"
url="https://github.com/$REPO/releases/latest/download/$asset"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT INT TERM

echo "Downloading $asset ..."
if ! curl -fsSL "$url" -o "$tmp/netwatch"; then
    echo "Download failed. Is there a published release yet?" >&2
    echo "  https://github.com/$REPO/releases" >&2
    exit 1
fi

chmod +x "$tmp/netwatch"

# Gatekeeper quarantines anything downloaded from the internet. Without this,
# macOS refuses to launch the binary and the error it shows does not explain
# why. These builds are unsigned - we are not paying Apple $99 for a strip chart.
xattr -d com.apple.quarantine "$tmp/netwatch" 2>/dev/null || true

mkdir -p "$BIN_DIR"
mv "$tmp/netwatch" "$BIN_DIR/netwatch"

echo "Installed to $BIN_DIR/netwatch"

case ":$PATH:" in
    *":$BIN_DIR:"*) echo "Run: netwatch" ;;
    *)
        echo
        echo "$BIN_DIR is not on your PATH. Either run it directly:"
        echo "  $BIN_DIR/netwatch"
        echo "or add it to your shell profile:"
        echo "  echo 'export PATH=\"\$PATH:$BIN_DIR\"' >> ~/.zshrc"
        ;;
esac
