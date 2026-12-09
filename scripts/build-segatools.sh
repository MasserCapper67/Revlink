#!/bin/sh
# Builds the segatools hooks for Initial D Zero (idzhook.dll) and Initial D
# THE ARCADE (idachook.dll) from the open segatools source in
# third_party/segatools, using only the mingw-w64 compiler.
#
# segatools' own build uses meson; this compiles the one target we need
# with the same flags, so meson and ninja are not required.
#
#   scripts/build-segatools.sh   -> third_party/bin/segatools/idzhook.dll, idachook.dll
set -eu

root=$(cd "$(dirname "$0")/.." && pwd)
src="$root/third_party/segatools"
cap="$src/subprojects/capnhook"
out="$root/third_party/bin/segatools"
obj="$root/target/segatools-obj"
cc=${CC:-x86_64-w64-mingw32-gcc}

[ -d "$src/games/idzhook" ] || { echo "missing $src (clone segatools there first)" >&2; exit 1; }
[ -d "$cap/hook" ] || { echo "missing $cap (clone capnhook at the revision in subprojects/capnhook.wrap)" >&2; exit 1; }

rm -rf "$obj"
mkdir -p "$obj" "$out"

cflags="-O2 -std=gnu11 -DCOBJMACROS -DDIRECTINPUT_VERSION=0x0800 -DWIN32_LEAN_AND_MEAN
 -D_WIN32_WINNT=_WIN32_WINNT_WIN7 -DMINGW_HAS_SECURE_API=1
 -ffunction-sections -fdata-sections -Wall -Wno-unused -Wno-unknown-pragmas"

# compile <tag> <include flags> <dir>: every .c file directly in <dir>.
compile() {
    tag=$1 inc=$2 dir=$3
    for file in "$dir"/*.c; do
        # shellcheck disable=SC2086
        "$cc" $cflags $inc -c "$file" -o "$obj/$tag-$(basename "$file" .c).o" &
    done
    wait
}

seg_inc="-I$src/common -I$src/games -I$cap"
compile cap-hook "-I$cap" "$cap/hook"
compile cap-hooklib "-I$cap" "$cap/hooklib"
for lib in aimeio amex board gfxhook hooklib iccard jvs platform util; do
    compile "$lib" "$seg_inc" "$src/common/$lib"
done
compile idzio "$seg_inc" "$src/games/idzio"
compile idzhook "$seg_inc" "$src/games/idzhook"
compile idacio "$seg_inc" "$src/games/idacio"
compile idachook "$seg_inc" "$src/games/idachook"

# A failed background compile leaves its object missing; the link then
# names it. Check up front for a clearer message.
for file in "$cap"/hook/*.c "$cap"/hooklib/*.c "$src"/games/idzio/*.c "$src"/games/idzhook/*.c "$src"/games/idacio/*.c "$src"/games/idachook/*.c; do
    name=$(basename "$file" .c)
    ls "$obj"/*-"$name".o >/dev/null 2>&1 || { echo "compile failed: $file" >&2; exit 1; }
done

libs="-lshlwapi -ldinput8 -ldxguid -lxinput -lpathcch -limagehlp -lws2_32 -lbcrypt -lcrypt32
 -lsetupapi -lole32 -loleaut32 -luuid -lgdi32 -luser32 -liphlpapi -lwinmm"
flags="-Wl,--enable-stdcall-fixup -Wl,--exclude-all-symbols -Wl,--gc-sections -static-libgcc"

# shellcheck disable=SC2086
"$cc" -shared -o "$out/idzhook.dll" "$src/games/idzhook/idzhook.def" \
    "$obj"/idzhook-*.o -Wl,--start-group "$obj"/[!i]*.o "$obj"/iccard-*.o "$obj"/idzio-*.o -Wl,--end-group $flags $libs
echo "built $out/idzhook.dll"

# shellcheck disable=SC2086
"$cc" -shared -o "$out/idachook.dll" "$src/games/idachook/idachook.def" \
    "$obj"/idachook-*.o -Wl,--start-group "$obj"/[!i]*.o "$obj"/iccard-*.o "$obj"/idacio-*.o -Wl,--end-group $flags $libs
echo "built $out/idachook.dll"
