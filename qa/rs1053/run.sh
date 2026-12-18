#!/usr/bin/env bash
set -euo pipefail
d=$1; probe=$2; app=$3
if [[ "${4:-}" != session ]]; then
  exec dbus-run-session -- bash "$0" "$d" "$probe" "$app" session
fi
export XDG_RUNTIME_DIR="$d/runtime" XDG_CONFIG_HOME="$d/cfg" XDG_CACHE_HOME="$d/cache" XDG_DATA_HOME="$d/data" XDG_STATE_HOME="$d/state"
export WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 WLR_HEADLESS_OUTPUTS=1
export XDG_SESSION_TYPE=wayland GDK_BACKEND=wayland LIBGL_ALWAYS_SOFTWARE=1 LP_NUM_THREADS=2 SHELL="$d/rsprobe-shell"
unset DISPLAY WAYLAND_DISPLAY SWAYSOCK
mkdir -m 700 -p "$XDG_RUNTIME_DIR" "$d/work" "$d/user/User" "$d/ext"
printf 'xwayland disable\noutput HEADLESS-1 resolution 1366x900\nseat seat0 fallback true\ndefault_border none\n' >"$d/sway.conf"
printf '%s' EDITORCONTROL > "$d/work/Control.txt"
printf '%s' '{"workbench.startupEditor":"none","terminal.integrated.fontFamily":"DejaVu Sans Mono","terminal.integrated.fontSize":22,"editor.fontFamily":"DejaVu Sans Mono","editor.fontSize":22,"terminal.integrated.copyOnSelection":false,"terminal.integrated.rightClickBehavior":"default","telemetry.telemetryLevel":"off","update.mode":"none","extensions.autoUpdate":false}' >"$d/user/User/settings.json"
# A normal interactive bash inside RSCode emits both markers itself. No wtype input into an unproven PTY.
cat > "$SHELL" <<'SH'
#!/bin/sh
if [ "$#" -gt 0 ]; then exec /bin/bash "$@"; fi
exec /bin/bash --noprofile --rcfile "$HOME/.bashrc" -i
SH
chmod 700 "$SHELL"
cat > "$d/.bashrc" <<'SH'
if [[ -t 0 && -t 1 && ${TERM_PROGRAM-} == vscode ]]; then
  printf 'ALPHACOPY\nBETACOPY\nALPHAWORD\nBETAWORD\n'
  printf 'rs-terminal-tty' > "$HOME/pty-ready"
  PS1='$ '
fi
SH
# Explicit command fallback if the normal new-terminal binding is unavailable.
printf '%s' '[{"key":"f7","command":"workbench.action.toggleKeybindingsLog"},{"key":"f8","command":"workbench.action.terminal.new"}]' > "$d/user/User/keybindings.json"
sway -c "$d/sway.conf" >"$d/sway.log" 2>&1 & sp=$!
ap='' pp=''
cleanup(){ for p in "$ap" "$pp" "$sp"; do if [[ -n "$p" ]]; then kill "$p" 2>/dev/null || :; wait "$p" 2>/dev/null || :; fi; done; }
trap cleanup EXIT
for i in $(seq 100); do way=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'wayland-*' -print -quit); ipc=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'sway-ipc.*' -print -quit); [[ -n "$way" && -n "$ipc" ]] && break; sleep .1; done
if [[ -z "$way" || -z "$ipc" ]]; then echo 'INCONCLUSIVE: no private Wayland session'; exit 2; fi
export WAYLAND_DISPLAY="${way##*/}" SWAYSOCK="$ipc"
cc -std=c11 -Wall -Wextra -Werror "$(dirname "$probe")/pointer.c" -lwayland-client -o "$d/pointer"
# IPC cursor warps do not dispatch motion while Sway is in its button-down seat operation.
mkfifo -m 600 "$d/pointer.input"
exec 9<>"$d/pointer.input"
"$d/pointer" <&9 9>&- >"$d/pointer.log" 2>&1 & pp=$!
for i in $(seq 50); do grep -q '^WAYLAND_POINTER_READY$' "$d/pointer.log" && break; kill -0 "$pp" 2>/dev/null || break; sleep .1; done
if ! kill -0 "$pp" 2>/dev/null || ! grep -q '^WAYLAND_POINTER_READY$' "$d/pointer.log"; then echo 'INCONCLUSIVE: no pointer on private Wayland seat'; exit 2; fi
sway --version
"$app" --version
swaymsg -t get_outputs | jq -c '[.[]|{name,active,rect}]'
"$app" "$d/work/Control.txt" --user-data-dir "$d/user" --extensions-dir "$d/ext" --skip-welcome --disable-workspace-trust --locale en 9>&- >"$d/app.log" 2>&1 & ap=$!
rc=0
python3 "$probe" "$d" 9>&- || rc=$?
kill -0 "$pp" || { echo "INCONCLUSIVE: Wayland pointer exited during test"; exit 2; }
exit "$rc"
