#!/usr/bin/env bash
set -euo pipefail
if [[ ${GITHUB_ACTIONS:-} != true || ${RUNNER_ENVIRONMENT:-} != github-hosted ||
      ${GITHUB_REPOSITORY:-} != ironlegends/rscode || ${GITHUB_REF:-} != refs/heads/validation/* ]]; then
  echo 'Refusing to install outside the authorized disposable fork runner.' >&2
  exit 2
fi
source /etc/os-release
[[ $ID == ubuntu && $VERSION_ID == 26.04 && $(uname -m) == x86_64 ]] || exit 2
src=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
deb="$tmp/RSCode.deb"
curl -fsSL --retry 3 --max-time 120 -o "$deb" \
  https://github.com/rokartur/rscode/releases/download/v1.151.0.4/RSCode-1.151.0.4-linux-x64.deb
(cd "$tmp"; echo "f8200207603976461a6d772dfaffe43f17c39d3366db974f9485a6712d8e22d0  RSCode.deb" | sha256sum --check)
chmod 755 "$tmp"
sudo apt-get -qq update
sudo DEBIAN_FRONTEND=noninteractive apt-get -qq install -y --no-install-recommends \
  gnome-shell gnome-shell-ubuntu-extensions ubuntu-session nautilus \
  xdg-desktop-portal xdg-desktop-portal-gnome xdg-desktop-portal-gtk mesa-vulkan-drivers libgl1-mesa-dri \
  dbus-x11 fonts-dejavu-core libvulkan1 "$deb" >"$tmp/apt.log" || { echo 'INCONCLUSIVE: packages could not be installed'; exit 2; }
chmod 700 "$tmp"
printf 'RSCode: %s\nUbuntu Dock bundle: %s\nGNOME Shell: %s\n' \
  "$(dpkg-query -W -f='${Version}' rscode)" \
  "$(dpkg-query -W -f='${Version}' gnome-shell-ubuntu-extensions)" "$(gnome-shell --version)"
[[ $(gnome-shell --version) == 'GNOME Shell 50.1' ]] || exit 2
[[ -x /usr/share/rscode/rscode ]] || exit 2
printf 'Vulkan loader: %s\n' "$(dpkg-query -W -f='${Version}' libvulkan1)"
ldconfig -p | grep -F 'libvulkan.so.1 ' >/dev/null
deps=$(ldd /usr/share/rscode/rscode)
if grep -F 'not found' <<<"$deps"; then exit 2; fi
command -v pgrep >/dev/null
icd=$(find /usr/share/vulkan/icd.d -name 'lvp_icd*.json' -type f -print -quit)
[[ -n $icd ]] || { echo 'INCONCLUSIVE: software Vulkan manifest missing'; exit 2; }
if ! grep -Fx 'Exec=/usr/share/rscode/rscode %F' /usr/share/applications/com.rokartur.rscode.desktop ||
   ! grep -Fx 'StartupWMClass=com.rokartur.rscode' /usr/share/applications/com.rokartur.rscode.desktop; then
  echo 'Missing release launcher entry.'; exit 2
fi

run_case() {
local mode=$1 base="$tmp/$1" status=0
mkdir -m 700 "$base" || return 2
local home="$base/home" runtime="$base/runtime"
uuid=rscode-dock-observer@qa.invalid
extension="$home/.local/share/gnome-shell/extensions/$uuid"
mkdir -m 700 "$home" "$runtime" || return 2
mkdir -p "$extension" "$home/workspace-rs1134" || return 2
cp "$src/dock1134.js" "$extension/extension.js" || return 2
printf '{"uuid":"%s","name":"RSCode dock QA","description":"Disposable VM fixture","shell-version":["50"]}\n' "$uuid" >"$extension/metadata.json" || return 2

# After fetching packages, run the synthetic desktop without external networking or CI credentials.
timeout --kill-after=10s 160s sudo /usr/bin/unshare --net -- \
  /usr/bin/setpriv --reuid "$UID" --regid "$(id -g)" --clear-groups \
  /usr/bin/env -i PATH=/usr/bin:/bin HOME="$home" XDG_RUNTIME_DIR="$runtime" RS1134="$base" RS1134_MODE="$mode" \
  XDG_CURRENT_DESKTOP=ubuntu:GNOME GNOME_SHELL_SESSION_MODE=ubuntu XDG_SESSION_TYPE=wayland \
  GDK_BACKEND=wayland LIBGL_ALWAYS_SOFTWARE=1 LP_NUM_THREADS=2 VK_DRIVER_FILES="$icd" LANG=C.UTF-8 LC_ALL=C.UTF-8 \
  /usr/bin/dbus-run-session -- /bin/bash -eu -c '
  [[ $EUID != 0 ]]
  gsettings set org.gnome.shell favorite-apps "$1"
  gsettings set org.gnome.shell disable-user-extensions false
  gsettings set org.gnome.shell enabled-extensions "$2"
  dock=org.gnome.shell.extensions.dash-to-dock
  gsettings set "$dock" dock-fixed false
  gsettings set "$dock" intellihide false
  gsettings set "$dock" autohide true
  gsettings set "$dock" require-pressure-to-show false
  gsettings set "$dock" show-favorites true
  gsettings set "$dock" show-running true
  gsettings set "$dock" dock-position LEFT
  export WAYLAND_DISPLAY=wayland-rs1134
  dbus-update-activation-environment HOME XDG_RUNTIME_DIR WAYLAND_DISPLAY XDG_CURRENT_DESKTOP GDK_BACKEND
  # Only count OpenFile calls on this disposable private bus. No arguments or raw logs leave it.
  stdbuf -oL dbus-monitor --session --profile "type=method_call,interface=org.freedesktop.portal.FileChooser,member=OpenFile" >"$RS1134/chooser.events" 2>/dev/null &
  monitor_pid=$!
  gnome-shell --wayland --headless --virtual-monitor=1600x1000 --wayland-display="$WAYLAND_DISPLAY" --no-x11 >"$RS1134/shell.log" 2>&1 &
  shell_pid=$!
  trap "kill $shell_pid $monitor_pid >/dev/null 2>&1 || true; wait $shell_pid $monitor_pid 2>/dev/null || true" EXIT
  while [[ ! -s "$RS1134/result" ]] && kill -0 "$shell_pid" 2>/dev/null; do sleep .25; done
' rs1134 "['org.gnome.Nautilus.desktop']" "['ubuntu-dock@ubuntu.com','$uuid']" || status=$?
printf 'GNOME path: %s\n' "$mode"
if [[ -f "$base/shell.log" ]]; then
  sed -n 's/.*RS1134 /RS1134 /p' "$base/shell.log" | head -n 18 || :
fi
# --profile only emits message metadata; no paths, titles, identifiers or options are exported.
if [[ -f "$base/chooser.events" ]] && grep -q "^#type" "$base/chooser.events"; then
  printf 'GNOME observed folder/file chooser OpenFile calls: %s\n' "$(grep -cE 'org\.freedesktop\.portal\.FileChooser[[:space:]]+OpenFile' "$base/chooser.events" || :)"
else
  echo "GNOME chooser monitor unavailable; no negative inference."
fi
if [[ ! -s "$base/result" ]]; then echo "INCONCLUSIVE: no $mode result (status $status)."; return 2; fi
sed 's@/tmp/tmp\.[A-Za-z0-9]\+@[qa-tmp]@g' "$base/result"
[[ $status == 0 ]] && grep -Eq '^(REPRODUCED|NOT_REPRODUCED) ' "$base/result"
}
# Separate compositor, bus and initially empty HOME for each route. A diagnostic CLI result
# cannot turn a failed File > Open Folder trial into a green product result.
cli=0; menu=0
run_case cli || cli=$?
run_case menu || menu=$?
printf 'GNOME trial exit codes (0 = conclusive): CLI=%s menu=%s\n' "$cli" "$menu"
exit "$menu"
