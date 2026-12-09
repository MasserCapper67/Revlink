# Our Dolphin for F-Zero AX

Our build of Dolphin runs F-Zero AX. These patches are applied to the
official source (<https://github.com/dolphin-emu/dolphin>, GPL-2.0-or-later),
commit `66d8a892203d76a1f7349ed07526089b828e3835`. The release workflow
builds it for both systems and attaches the patched source to every
release (`.github/workflows/build.yml`); the commit is pinned there too.

## Patches

`patches/0001` to `0003` are by jurulz, from
<https://github.com/jurulz/fzero-ax-lan> (GPL-2.0-or-later), downloaded 2026-12-06 and
kept unchanged, with their author lines:

- 0001: local time on Windows 10 before 1903.
- 0002: DOL offset of extracted arcade games (test menu reboot).
- 0003: the cabinet link over UDP.

Their 0004 (cabinet outputs and force feedback), 0005 and 0006 are not used.

Ours, applied after those:

- 0100, two changes to the link of 0003:
  - The receive thread no longer writes into the link memory; the newest block
    of each peer is copied in on the CPU thread at `SearchDevices`. A block of
    another size than the game set up, or for the cabinet's own slot, is
    dropped. The game's network check passed far more often with this
    (the cause is likely, not proven).
  - When `TriforceIPRedirections` maps this cabinet and every peer to
    different loopback addresses, the link socket listens only on the
    cabinet's own one, so that several cabinets can share one PC. It is written
    to follow a change of cabinet number and to retry a failed bind every 5 s;
    neither path has been exercised. In every other case it listens on any
    address, as 0003 does. (Dolphin's default table maps all of 192.168.11.0/24
    to 127.0.0.1, so two PCs should need one entry per cabinet instead; not
    tried.)
## Two cabinets on one PC

`two_cabinets.py` makes one user folder per cabinet from a folder that
already runs the game solo; see its help text.

## Build on Windows

Needs Visual Studio 2026 Build Tools with the C++ workload and CMake, and the
submodules of the Dolphin clone. From a "x64 Native Tools" prompt inside the
clone, after `git apply` of each patch in order:

    cmake --preset ninja-release-x64
    cmake --build --preset ninja-build-release-x64

The result is `build/release/x64/Binaries/Dolphin.exe`.

## Build on Linux

Done on CachyOS (2026-12-07) with the system's Qt 6, SDL3 and the other
libraries Dolphin finds on its own (packages: cmake, gcc, qt6-base, qt6-svg,
sdl3, libevdev, libxi, libxrandr, libpulse, alsa-lib, libusb, hidapi, curl,
zstd, xz, bzip2, lzo, lz4, fmt, pugixml, xxhash, glslang, miniupnpc). In a
folder outside this repository:

    git init dolphin-fzero && cd dolphin-fzero
    git remote add origin https://github.com/dolphin-emu/dolphin.git
    git fetch --depth 1 origin 66d8a892203d76a1f7349ed07526089b828e3835
    git checkout FETCH_HEAD
    git submodule update --init --recursive --depth 1
    for p in <repo>/tools/dolphin/patches/*.patch; do git apply "$p"; done
    cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DENABLE_ANALYTICS=OFF \
      -DUSE_DISCORD_PRESENCE=OFF -DENABLE_AUTOUPDATE=OFF -DENABLE_TESTS=OFF
    cmake --build build -j12

All four patches apply as they are (0001 only touches Windows code). Ninja
works as well (`-G Ninja`) where it is installed; Make was used here. The
result is `build/Binaries/dolphin-emu`, with `Sys` beside it.

Dolphin looks for `Sys` next to its real executable (`/proc/self/exe`, links
resolved), so give the launcher the whole folder: a `dolphin` link next to
the repository or the launcher pointing at `build/Binaries` works, a link to
`dolphin-emu` alone does not. Dolphin builds against Qt's private headers,
so it has to be rebuilt after a system Qt update.
