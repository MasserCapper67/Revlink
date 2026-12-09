#!/bin/sh
# Hyprland helper: put the Initial D Zero window on the main monitor at a
# usable size and hide the helper windows (the store-server "ServerBox"
# renders fullscreen and flickers under Proton; the injector's console is
# noise). Run it once the game window has appeared.
#
# The game first opens fullscreen for a few seconds and then switches to its
# own small window (at a position it remembers, often the wrong monitor);
# the script waits for that switch before it touches the window.
#
#   scripts/place-game-windows.sh [x y width height]   (defaults: 320 60 1280 960)
# The window is moved by coordinates only, on the workspace it opened on:
# moving it to another workspace makes the game re-enter fullscreen, which
# renders black on the 144 Hz monitor.
set -eu
x=${1:-320} y=${2:-60} w=${3:-1280} h=${4:-960}
clients=$(hyprctl clients -j) || { echo "place-game-windows: hyprctl failed (is Hyprland running?)" >&2; exit 1; }
printf '%s' "$clients" | python3 -I -c '
import json, sys
for c in json.load(sys.stdin):
    if c.get("class") != "steam_app_0":
        continue
    try:
        exe = open("/proc/%d/cmdline" % c["pid"], "rb").read().split(b"\0")[0].decode(errors="replace")
    except OSError:
        continue
    name = exe.rsplit("\\", 1)[-1]
    role = "game" if name.startswith("InitialD0") else "helper" if name.startswith(("ServerBox", "conhost")) else "?"
    if role == "game" and c.get("fullscreen"):
        continue  # still in the start-up fullscreen phase
    print(role, c["pid"])
' | while read -r role pid; do
    case $role in
        game)
            hyprctl dispatch "hl.dsp.window.resize({ x = $w, y = $h, exact = true, window = \"pid:$pid\" })" >/dev/null
            hyprctl dispatch "hl.dsp.window.move({ x = $x, y = $y, window = \"pid:$pid\" })" >/dev/null ;;
        helper)
            # The user's rules force these windows fullscreen on the gaming
            # workspace, where ServerBox renders garbled; on a special
            # workspace (what Super+Shift+S does) it is fine. Super+S shows
            # it. REVLINK_HELPER_WORKSPACE overrides the name.
            hyprctl dispatch "hl.dsp.window.move({ workspace = \"${REVLINK_HELPER_WORKSPACE:-special}\", follow = false, window = \"pid:$pid\" })" >/dev/null ;;
    esac
done
