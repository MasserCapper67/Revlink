#!/bin/sh
# Builds the Linux programs and the Windows-side helpers the games run with
# under Proton, and packs them with this folder's README and the licences
# into ~/revlink-linux.tar.gz (or $OUT). No game art (never published).
# The launcher lists the dumps in the games/ folder
# that is always packed.
#
# Also packed when present:
#   - the segatools hooks (third_party/bin/segatools, scripts/build-segatools.sh),
#     with the segatools and capnhook licences;
#   - our Dolphin for F-Zero AX, from the folder named by $DOLPHIN (default:
#     the `dolphin` link in the repository root): either a build's own
#     Binaries folder (tools/dolphin/README.md; it uses the system's Qt, so
#     it only runs where that Qt is installed) or the self-contained folder
#     the release workflow makes (usr/bin/dolphin-emu with Qt beside it).
#
# PUBLIC=1 (the release workflow): refuses anything that must not be
# published. Without it, for private sharing only (Sega's file, never to be
# published): SEGABOOT=<segaboot.gcm> packs the Triforce firmware as
# bios/segaboot.gcm, where the launcher finds it, and names the result
# ~/revlink-linux-private.tar.gz.
set -e
# Paths given relative to where the script was started.
here=$(pwd)
case "$SEGABOOT" in ""|/*) ;; *) SEGABOOT="$here/$SEGABOOT" ;; esac
case "$DOLPHIN" in ""|/*) ;; *) DOLPHIN="$here/$DOLPHIN" ;; esac
case "$OUT" in ""|/*) ;; *) OUT="$here/$OUT" ;; esac
if [ "$PUBLIC" = 1 ] && [ -n "$SEGABOOT" ]; then
    echo "PUBLIC=1: the Sega firmware is never packed into a public package" >&2
    exit 1
fi
cd "$(dirname "$0")/.."
cargo build --release -p revlink -p revlink-play -p revlink-server
cargo build --release --target x86_64-pc-windows-gnu -p rl-inject -p rl-storebox -p wmhook -p aimeio -p rlhook
R=target/release
W=target/x86_64-pc-windows-gnu/release
S=target/linux-tar/revlink
rm -rf target/linux-tar
mkdir -p "$S/games"
cp $R/revlink $R/rl-play $R/revlink-server "$S/"
cp $W/rl-inject.exe $W/rl-storebox.exe $W/wmhook.dll $W/aimeio.dll $W/rlhook.dll "$S/"
cp dist/README-LINUX.txt "$S/"
cp LICENSE "$S/LICENSE.txt"
if [ -z "$OUT" ]; then
    OUT="$HOME/revlink-linux.tar.gz"
    [ -n "$SEGABOOT" ] && OUT="$HOME/revlink-linux-private.tar.gz"
fi
if [ -n "$SEGABOOT" ]; then
    mkdir -p "$S/bios"
    cp "$SEGABOOT" "$S/bios/segaboot.gcm"
fi
if [ -f third_party/bin/segatools/idzhook.dll ]; then
    cp third_party/bin/segatools/idzhook.dll third_party/bin/segatools/idachook.dll "$S/"
    cp third_party/segatools/LICENSE "$S/segatools-LICENSE.txt"
    cp third_party/segatools/subprojects/capnhook/LICENSE "$S/capnhook-LICENSE.txt"
else
    echo "no segatools hooks: Initial D uses the hook that ships in the dump"
fi
D=${DOLPHIN:-dolphin}
if [ -x "$D/usr/bin/dolphin-emu" ]; then
    # The release workflow's self-contained folder (licences included).
    cp -r "$D" "$S/dolphin"
elif [ -x "$D/dolphin-emu" ]; then
    mkdir -p "$S/dolphin"
    # Sys, Licenses and COPYING are links into the Dolphin source tree.
    cp -L "$D/dolphin-emu" "$D/COPYING" "$S/dolphin/"
    cp -rL "$D/Sys" "$D/Licenses" "$D/Languages" "$S/dolphin/"
else
    D=
    echo "no Dolphin in ${DOLPHIN:-dolphin}: F-Zero AX players build it (tools/dolphin/README.md)"
fi
if [ -n "$D" ]; then
    mkdir -p "$S/dolphin/source"
    cp tools/dolphin/README.md "$S/dolphin/source/"
    cp -r tools/dolphin/patches "$S/dolphin/source/"
fi
rm -f "$OUT"
tar -C target/linux-tar -czf "$OUT" revlink
ls -la "$OUT"
