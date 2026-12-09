# Revlink

Play PC-based arcade racing games on Linux and Windows, and race your
friends online as if your cabinets were linked in the same arcade.

Revlink is a launcher written in Rust. It recognises the games it
supports, runs them with open-source hooks, and brings along everything a
cabinet expects to find around it: the arcade network services, the card
reader, the I/O board and the cabinet link. Its own lobby server lets
players host and join matches over the internet (peer to peer, with a
relay fallback); anyone can run one.

No game files come with Revlink. You need your own copy of each game.

## Games

| Game | Platform | State |
| --- | --- | --- |
| Initial D Arcade Stage Zero Ver.2 | SEGA Nu | Playable; saves per card; two cabinets pair on one network; online matches in progress |
| Wangan Midnight Maximum Tune 6RR | Namco ES3B | Playable; saves per card; online rooms for 2 to 4 players who drop in and out (tested with up to three cabinets on one PC) |
| F-Zero AX | SEGA Triforce | Playable on our Dolphin build; online rooms of 2 to 4 cabinets (tested with two cabinets on one PC) |
| Initial D THE ARCADE Season 5 | SEGA ALLS | In progress: boots and reaches its game server, not playable yet |

On Linux the Windows games run through Proton (`umu-run` with GE-Proton);
F-Zero AX runs natively in Dolphin.

## Getting started

1. Download the package for your system from
   [Releases](../../releases) and unpack it.
2. Put your game folders into its `games` folder (or add another folder in
   Settings).
3. F-Zero AX also needs the Triforce boot firmware, `segaboot.gcm`, which
   you supply yourself: put it in a `bios` folder next to the launcher.
4. Start `revlink` (`revlink.exe` on Windows).

The README in each package covers the details: requirements, controls and
where settings, saves and logs are kept.

### Playing online

One player hosts from the launcher's Online tab and the others join. The
room's server is the host's launcher, or a standalone one anyone can run:

```sh
revlink-server --bind 0.0.0.0:27480   # open this port for TCP and UDP
```

Players connect peer to peer; when that fails, traffic goes through the
server's relay. Nickname plus optional server and room passwords, no
accounts. Traffic is not encrypted: use a VPN if that matters to you.

## Building

```sh
cargo test --workspace
cargo build --release                     # Linux launcher, server, tools
# The programs that run inside the games are Windows programs, also on
# Linux (needs mingw-w64):
cargo build --release --target x86_64-pc-windows-gnu -p revlink -p revlink-play \
  -p revlink-server -p rl-inject -p rl-storebox -p wmhook -p aimeio -p rlhook
scripts/build-segatools.sh                # Initial D hooks; clone segatools and capnhook first (the script says where)
dist/make-linux-tar.sh                    # the Linux package
dist/make-windows-zip.sh                  # the Windows package (built on Linux)
```

The Rust version is pinned in `rust-toolchain.toml`. On Windows, build with
the GNU toolchain, not MSVC. Our Dolphin for F-Zero AX is the official
source plus the patches in `tools/dolphin/`, which explains how to build it.

Releases are built by GitHub Actions: raising `version` in `Cargo.toml` on
`main` produces a draft release with both packages and Dolphin's source.

## Layout

| Crate | What it is |
| --- | --- |
| `crates/app` | `revlink`, the launcher (egui) |
| `crates/core` | The game list, installed games, settings, cards, input, starting the games |
| `crates/proto`, `crates/net`, `crates/server` | Lobby protocol, the peer-to-peer tunnel, `revlink-server` |
| `crates/play` | `rl-play`: solo, host and join from the command line |
| `crates/title` | The network services the games expect (startup, billing, card database, game servers and saves) |
| `crates/inject` | `rl-inject.exe`: starts a game with a hook loaded |
| `crates/rlhook`, `crates/aimeio`, `crates/storebox` | Initial D: in-game hook, card reader, store server |
| `crates/wmhook` | Wangan Midnight: the in-game stand-in for the whole cabinet |

## Credits

Written by two developers, one on Linux and one on Windows.

Built on the work of others:

- [segatools](https://github.com/Project-HINATA/segatools-banafix) (public
  domain) and [capnhook](https://github.com/Project-HINATA/capnhook) (MIT),
  whose hooks run the Initial D games.
- [Dolphin](https://dolphin-emu.org) (GPL-2.0-or-later), and jurulz's
  [fzero-ax-lan](https://github.com/jurulz/fzero-ax-lan) patches for the
  Triforce cabinet link.
- Protocol facts documented by OpenParrot, minime, ARTEMiS and
  FFBArcadePlugin, credited in the code where they are used.

## Disclaimer

Revlink is not affiliated with or endorsed by SEGA, Bandai Namco or
Nintendo. Game names are trademarks of their owners and are used only to
say which games Revlink runs. Use it only with games you own.

## Licence

GPL-3.0-or-later (`LICENSE`).
