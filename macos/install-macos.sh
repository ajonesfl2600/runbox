#!/usr/bin/env bash
# Install the macOS runbox client for the current user. No sudo, and
# safe to run again. Builds runbox-mac natively (run this ON the Mac), puts the binary
# in ~/.local/bin, and installs a LaunchAgent so it starts at login and survives wake.
#
#   ./install-macos.sh
#
# The workstation host it answers to is set in
# ~/Library/Application Support/runbox/config.toml (see README "macOS client").
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(dirname "$HERE")
cd "$ROOT"

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "install-macos.sh must run on the Mac (this is $(uname -s))." >&2
    exit 1
fi

APP_ID=io.github.ajonesfl2600.runbox-mac
BIN_DIR="$HOME/.local/bin"
BIN="$BIN_DIR/runbox-mac"
AGENT_DIR="$HOME/Library/LaunchAgents"
PLIST="$AGENT_DIR/$APP_ID.plist"

echo "Building runbox-mac (release)…"
cargo build --release -p runbox-mac

mkdir -p "$BIN_DIR" "$AGENT_DIR"
install -m 0755 "$ROOT/target/release/runbox-mac" "$BIN"

# A config with the default host, only if there isn't one yet.
CFG_DIR="$HOME/Library/Application Support/runbox"
mkdir -p "$CFG_DIR"
if [[ ! -f "$CFG_DIR/config.toml" ]]; then
    cat > "$CFG_DIR/config.toml" <<'TOML'
# The workstation to answer runbox requests from. Tailscale name or ssh alias.
host = "devdesktop.tail472a26.ts.net"
user = "ajones"
poll_secs = 2
retry_secs = 10
TOML
    echo "Wrote a default config: $CFG_DIR/config.toml"
fi

# Unload a previous agent so an upgrade doesn't leave two running.
launchctl unload "$PLIST" 2>/dev/null || true
cat > "$PLIST" <<PLIST_EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>$APP_ID</string>
    <key>ProgramArguments</key>
    <array>
        <string>$BIN</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
PLIST_EOF
launchctl load "$PLIST"

echo "Installed $BIN and loaded the LaunchAgent ($APP_ID)."
echo "It starts at login. Set the workstation host in $CFG_DIR/config.toml."
