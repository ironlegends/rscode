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

home="$tmp/home"
runtime="$tmp/runtime"
uuid=rscode-dock-observer@qa.invalid
extension="$home/.local/share/gnome-shell/extensions/$uuid"
mkdir -m 700 "$home" "$runtime"
mkdir -p "$extension" "$home/workspace-rs1134"
cp "$src/dock1134.js" "$extension/extension.js"
printf '{"uuid":"%s","name":"RSCode dock QA","description":"Disposable VM fixture","shell-version":["50"]}\n' "$uuid" >"$extension/metadata.json"

started=$(date +%s)
status=0
# After fetching packages, run the synthetic desktop without external networking or CI credentials.
timeout --kill-after=10s 160s sudo /usr/bin/unshare --net -- \
  /usr/bin/setpriv --reuid "$UID" --regid "$(id -g)" --clear-groups \
  /usr/bin/env -i PATH=/usr/bin:/bin HOME="$home" XDG_RUNTIME_DIR="$runtime" RS1134="$tmp" \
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
  gnome-shell --wayland --headless --virtual-monitor=1600x1000 --wayland-display="$WAYLAND_DISPLAY" --no-x11 >"$RS1134/shell.log" 2>&1 &
  shell_pid=$!
  trap "kill $shell_pid >/dev/null 2>&1 || true; wait $shell_pid 2>/dev/null || true" EXIT
  while [[ ! -s "$RS1134/result" ]] && kill -0 "$shell_pid" 2>/dev/null; do sleep .25; done
' rs1134 "['org.gnome.Nautilus.desktop']" "['ubuntu-dock@ubuntu.com','$uuid']" || status=$?
if [[ -f "$tmp/shell.log" ]]; then
  sed -n 's/.*RS1134 /RS1134 /p' "$tmp/shell.log" | head -n 12 || :
fi
if [[ ! -s "$tmp/result" ]] || grep -q '^INCONCLUSIVE ' "$tmp/result"; then
  # Reduce private run diagnostics to fixed categories; never publish raw journal lines.
  {
    cat "$tmp/shell.log" 2>/dev/null || :
    sudo journalctl --no-pager -q -t com.rokartur.rscode.desktop --since "@$started" -n 35 -o cat
  } >"$tmp/diagnostic.log" 2>/dev/null || :
  if grep -Eqi 'Vulkan|NoAdapter|no (device|renderer)' "$tmp/diagnostic.log"; then echo 'GNOME diagnostic: graphics initialization'; fi
  if grep -Eqi 'panic|JS ERROR|failed to (open|initialize|create|launch)' "$tmp/diagnostic.log"; then echo 'GNOME diagnostic: app or shell startup error'; fi
fi
if [[ ! -s "$tmp/result" ]]; then
  echo "INCONCLUSIVE: no GNOME Wayland result (status $status)."
  exit 2
fi
sed 's@/tmp/tmp\.[A-Za-z0-9]\+@[qa-tmp]@g' "$tmp/result"
grep -Eq '^(REPRODUCED|NOT_REPRODUCED) ' "$tmp/result" && [[ $status == 0 ]]
