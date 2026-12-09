#!/usr/bin/env python3
"""Make linked F-Zero AX cabinet user folders to test on one PC.

    two_cabinets.py IMAGE.iso TEMPLATE_USER OUT_DIR [--cabinets 2]

TEMPLATE_USER is a Dolphin user folder that already runs the game solo
(Config/Dolphin.ini, Config/GCPadNew.ini, Triforce/segaboot.gcm). Each
cabinet gets a fresh folder with its own loopback address and a game patch
that sets the cabinet number and LINK NUM as the game's built-in defaults.
The image is only read. The patch offsets and instruction words are the ones
documented and used by jurulz/fzero-ax-lan (GPL-2.0-or-later), Rev E only.

Then start each with: Dolphin -u OUT_DIR/link-seatN -b -e IMAGE.iso
"""
import argparse
import os
import shutil
import struct
import sys

DOL_SIZE = 3402368
BLOCKS = [0x1786C8, 0x1787C4, 0x1788AC]


def word(data, at):
    return struct.unpack(">I", data[at:at + 4])[0]


def read_dol(path):
    if not os.path.isfile(path):
        sys.exit("no such image: " + path)
    with open(path, "rb") as f:
        header = f.read(0x440)
        if len(header) < 0x440 or header[:6] != b"GFZJ8P":
            sys.exit("not an F-Zero AX (GFZJ8P) image")
        f.seek(word(header, 0x420))
        dol = f.read(DOL_SIZE)
    if len(dol) != DOL_SIZE:
        sys.exit("the image is truncated")
    return dol


def ram_address(dol, offset):
    for i in range(18):
        start, address, size = (word(dol, base + 4 * i) for base in (0, 0x48, 0x90))
        if size and start <= offset < start + size:
            return address + offset - start
    sys.exit("offset %#x is not in a DOL section" % offset)


def stb_r7(reg, disp):
    return 0x98070000 | reg << 21 | disp


def patch_lines(dol, number, links):
    """number is 0 based; links is 2 to 4."""
    register = {0: 4, 1: 5, 2: 6}
    last = links - 1
    lines = []
    for off in BLOCKS:
        if word(dol, off - 4) != 0x38800000 or word(dol, off + 12) != 0x3860005F:
            sys.exit("unknown main.dol (only Rev E is supported)")
        words = [
            0x98870002,
            stb_r7(0, 3) if number == 3 else stb_r7(register[number], 3),
            stb_r7(0, 4) if last == 3 else stb_r7(register[last], 4),
        ]
        if number == 3 or last == 3:
            words[0] = 0x38000003  # li r0,3
        lines += ["0x%08X:dword:0x%08X" % (ram_address(dol, off + 4 * i), v)
                  for i, v in enumerate(words)]
    return lines


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("image")
    parser.add_argument("template")
    parser.add_argument("out")
    parser.add_argument("--cabinets", type=int, choices=(2, 3, 4), default=2)
    args = parser.parse_args()

    dol = read_dol(args.image)
    redirect = ",".join("192.168.11.%d=127.0.0.%d" % (n, 10 + n)
                        for n in range(1, args.cabinets + 1))
    files = (("Config", "Dolphin.ini"), ("Config", "GCPadNew.ini"), ("Triforce", "segaboot.gcm"))
    users = [os.path.join(args.out, "link-seat%d" % (n + 1)) for n in range(args.cabinets)]

    # Check everything before creating anything.
    for sub, name in files:
        if not os.path.isfile(os.path.join(args.template, sub, name)):
            sys.exit("missing in the template: %s/%s" % (sub, name))
    with open(os.path.join(args.template, "Config", "Dolphin.ini"), encoding="utf-8") as f:
        ini = f.read()
    if "[Core]\n" not in ini or "TriforceIPRedirections" in ini:
        sys.exit("template Dolphin.ini needs a [Core] section and no redirections")
    ini = ini.replace("[Core]\n", "[Core]\nTriforceIPRedirections = %s\n" % redirect, 1)
    patches = [patch_lines(dol, n, args.cabinets) for n in range(args.cabinets)]
    for user in users:
        if os.path.exists(user):
            sys.exit("already exists: " + user)

    for user, lines in zip(users, patches):
        for sub in ("Config", "Triforce", "GameSettings"):
            os.makedirs(os.path.join(user, sub))
        for sub, name in files:
            shutil.copy(os.path.join(args.template, sub, name), os.path.join(user, sub, name))
        with open(os.path.join(user, "Config", "Dolphin.ini"), "w", encoding="utf-8") as f:
            f.write(ini)
        # Dolphin names this game GGGE6E, from the disc's boot.id.
        with open(os.path.join(user, "GameSettings", "GGGE6E.ini"), "w") as f:
            f.write("[OnFrame]\n$Revlink cabinet\n%s\n[OnFrame_Enabled]\n$Revlink cabinet\n"
                    % "\n".join(lines))
        print(user)

if __name__ == "__main__":
    main()
