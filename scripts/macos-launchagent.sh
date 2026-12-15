#!/bin/sh
# Install the macOS MCP server as a LaunchAgent behind a Unix socket.
#
# Why: TCC (Accessibility, Screen Recording) charges a process's grants to its
# *responsible* process. Started from a terminal, sshd or an app (T3, Claude
# Code), that is the terminal/sshd/app, not this binary. launchd-spawned
# processes are their own responsible process, so the grant given to
# $BIN (fixed path + fixed signing identity) is the one that counts, and it
# survives rebuilds as long as the path, identifier and certificate stay.
#
# launchd listens on $SOCK and, per connection (inetd mode), runs `$BIN mcp`
# with stdin/stdout on the socket. MCP clients connect with:
#   local:  nc -U $SOCK
#   remote: ssh mac nc -U $SOCK
#
# Usage: scripts/macos-launchagent.sh [path-to-built-binary]
#   SIGN_IDENTITY / SIGN_KEYCHAIN / BUNDLE_ID override the signing defaults;
#   KC_PASS_FILE names a file holding the signing keychain's password.
set -eu

SRC=${1:-target/release/computer-use-linux}
BIN=${BIN:-$HOME/.local/bin/computer-use-mac}
BUNDLE_ID=${BUNDLE_ID:-dev.israel.computer-use-mac}
SIGN_IDENTITY=${SIGN_IDENTITY:-computer-use-dev}
SIGN_KEYCHAIN=${SIGN_KEYCHAIN:-$HOME/.config/cul-signing/signing.keychain-db}
LABEL=$BUNDLE_ID
SOCK_DIR=$HOME/.local/state/computer-use-mac
SOCK=$SOCK_DIR/mcp.sock
PLIST=$HOME/Library/LaunchAgents/$LABEL.plist

KC_PASS_FILE=${KC_PASS_FILE:-$HOME/.config/cul-signing/kc.pass}

mkdir -p "$(dirname "$BIN")" "$SOCK_DIR"
chmod 700 "$SOCK_DIR"
# Sign a copy, then move it into place: a failed signature never replaces
# the working binary, and the new file gets a new inode. Overwriting a signed
# binary in place leaves the kernel's cached signature stale, and every later
# exec of it is killed (SIGKILL) before it runs.
NEW="$BIN.new.$$"
trap 'rm -f "$NEW"' EXIT
cp "$SRC" "$NEW"
if [ -f "$KC_PASS_FILE" ]; then
  security unlock-keychain -p "$(cat "$KC_PASS_FILE")" "$SIGN_KEYCHAIN" ||
    echo "warning: $KC_PASS_FILE did not unlock $SIGN_KEYCHAIN; codesign may ask for its password" >&2
fi
codesign -f -s "$SIGN_IDENTITY" --keychain "$SIGN_KEYCHAIN" -i "$BUNDLE_ID" "$NEW"
mv -f "$NEW" "$BIN"

cat > "$PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key><array><string>$BIN</string><string>mcp</string></array>
  <key>Sockets</key>
  <dict>
    <key>Listener</key>
    <dict>
      <key>SockPathName</key><string>$SOCK</string>
      <key>SockPathMode</key><integer>384</integer>
    </dict>
  </dict>
  <key>inetdCompatibility</key><dict><key>Wait</key><false/></dict>
  <key>EnvironmentVariables</key>
  <dict><key>PATH</key><string>/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin</string></dict>
  <key>StandardErrorPath</key><string>$SOCK_DIR/stderr.log</string>
</dict>
</plist>
EOF

# The agent's visible cursor: a click-through overlay that never takes
# focus (background mode moves no real pointer, so this is how the user sees
# where the agent works).
CURSOR_LABEL=$LABEL.cursor
CURSOR_PLIST=$HOME/Library/LaunchAgents/$CURSOR_LABEL.plist
cat > "$CURSOR_PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$CURSOR_LABEL</string>
  <key>ProgramArguments</key><array><string>$BIN</string><string>cursor-overlay</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ProcessType</key><string>Interactive</string>
  <key>StandardErrorPath</key><string>$SOCK_DIR/cursor.log</string>
</dict>
</plist>
EOF

for label in "$LABEL" "$CURSOR_LABEL"; do
  launchctl bootout "gui/$(id -u)/$label" 2>/dev/null || true
done
launchctl bootstrap "gui/$(id -u)" "$PLIST"
launchctl bootstrap "gui/$(id -u)" "$CURSOR_PLIST"
echo "listening on $SOCK (grant Accessibility + Screen Recording to $BIN once)"
