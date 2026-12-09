revlink for Linux (test build)
=================================

A launcher for arcade games with self-hosted online play. Nothing of the
games is included: you need your own dumps.

Games
  Initial D Arcade Stage Zero Ver.2       works, online for two
  Wangan Midnight Maximum Tune 6RR        works, online rooms of 2 to 4
                                          (4 cabinets not tried yet)
  F-Zero AX (Rev E disc image)            works solo and with two linked
                                          cabinets on one PC; online not
                                          tried yet
  Initial D THE ARCADE Season 5           unfinished: boots, card login and
                                          new profiles work; races with a
                                          card crash and about half the
                                          boots never reach the game server

You need
  1. Your own game dumps, each in its own folder inside one games folder
     (for F-Zero AX: the disc image alone in a folder, any file name). The
     `games` folder here is always searched: put each game's folder in it,
     e.g. games/FZeroAX/<image>.iso (one level deep, not two).
  2. For the PC games (Initial D, Wangan): umu-launcher (`umu-run`) and
     GE-Proton installed in Steam's compatibilitytools.d. Games run in a
     prefix under ~/.local/share/revlink/.
  3. For F-Zero AX:
     - the Triforce boot firmware, segaboot.gcm: in the `bios` folder here
       if this package has one, else saved as
       ~/.local/share/revlink/bios/segaboot.gcm;
     - the Dolphin in the `dolphin` folder here. A release package's
       Dolphin brings its own Qt and runs on distributions from 2024 on
       (glibc 2.39 or newer: Ubuntu 24.04, Debian 13, Fedora 40, current
       Arch, ...); one built
       on a developer's PC uses that system's Qt and only runs where the
       same Qt is installed (then build your own, see
       dolphin/source/README.md, and put the build's folder here as
       `dolphin`).

First start
  - Unpack, keep everything in this folder together and run ./revlink.
  - Put your game folders into `games` (or set other folders in
    Settings) and press "Save and rescan" in Settings. The status line
    says how many games were found; the main menu lists them.
  - Input: pick a game at the top; each game has its own controls
    (keyboard, pad or wheel).
  - Cover art is not included: put <game id>.png and <game id>-cover.png
    in ~/.local/share/revlink/art if you want it (the launcher says
    which names it looks for).

F-Zero AX
  The first start asks for the handle and pedal calibration after about a
  minute of "Motor Initializing.": move the steering both ways, tilt the
  handle up and down, press gas and brake, then Start. Keyboard: A/D steer,
  R/F handle, W/S gas and brake, P start, 3 coin, Space boost, C Z X V the
  views. With a pad: left stick steers, triggers are gas and brake, LB/RB
  the paddles; the cabinet controls take a pad button each (Input page).
  Two linked cabinets on one PC:
      ./rl-play --game <folder> solo --cabinets 2

Playing together (the host's port 27480 must be reachable)
  One player opens Play online > Host; the others choose Join. Or:
      ./rl-play --game <game folder> host
      ./rl-play --game <game folder> join <host-ip>:27480
  Each player's saves stay on their own PC.

Logs, if something fails: ~/.local/share/revlink/logs

Licences
  revlink's own programs: see the project's repository.
  segatools (idzhook.dll, idachook.dll): public domain, segatools-LICENSE.txt.
  Dolphin (dolphin/): GPL-2.0-or-later, dolphin/COPYING and dolphin/Licenses.
  It is the official Dolphin source at the commit named in
  dolphin/source/README.md with the patches in dolphin/source/patches.
