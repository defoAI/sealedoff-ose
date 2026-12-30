#!/bin/sh
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

# Starts Claude Code, from Anthropic, in a Space that has a kit with this assistant.
#
# How it works:
# 1. Chooses the folder to work in, and fetches the GitHub project that the Space was started for.
# 2. Runs Claude Code, and once more if it ended at once because the network was not up yet.
# 3. Leaves a shell open in the window afterwards.
#
# Where it fits:
# - The kits `claude` and `dev` (crates/engine/src/kits.rs) write this script into the template at
#   every build. A Space's root disk is thrown away at every start, so no program inside the Space
#   can change the script for good.
# - The guest agent (crates/guest-agent/src/launch.rs) sets SEALEDOFF_PROJECT and
#   SEALEDOFF_WITHOUT_ASKING when it starts an app.

# The sign-in page opens in this Space's own browser, whatever the Space's rule for links.
export BROWSER=firefox
mkdir -p "$HOME/projects"
# In the editor's terminal, Claude stays in the folder that the editor has open.
if [ "$TERM_PROGRAM" != vscode ]; then
  cd "$HOME/projects" || exit 1
  # If the Space holds exactly one project, Claude starts in it.
  n=0
  for d in "$HOME"/projects/*/; do
    [ -d "$d" ] && n=$((n + 1)) && one="$d"
  done
  [ "$n" -eq 1 ] && cd "$one"
fi
# When the Space was started for a GitHub project, fetch that project the first time.
project="$SEALEDOFF_PROJECT"
name="${project#*/}"
if [ -n "$project" ] && [ ! -e "$HOME/projects/$name" ]; then
  get() {
    # Use GitHub's own tool if the person is signed in with it. Otherwise only a public project can
    # be fetched, and Git must not ask for a password, which GitHub no longer accepts.
    if command -v gh >/dev/null && gh auth status >/dev/null 2>&1; then
      gh repo clone "$project" "$HOME/projects/$name"
    else
      GIT_TERMINAL_PROMPT=0 git clone "https://github.com/$project.git" "$HOME/projects/$name"
    fi
  }
  echo "Getting $project from GitHub…"
  until get; do
    echo
    echo "$project could not be fetched. For a private project, sign in to GitHub first: gh auth login"
    printf 'Press Return to try again, or type s and Return to go on without it: '
    read -r answer || break
    [ "$answer" = s ] && break
  done
  [ -d "$HOME/projects/$name" ] && cd "$HOME/projects/$name"
fi
# Whether Claude may work without asking is a switch in the Space's sealed record, passed in this
# variable at launch. In a Space from a template that the person set up, SealedOff does not pass the
# option, and Claude's own settings decide.
run() {
  if [ "$SEALEDOFF_WITHOUT_ASKING" = 1 ]; then
    claude --dangerously-skip-permissions
  else
    claude
  fi
}
# On a Space's first start, the network connection can come up a moment after Claude first needs it.
# If Claude ends within 20 seconds, it is therefore started once more.
started=$(date +%s)
run
if [ "$(($(date +%s) - started))" -lt 20 ]; then
  echo
  echo "Trying again…"
  sleep 3
  run
fi
echo
echo "Claude has stopped. This window is a terminal now; close it when you are done."
exec bash -l
