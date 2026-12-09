#!/usr/bin/env python3
"""Refuses a package that holds anything that must never be published.

    dist/check-public.py <archive.tar.gz|archive.zip>...

Fails on: the Sega firmware, game art, disc images, other launchers' game
data files, and pictures anywhere but in Dolphin's own interface files.
Also checks that the licences are there. Used by
.github/workflows/build.yml on every package.
"""
import sys
import tarfile
import zipfile

FORBIDDEN = ("segaboot", "/art/", "/bios/", "gameprofiles", "gamesetup", "gamediscovery", "teknoparrot")
IMAGES = (".iso", ".gcm", ".chd", ".rvz", ".gcz", ".wbfs", ".wia", ".ciso", ".cso")
REQUIRED = ("revlink/LICENSE.txt",)


def names(path):
    if path.endswith(".zip"):
        with zipfile.ZipFile(path) as z:
            return z.namelist()
    with tarfile.open(path) as t:
        return t.getnames()


def problems(listing):
    found = []
    for name in listing:
        low = name.lower()
        if any(word in low for word in FORBIDDEN):
            found.append(f"not for publishing: {name}")
        elif low.endswith(IMAGES):
            found.append(f"disc image: {name}")
        elif low.endswith((".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif")) and not low.startswith("revlink/dolphin/"):
            found.append(f"picture outside Dolphin: {name}")
    plain = {n.rstrip("/") for n in listing}
    for need in REQUIRED:
        if need not in plain:
            found.append(f"missing: {need}")
    has = lambda prefix: any(n.startswith(prefix) for n in plain)
    if has("revlink/idzhook.dll") and not ("revlink/segatools-LICENSE.txt" in plain and "revlink/capnhook-LICENSE.txt" in plain):
        found.append("segatools hooks without the segatools and capnhook licences")
    if has("revlink/dolphin/") and not any(n.lower().startswith("revlink/dolphin/") and n.lower().endswith("copying") for n in plain):
        found.append("Dolphin without its licence (COPYING)")
    return found


def main():
    if len(sys.argv) < 2:
        print(__doc__.strip())
        return 2
    bad = False
    for path in sys.argv[1:]:
        found = problems(names(path))
        for p in found:
            print(f"{path}: {p}")
        bad |= bool(found)
        if not found:
            print(f"{path}: ok")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
