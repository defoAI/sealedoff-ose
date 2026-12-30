#!/bin/sh
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Starts VSCodium, the editor of the Development kit.
#
# The editor is a server that listens on the Space's own loopback address, and Firefox shows it in a
# window without tabs or address bar.
#
# How it works:
# 1. Chooses the folder to open, and makes the token and the settings if there are none.
# 2. Starts the server, unless it runs already with the right setting for working without asking.
# 3. Waits until the server answers, and opens the window.
#
# Where it fits:
# - The kit `dev` (crates/engine/src/kits.rs) writes this script into the template at every build. A
#   Space's root disk is thrown away at every start, so no program inside the Space can change the
#   script for good.
# - Claude Code in the editor's terminal is started by claude-start.sh.

# Links and sign-in pages open in this Space's own browser, whatever the Space's rule for links.
export BROWSER=firefox
root=/opt/sealedoff-kits/vscodium
state="$HOME/.local/share/sealedoff-editor"
# A port that nothing else in the Space is likely to use. It must stay the same, because the Firefox
# profile keeps what the editor stored by address and port.
port=8765
mkdir -p "$state/window/chrome" "$HOME/projects" "$HOME/.vscodium-server/data/Machine"
chmod 700 "$state"
# If the Space holds exactly one project, the editor opens it; otherwise it opens the projects
# folder.
folder="$HOME/projects"
n=0
for d in "$HOME"/projects/*/; do
  [ -d "$d" ] && n=$((n + 1)) && one="${d%/}"
done
[ "$n" -eq 1 ] && folder="$one"
# The token the editor's server asks for. Every app in the Space runs as the same user and can read
# it, so it does not protect the editor from those apps.
if [ ! -s "$state/token" ]; then
  umask 077
  head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' > "$state/token"
fi
token=$(cat "$state/token")
# Write the editor's settings if there are none yet: Claude in the terminal menu, telemetry off.
settings="$HOME/.vscodium-server/data/Machine/settings.json"
[ -s "$settings" ] || cat > "$settings" <<'EOF'
{
  "terminal.integrated.profiles.linux": {
    "bash": { "path": "bash", "args": ["-l"] },
    "Claude": { "path": "/etc/sealedoff/kits/claude-start" }
  },
  "terminal.integrated.defaultProfile.linux": "bash",
  "telemetry.telemetryLevel": "off",
  "update.mode": "none",
  "workbench.startupEditor": "none"
}
EOF
# The editor's window is Firefox with a profile of its own, without tabs or address bar.
cat > "$state/window/user.js" <<'EOF'
user_pref("toolkit.legacyUserProfileCustomizations.stylesheets", true);
user_pref("browser.aboutwelcome.enabled", false);
user_pref("browser.startup.homepage_override.mstone", "ignore");
user_pref("startup.homepage_welcome_url", "");
user_pref("browser.shell.checkDefaultBrowser", false);
user_pref("datareporting.policy.dataSubmissionEnabled", false);
user_pref("datareporting.healthreport.uploadEnabled", false);
user_pref("toolkit.telemetry.enabled", false);
user_pref("app.update.enabled", false);
user_pref("browser.tabs.warnOnClose", false);
// The editor looks at the clipboard before it shows a menu, and Firefox put a Paste button in
// that menu's place. Only the editor is ever open in this profile, and text from another Space
// still comes in only through SealedOff's own question.
user_pref("dom.events.testing.asyncClipboard", true);
EOF
cat > "$state/window/chrome/userChrome.css" <<'EOF'
#TabsToolbar, #nav-bar, #PersonalToolbar { visibility: collapse !important; }
EOF
want="${SEALEDOFF_WITHOUT_ASKING:-0}"
# Whether the editor's server is running. The stored process number may be from before the Space
# last started, or copied with a template's data, and belong to another program now, so the process
# must also be the editor's own server.
running() {
  [ -s "$state/pid" ] && grep -q server-main "/proc/$(cat "$state/pid")/cmdline" 2>/dev/null
}
# If the server was started with the other value of the "without asking" switch, stop it, so that it
# starts again with this one.
if running && [ "$(cat "$state/asking" 2>/dev/null)" != "$want" ]; then
  kill "$(cat "$state/pid")"
  sleep 1
fi
if ! running; then
  echo "$want" > "$state/asking"
  "$root/node" "$root/out/server-main.js" --host 127.0.0.1 --port "$port" \
    --connection-token-file "$state/token" --server-data-dir "$HOME/.vscodium-server" \
    > "$state/server.log" 2>&1 &
  echo $! > "$state/pid"
fi
url="http://127.0.0.1:$port/?tkn=$token&folder=$folder"
i=0
until wget -q -O /dev/null "$url" 2>/dev/null; do
  i=$((i + 1))
  [ "$i" -gt 60 ] && break
  # The server has had time to begin but is not running: another program may have its port.
  if [ "$i" -gt 6 ] && ! running; then
    exec foot sh -c 'echo "The editor did not start. What it said:"; echo; tail -n 20 "$1"; echo
      echo "If its port $2 is taken, close the program that uses it and open the editor again."
      exec sh' sh "$state/server.log" "$port"
  fi
  sleep 0.5
done
exec firefox --new-instance --profile "$state/window" --name sealedoff-editor "$url"
