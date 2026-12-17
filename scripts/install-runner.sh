#!/bin/sh
# Instala myfactory-runner como servicio de usuario de macOS (launchd): arranca
# con la sesión, se relanza si se cae y toma solo las tasks external del
# tablero (Code → Ticket → Tasks).
#
#   scripts/install-runner.sh [argumentos de myfactory-runner]
#   scripts/install-runner.sh --uninstall
#
# Ejemplo: scripts/install-runner.sh --allow ~/maia-projects --deploy
#
# El servicio usa el PATH de la terminal desde la que se instala (para claude,
# gh, git y las herramientas de cada repositorio). Log: ~/.myfactory-runner/runner.log
set -eu

LABEL=ai.myfactory.runner
DIR="$HOME/.myfactory-runner"
BIN="$DIR/bin/myfactory-runner"
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
DOMAIN="gui/$(id -u)"

if [ "$(uname)" != Darwin ]; then
  echo "install-runner.sh solo instala el servicio en macOS; en otros sistemas arranca myfactory-runner a mano." >&2
  exit 1
fi

launchctl bootout "$DOMAIN/$LABEL" 2>/dev/null || true
if [ "${1:-}" = --uninstall ]; then
  rm -f "$PLIST"
  echo "myfactory-runner desinstalado."
  exit 0
fi

cd "$(dirname "$0")/.."
cargo build --release -p myfactory-runner
mkdir -p "$DIR/bin" "$HOME/Library/LaunchAgents"
# Copia: recompilar el proyecto no cambia el servicio hasta reinstalarlo.
cp target/release/myfactory-runner "$BIN"

xml() { printf '%s' "$1" | sed 's/&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g'; }
{
  cat <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key>
  <array>
    <string>$(xml "$BIN")</string>
EOF
  for a in "$@"; do
    # Las rutas con ~ ya llegan expandidas por la terminal.
    printf '    <string>%s</string>\n' "$(xml "$a")"
  done
  cat <<EOF
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key><string>$(xml "$PATH")</string>
    <key>HOME</key><string>$(xml "$HOME")</string>
  </dict>
  <key>WorkingDirectory</key><string>$(xml "$DIR")</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>30</integer>
  <key>ProcessType</key><string>Background</string>
  <key>StandardOutPath</key><string>$(xml "$DIR/runner.log")</string>
  <key>StandardErrorPath</key><string>$(xml "$DIR/runner.log")</string>
</dict>
</plist>
EOF
} > "$PLIST"

launchctl bootstrap "$DOMAIN" "$PLIST"
echo "myfactory-runner instalado y en marcha: $BIN $*"
echo "Log: $DIR/runner.log"
