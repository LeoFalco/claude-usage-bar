#!/usr/bin/env bash
# Installs the latest Claude Usage Bar release and opens it: into /Applications on macOS,
# into ~/.local/bin on Linux (x86_64).
# Usage: curl -fsSL https://raw.githubusercontent.com/LeoFalco/claude-usage-bar/main/install.sh | bash
set -euo pipefail

BASE=https://github.com/LeoFalco/claude-usage-bar/releases/latest/download
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

case "$(uname -s)" in
Darwin)
    APP="/Applications/Claude Usage Bar.app"
    echo "Downloading $BASE/ClaudeUsageBar-macos.zip"
    curl -fsSL "$BASE/ClaudeUsageBar-macos.zip" -o "$TMP/app.zip"
    ditto -x -k "$TMP/app.zip" "$TMP"
    pkill -x ClaudeUsageBar 2>/dev/null || true
    rm -rf "$APP" /Applications/ClaudeUsageBar.app  # second path: the old name, without spaces
    mv "$TMP/Claude Usage Bar.app" "$APP"
    # The app is not notarized.
    xattr -dr com.apple.quarantine "$APP" 2>/dev/null || true
    open "$APP"
    echo "Installed $APP. Look for ✳︎ in the menu bar."
    ;;
Linux)
    [ "$(uname -m)" = x86_64 ] || { echo "Only x86_64 has a Linux build for now." >&2; exit 1; }
    BIN="$HOME/.local/bin/claude-usage-bar"
    echo "Downloading $BASE/ClaudeUsageBar-linux-x86_64.AppImage"
    curl -fsSL "$BASE/ClaudeUsageBar-linux-x86_64.AppImage" -o "$TMP/app"
    pkill -f "$BIN" 2>/dev/null || true
    mkdir -p "$(dirname "$BIN")"
    install -m 755 "$TMP/app" "$BIN"
    nohup "$BIN" >/dev/null 2>&1 &
    echo "Installed $BIN. Look for the usage number in the system tray."
    echo "On GNOME the tray needs the AppIndicator extension (Ubuntu ships it)."
    ;;
*)
    echo "Use install.ps1 on Windows." >&2
    exit 1
    ;;
esac
