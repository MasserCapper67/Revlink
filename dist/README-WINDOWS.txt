revlink for Windows (early test build)
=========================================

You need
  1. Your own game dumps, each in its own folder (nothing of the games is
     included). The `games` folder here is always searched: put each
     game's folder in it, one level deep, e.g.
       games\WMMT6RR\wmn6r.exe ...
       games\FZeroAX\F-Zero AX (Japan) (Rev E).iso
     (for F-Zero AX: the Rev E disc image alone in a folder, any file name).
  2. For Wangan, two Microsoft runtimes that Windows does not include:
       Visual C++ 2010 x64 redistributable
         https://download.microsoft.com/download/1/6/5/165255E7-1014-4D0A-B094-B6A430A6BFFC/vcredist_x64.exe
       DirectX End-User Runtime, June 2010
         https://download.microsoft.com/download/8/4/A/84A35BF1-DAFE-4AE8-82AF-AD2AE20B6B14/directx_Jun2010_redist.exe
     (Without them the game closes at once with error 0xC0000135.)
     And a graphics card with Direct3D 11 (the game does not start in a
     basic VM).
  3. For F-Zero AX:
     - the Triforce boot firmware, segaboot.gcm: in the `bios` folder here
       if this package has one, else in %APPDATA%\revlink\data\bios;
     - our Dolphin build in the `dolphin` folder here (Dolphin.exe with its
       Sys folder). If the package has none, build it as described in
       tools\dolphin\README.md of the repository, or ask for the build.

First start
  - Unpack, keep everything in this folder together (the .exe and .dll
    files and the folders) and run revlink.exe.
  - Put your game folders into `games` (or set other folders in Settings)
    and press "Save and rescan" in Settings. The status line says how many
    games were found; the main menu lists them.
  - Windows may ask to let revlink through the firewall: allow private
    networks, and public ones if you play over the internet.

Wangan controls (keyboard; the Input tab can change them)
  W accelerator, S brake, A / D steer, Enter (hold a few seconds) touches the
  card, Q / E shift down / up, O changes the view, I welcomes or refuses
  rival cars, F1 test menu. Xbox pad: left stick steers, triggers are the
  pedals, bumpers shift, Y view, X rival cars.

Steering wheel, pedals, gearbox, force feedback
  Input > Wheel shows the devices found, a live wheel and pedals, and
  "Learn" buttons for axes, buttons and H-pattern gears (Gearbox tab).
  Force feedback (Wangan): centring, weight, hits and tyre vibration, with
  strengths under Input > Wheel > Force feedback. Set the wheel's own
  rotation to about 270 degrees in its software for the arcade feel.

Screen
  The game draws at 1360 x 768; revlink stretches it to fill the screen.

Playing together (two players; the host's port 27480 must be reachable)
  One player opens Play online > Host; the other chooses Join (same list or
  server address). Or from a terminal:
      rl-play.exe --game <game folder> host
      rl-play.exe --game <game folder> join <host-ip>:27480
  Each player's saves stay on their own PC.

Rival match without Japanese
  1. Host: start a Story race with rival cars welcome (red tag top right; I
     toggles it).
  2. Joiner: through the title, touch the card (hold Enter), pass the car
     screens; at the question about joining a shop battle choose the RIGHT
     (red) answer: D, then W within about 15 seconds.
  3. Both cabinets pick the course area and time of day, then race each other.

F-Zero AX
  The first start asks for the handle and pedal calibration after about a
  minute of "Motor Initializing.": move the steering both ways, tilt the
  handle up and down, press gas and brake, then Start. Keyboard: A/D steer,
  R/F handle, W/S gas and brake, P start, 3 coin, Space boost, C Z X V the
  views. With a pad: left stick steers, triggers are gas and brake, LB/RB
  the paddles; the cabinet controls take a pad button each (Input page).

Logs, if something fails: %APPDATA%\revlink\data\logs

Licences
  segatools (idzhook.dll, idachook.dll): public domain, segatools-LICENSE.txt.
  Dolphin (dolphin\): GPL-2.0-or-later. It is the official Dolphin source at
  the commit named in dolphin\source\README.md with the patches in
  dolphin\source\patches.
