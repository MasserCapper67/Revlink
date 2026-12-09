#!/bin/sh
# Builds the Windows programs and packs them, with this folder's README and
# the licences, into ~/revlink-windows.zip (or $OUT). The launcher lists
# the dumps in the games/ folder that is always packed.
#
# Also packed when present: the segatools hooks (third_party/bin/segatools,
# scripts/build-segatools.sh) with the segatools and capnhook licences.
#
#   DOLPHIN_WIN=<folder>     our Dolphin built on Windows (the folder with
#                            Dolphin.exe, Sys and the Qt DLLs,
#                            tools/dolphin/README.md, or the release
#                            workflow's) as dolphin/, with the upstream
#                            commit and patches
#
# PUBLIC=1 (the release workflow): refuses anything that must not be
# published and packs no game art. Without it, for private sharing only:
# the game art found in ~/.local/share/revlink/art is packed (other
# people's work), and SEGABOOT=<segaboot.gcm> packs the Triforce firmware
# as bios/segaboot.gcm (Sega's file) and names the result
# ~/revlink-windows-private.zip.
set -e
# Paths given relative to where the script was started.
here=$(pwd)
case "$SEGABOOT" in ""|/*) ;; *) SEGABOOT="$here/$SEGABOOT" ;; esac
case "$DOLPHIN_WIN" in ""|/*) ;; *) DOLPHIN_WIN="$here/$DOLPHIN_WIN" ;; esac
case "$OUT" in ""|/*) ;; *) OUT="$here/$OUT" ;; esac
if [ "$PUBLIC" = 1 ] && [ -n "$SEGABOOT" ]; then
    echo "PUBLIC=1: the Sega firmware is never packed into a public package" >&2
    exit 1
fi
cd "$(dirname "$0")/.."
cargo build --release --target x86_64-pc-windows-gnu -p revlink -p revlink-play -p revlink-server -p rl-inject -p rl-storebox -p wmhook -p aimeio -p rlhook
R=target/x86_64-pc-windows-gnu/release
S=target/windows-zip/revlink
rm -rf target/windows-zip
mkdir -p "$S/games"
cp $R/revlink.exe $R/rl-play.exe $R/revlink-server.exe $R/rl-inject.exe $R/rl-storebox.exe $R/wmhook.dll $R/aimeio.dll $R/rlhook.dll "$S/"
cp dist/README-WINDOWS.txt "$S/"
cp LICENSE "$S/LICENSE.txt"
if [ "$PUBLIC" != 1 ]; then
    mkdir -p "$S/art"
    for f in IDZv2 IDZv2-cover WMMT6RR WMMT6RR-cover; do
        cp "$HOME/.local/share/revlink/art/$f.png" "$S/art/" 2>/dev/null || echo "no art $f.png"
    done
fi
if [ -f third_party/bin/segatools/idzhook.dll ]; then
    cp third_party/bin/segatools/idzhook.dll third_party/bin/segatools/idachook.dll "$S/"
    cp third_party/segatools/LICENSE "$S/segatools-LICENSE.txt"
    cp third_party/segatools/subprojects/capnhook/LICENSE "$S/capnhook-LICENSE.txt"
fi
if [ -z "$OUT" ]; then
    OUT="$HOME/revlink-windows.zip"
    [ -n "$SEGABOOT" ] && OUT="$HOME/revlink-windows-private.zip"
fi
if [ -n "$SEGABOOT" ]; then
    mkdir -p "$S/bios"
    cp "$SEGABOOT" "$S/bios/segaboot.gcm"
fi
if [ -n "$DOLPHIN_WIN" ]; then
    [ -f "$DOLPHIN_WIN/Dolphin.exe" ] && [ -d "$DOLPHIN_WIN/Sys" ] || { echo "no Dolphin.exe and Sys in $DOLPHIN_WIN" >&2; exit 1; }
    cp -rL "$DOLPHIN_WIN" "$S/dolphin"
    mkdir -p "$S/dolphin/source"
    cp tools/dolphin/README.md "$S/dolphin/source/"
    cp -r tools/dolphin/patches "$S/dolphin/source/"
else
    echo "no Windows Dolphin (DOLPHIN_WIN): F-Zero AX needs one in dolphin/"
fi
rm -f "$OUT"
# Folders are written too, so the empty games/ is in the zip.
(cd target/windows-zip && OUT="$OUT" python3 -c "
import zipfile, os
with zipfile.ZipFile(os.environ['OUT'], 'w', zipfile.ZIP_DEFLATED) as z:
    for root, dirs, files in os.walk('revlink'):
        z.write(root)
        for f in files:
            z.write(os.path.join(root, f))
")
ls -la "$OUT"
