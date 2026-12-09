//! Prepares and starts a game.
//!
//! Only segatools titles are supported so far, and of those only Initial D
//! Arcade Stage Zero. The game folder receives a few support files; each
//! one is recorded in `revlink-files.txt` so later runs know which files
//! they may overwrite and never touch anything else in the dump.

use crate::library::InstalledGame;
use crate::games::{GameInfo, Runner};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const MANIFEST: &str = "revlink-files.txt";
const INJECT_EXE: &str = "rl-inject.exe";
const AIMEIO_DLL: &str = "aimeio.dll";
const RLHOOK_DLL: &str = "rlhook.dll";
const IDZHOOK_DLL: &str = "idzhook.dll";
const IDACHOOK_DLL: &str = "idachook.dll";
const STOREBOX_EXE: &str = "rl-storebox.exe";
const WMHOOK_DLL: &str = "wmhook.dll";
pub use revlink_title::SERVICE_IP;

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("{0} cannot be launched yet: only Initial D Zero, Initial D THE ARCADE Season 5, Wangan Midnight 6RR and F-Zero AX are supported")]
    Unsupported(String),
    #[error("F-Zero AX runs on Windows and Linux only")]
    DolphinWindowsOnly,
    #[error(
        "Dolphin was not found; put our build in a `dolphin` folder next to the launcher \
         (or set REVLINK_DOLPHIN to its Dolphin.exe, or dolphin-emu on Linux)"
    )]
    NoDolphin,
    #[error(
        "the Sega boot file segaboot.gcm was not found; put it in a `bios` folder next to the \
         launcher or in the launcher's data folder, or name it in REVLINK_SEGABOOT"
    )]
    NoSegaboot,
    #[error("{0}")]
    Triforce(#[from] crate::triforce::TriforceError),
    #[error("the game folder is missing {0}")]
    MissingGameFile(String),
    #[error(
        "the Windows helper {0} was not found; build it with \
         `cargo build --release --target x86_64-pc-windows-gnu -p rl-inject -p aimeio -p rlhook`"
    )]
    MissingTool(&'static str),
    #[error("{0} is in the game folder but was not put there by revlink; move it away to continue")]
    ForeignFile(String),
    #[error("umu-run was not found; install umu-launcher to run games through Proton")]
    NoProtonRunner,
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("{0}")]
    Settings(String),
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> RunError + '_ {
    move |source| RunError::Io { path: path.to_owned(), source }
}

/// The Windows-side helper binaries.
#[derive(Debug, Clone)]
pub struct Tools {
    pub inject: PathBuf,
    pub aimeio: PathBuf,
    pub rlhook: PathBuf,
    /// `idzhook.dll` built from current segatools source
    /// (`scripts/build-segatools.sh`). It emulates the force-feedback
    /// board, which the hook shipped in game dumps does not; without it
    /// the game never leaves its wheel check. `None` falls back to the
    /// dump's own hook.
    pub idzhook: Option<PathBuf>,
    /// `idachook.dll` (Initial D THE ARCADE) built from segatools source.
    pub idachook: Option<PathBuf>,
    /// `rl-storebox.exe`, our stand-in for the shop's store server helper
    /// the game starts (and whose fullscreen status window misrenders under
    /// Proton). Without it the game runs the original from its dump.
    /// Experimental and off by default: it answers the UDP heartbeat only,
    /// so the game's network test still shows the main server link as BAD.
    /// Set `REVLINK_STANDIN_STOREBOX` to use it.
    pub storebox: Option<PathBuf>,
    /// `wmhook.dll`, the in-game stand-in for the Wangan Midnight cabinet.
    pub wmhook: Option<PathBuf>,
}

impl Tools {
    fn in_dir(dir: &Path) -> Option<Tools> {
        let tools = Tools {
            inject: dir.join(INJECT_EXE),
            aimeio: dir.join(AIMEIO_DLL),
            rlhook: dir.join(RLHOOK_DLL),
            idzhook: None,
            idachook: None,
            storebox: Some(dir.join(STOREBOX_EXE)).filter(|p| p.is_file()),
            wmhook: Some(dir.join(WMHOOK_DLL)).filter(|p| p.is_file()),
        };
        (tools.inject.is_file() && tools.aimeio.is_file() && tools.rlhook.is_file()).then_some(tools)
    }

    /// Looks in `$REVLINK_TOOLS`, next to the launcher, then in the
    /// cargo output folder of a development checkout.
    pub fn locate() -> Result<Tools, RunError> {
        let mut dirs: Vec<PathBuf> = std::env::var_os("REVLINK_TOOLS").map(PathBuf::from).into_iter().collect();
        if let Ok(exe) = std::env::current_exe() {
            for ancestor in exe.ancestors().skip(1).take(4) {
                dirs.push(ancestor.to_owned());
                dirs.push(ancestor.join("win64"));
                dirs.push(ancestor.join("x86_64-pc-windows-gnu").join("release"));
            }
        }
        let mut tools = dirs.iter().find_map(|d| Tools::in_dir(d)).ok_or(RunError::MissingTool(INJECT_EXE))?;
        tools.idachook = dirs
            .iter()
            .flat_map(|d| [d.join(IDACHOOK_DLL), d.join("third_party/bin/segatools").join(IDACHOOK_DLL)])
            .find(|p| p.is_file());
        tools.idzhook = dirs
            .iter()
            .flat_map(|d| [d.join(IDZHOOK_DLL), d.join("third_party/bin/segatools").join(IDZHOOK_DLL)])
            .find(|p| p.is_file());
        Ok(tools)
    }
}

/// How a path on this machine is spelled inside the game's Windows
/// environment: unchanged on Windows, under Wine's `Z:` drive elsewhere.
pub fn windows_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) { text.into_owned() } else { format!("Z:{}", text.replace('/', "\\")) }
}

#[derive(Debug, Clone, PartialEq)]
// DIP switch 1 is on in the generated file: this is the shop's main
// cabinet. With it off the cabinet is a satellite, which stops with a
// clock error (8114) when there is no main cabinet on the LAN.
pub struct SegatoolsConfig {
    pub amfs: String,
    pub appdata: String,
    pub option: String,
    pub aime_card: String,
    /// Pad, wheel or keyboard; decides the `[io3]`, `[xinput]` and `[dinput]` sections.
    pub input: crate::input::InputConfig,
    /// AMEX "MAIN ID" (keychip serial). Left to the hook's default unless
    /// `REVLINK_SERIAL_NO` is set, which two cabinets on one machine need.
    pub serial_no: Option<String>,
    /// Last number of the cabinet's made-up network address (segatools'
    /// default is 11). Two cabinets in one room need different ones.
    pub addr_suffix: Option<u8>,
    /// Run the game in a window instead of fullscreen (`REVLINK_WINDOWED=1`),
    /// so two cabinets can share a screen.
    pub windowed: bool,
}

impl SegatoolsConfig {
    pub fn render(&self) -> String {
        format!(
            "; Written by revlink. Changes are overwritten on every launch.\r\n\
             [vfs]\r\namfs={}\r\nappdata={}\r\noption={}\r\n\r\n\
             [dns]\r\ndefault={SERVICE_IP}\r\n\r\n\
             [netenv]\r\nenable=1\r\n{suffix}\r\n\
             [keychip]\r\nsubnet=192.168.100.0\r\n\r\n\
             {ds}\
             [gpio]\r\ndipsw1=1\r\n\r\n\
             [aime]\r\nenable=1\r\naimePath={}\r\nscan=0x0D\r\n\r\n\
             [ffb]\r\nenable=1\r\n\r\n\
             {input}{gfx}",
            self.amfs, self.appdata, self.option, self.aime_card,
            input = self.input.render_ini(),
            suffix = self.addr_suffix.map(|n| format!("addrSuffix={n}\r\n")).unwrap_or_default(),
            ds = self.serial_no.as_ref().map(|s| format!("[ds]\r\nserialNo={s}\r\n\r\n")).unwrap_or_default(),
            gfx = gfx_section(self.windowed, cfg!(windows))
        )
    }
}

/// The `[gfx]` part of segatools.ini. On Windows a fullscreen game runs
/// without segatools' DXGI/D3D11 wrappers: a crash dump from Windows 11
/// (build 26200) showed the game failing fast (0xc0000409, code 0xa) with
/// those wrappers in the call path. Whether they are the cause is not
/// proven; this is the test. Under Wine they work and stay on.
fn gfx_section(windowed: bool, on_windows: bool) -> &'static str {
    if windowed {
        "\r\n[gfx]\r\nenable=1\r\nwindowed=1\r\nframed=0\r\n"
    } else if on_windows {
        "\r\n[gfx]\r\nenable=0\r\n"
    } else {
        ""
    }
}

/// Files revlink has placed in a game folder.
struct Manifest {
    path: PathBuf,
    files: Vec<String>,
}

impl Manifest {
    fn load(game_dir: &Path) -> Manifest {
        let path = game_dir.join(MANIFEST);
        let files = fs::read_to_string(&path)
            .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_owned).collect())
            .unwrap_or_default();
        Manifest { path, files }
    }

    /// Writes `name` in the game folder, refusing to replace a file that
    /// exists but is not ours.
    fn write(&mut self, game_dir: &Path, name: &str, contents: &[u8]) -> Result<(), RunError> {
        let target = game_dir.join(name);
        let owned = self.files.iter().any(|f| f == name);
        if target.exists() && !owned {
            return Err(RunError::ForeignFile(name.to_owned()));
        }
        if !owned {
            // Record ownership before creating the file, so a crash in
            // between can never leave an unowned file of ours behind.
            self.files.push(name.to_owned());
            fs::write(&self.path, self.files.join("\n") + "\n").map_err(io_err(&self.path))?;
        }
        if fs::read(&target).is_ok_and(|current| current == contents) {
            return Ok(());
        }
        fs::write(&target, contents).map_err(io_err(&target))
    }
}

fn ensure_dir(path: &Path) -> Result<(), RunError> {
    fs::create_dir_all(path).map_err(io_err(path))
}

/// Creates the player's card on first use: 20 random decimal digits.
fn ensure_card(path: &Path) -> Result<(), RunError> {
    if path.is_file() {
        return Ok(());
    }
    let code: String = (0..20).map(|_| char::from(b'0' + rand::random_range(0..10u8))).collect();
    fs::write(path, code + "\n").map_err(io_err(path))
}

/// The newest GE-Proton in Steam's compatibility tools folders, if any.
fn local_proton() -> Option<PathBuf> {
    // Explicit choice (a folder with a `proton` script) wins.
    if let Some(p) = std::env::var_os("REVLINK_PROTON").map(PathBuf::from).filter(|p| p.join("proton").is_file()) {
        return Some(p);
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let mut found: Vec<PathBuf> = [".local/share/Steam/compatibilitytools.d", ".steam/steam/compatibilitytools.d"]
        .iter()
        .filter_map(|d| fs::read_dir(home.join(d)).ok())
        .flat_map(|rd| rd.flatten().map(|e| e.path()))
        .filter(|p| p.join("proton").is_file())
        .collect();
    found.sort_by_key(|p| p.file_name().map(|n| n.to_owned()));
    found.pop()
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(name)).find(|p| p.is_file())
}

/// A ready-to-spawn command plus where its output goes.
#[derive(Debug)]
pub struct Launch {
    pub command: Command,
    pub log: PathBuf,
    /// Keeps other starts from this game folder out while the game runs;
    /// the caller holds it for as long as the game does.
    pub lock: Option<crate::cabinet::CabinetLock>,
}

impl Launch {
    /// Points the game at local network services: `port_map` is a
    /// `from=to` list as understood by `rlhook.dll`.
    pub fn with_port_map(mut self, port_map: &str) -> Launch {
        self.command.env("REVLINK_PORTMAP", port_map).env("REVLINK_SERVICE_IP", SERVICE_IP);
        self
    }

    /// Starts the game. The cabinet lock (if any) comes back with the child
    /// and must be kept until the game has ended.
    pub fn spawn(mut self) -> Result<(Child, Option<crate::cabinet::CabinetLock>), RunError> {
        let log = fs::File::create(&self.log).map_err(io_err(&self.log))?;
        let err = log.try_clone().map_err(io_err(&self.log))?;
        // Its own process group, so `stop` can signal the whole tree
        // (umu-run, the Proton container and everything inside it).
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut self.command, 0);
        let child = self
            .command
            .stdin(Stdio::null())
            .stdout(log)
            .stderr(err)
            .spawn()
            .map_err(|source| RunError::Io { path: self.command.get_program().into(), source })?;
        if let Some(lock) = &self.lock {
            lock.set_game(child.id());
        }
        Ok((child, self.lock.take()))
    }
}

/// Ends a game started by [`Launch::spawn`], including helper processes.
/// The caller still reaps `child` (`wait`/`try_wait`) afterwards.
pub fn stop(child: &mut Child) {
    #[cfg(unix)]
    {
        // Killing only the direct child would orphan the container with
        // the game still running inside it; signal the group instead.
        let group = format!("-{}", child.id());
        let signalled = Command::new("kill").args(["-TERM", "--", &group]).status().is_ok_and(|s| s.success());
        if signalled {
            return;
        }
    }
    // On Windows the injector's job object takes the game down with it.
    let _ = child.kill();
}

/// Like [`stop`], then waits (up to 10 s) for `child` to end and forces the
/// whole group down if it does not, so nothing is still writing when the
/// caller lets the folder go.
pub fn stop_and_wait(child: &mut Child) {
    stop(child);
    for _ in 0..100 {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill").args(["-KILL", "--", &format!("-{}", child.id())]).status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Our own daemon settings, loaded after the game's so they win. The main
/// cabinet doubles as the shop's download server, and that module's
/// fetcher cannot start here (it throws during daemon start-up), so it is
/// switched off.
const DAEMON_OVERRIDES: &str = "config_revlink.json";
const DAEMON_OVERRIDES_JSON: &str = "{\n\t\"net_delivery\" :\n\t{\n\t\t\"enable\" : false\n\t}\n}\n";

const IDZ_DAEMON_CONFIGS: [&str; 7] = [
    "configDHCP_Final_Common.json",
    "configDHCP_Final_JP.json",
    "configDHCP_Final_JP_ST1.json",
    "configDHCP_Final_JP_ST2.json",
    "configDHCP_Final_EX.json",
    "configDHCP_Final_EX_ST1.json",
    "configDHCP_Final_EX_ST2.json",
];

fn require(game_dir: &Path, relative: &str) -> Result<PathBuf, RunError> {
    let path = relative.split('/').fold(game_dir.to_owned(), |p, s| p.join(s));
    if path.exists() { Ok(path) } else { Err(RunError::MissingGameFile(relative.to_owned())) }
}

/// Installs the support files for Initial D Zero and returns the arguments
/// for `rl-inject`. Split from [`prepare`] so it can be tested without
/// Proton.
fn prepare_idz(
    game_dir: &Path,
    data_dir: &Path,
    tools: &Tools,
    device_files: &[DeviceFile<'_>],
    options: &LaunchOptions,
) -> Result<Vec<String>, RunError> {
    for file in ["amdaemon.exe", "InitialD0_DX11_Nu.exe"] {
        require(game_dir, file)?;
    }
    if tools.idzhook.is_none() {
        require(game_dir, IDZHOOK_DLL)?;
        require(game_dir, "idzio.dll")?;
    }
    // The ICF files identify the installed game version to the game itself.
    // Dumps of this game keep them in a folder of that name (part of the
    // dump, not of TeknoParrot's program).
    let amfs = require(game_dir, "TeknoParrot/AMFS")?;
    require(game_dir, "TeknoParrot/AMFS/ICF1")?;

    let (appdata, option) = (data_dir.join("appdata"), data_dir.join("option"));
    ensure_dir(&appdata)?;
    ensure_dir(&option)?;
    // The hook keeps its SRAM and EEPROM images here, relative to the game.
    ensure_dir(&game_dir.join("DEVICE"))?;
    let card = data_dir.join("aime.txt");
    ensure_card(&card)?;

    let config = SegatoolsConfig {
        amfs: windows_path(&amfs),
        appdata: windows_path(&appdata),
        option: windows_path(&option),
        aime_card: windows_path(&card),
        input: options.input.clone(),
        serial_no: options.serial_no.clone(),
        addr_suffix: options.addr_suffix,
        windowed: options.windowed,
    };
    let mut manifest = Manifest::load(game_dir);
    manifest.write(game_dir, "segatools.ini", config.render().as_bytes())?;
    if tools.idzhook.is_none() {
        // The dump's hook has no card reader of its own; ours is built in
        // to the current one.
        let aimeio = fs::read(&tools.aimeio).map_err(io_err(&tools.aimeio))?;
        manifest.write(game_dir, AIMEIO_DLL, &aimeio)?;
    }
    manifest.write(game_dir, DAEMON_OVERRIDES, DAEMON_OVERRIDES_JSON.as_bytes())?;
    for file in device_files {
        manifest.write(game_dir, &format!("DEVICE/{}", file.name), file.contents)?;
    }

    // segatools first, then our own hook from where it is installed.
    let idzhook = tools.idzhook.as_deref().map_or(IDZHOOK_DLL.to_owned(), windows_path);
    let mut args: Vec<String> = vec!["-k".into(), idzhook, "-k".into(), windows_path(&tools.rlhook)];
    args.extend(["--", "bg", "amdaemon.exe", "-c"].map(String::from));
    args.extend(IDZ_DAEMON_CONFIGS.iter().filter(|c| game_dir.join(c).is_file()).map(|c| c.to_string()));
    args.push(DAEMON_OVERRIDES.to_owned());
    args.extend(["--", "fg", "InitialD0_DX11_Nu.exe", "-m"].map(String::from));
    Ok(args)
}

/// A file the security hook reads from the game's `DEVICE` folder, such as
/// the billing public key.
#[derive(Debug, Clone, Copy)]
pub struct DeviceFile<'a> {
    pub name: &'a str,
    pub contents: &'a [u8],
}

/// Keychip serial of the first and the second cabinet of a pair. The seat a
/// cabinet takes at a paired game is decided by the last digit.
pub const SERIAL_SEAT_1: &str = "AAVE-01A99999999";
pub const SERIAL_SEAT_2: &str = "AAVE-01A99999998";

/// Per-launch choices that are not part of the game's own setup.
#[derive(Debug, Clone, Default)]
pub struct LaunchOptions {
    /// Seat at an online pair (1 or 2); 0 plays alone, like seat 1.
    pub seat: u8,
    /// Keychip serial; `None` keeps the hook's default (seat 1).
    pub serial_no: Option<String>,
    /// Last number of the cabinet's network address; `None` keeps 11.
    pub addr_suffix: Option<u8>,
    /// Run in a window instead of full screen.
    pub windowed: bool,
    /// Loopback port of the program carrying the cabinets' traffic to the
    /// other player (online play). `None` plays alone.
    pub bridge_port: Option<u16>,
    /// Pad, wheel or keyboard settings.
    pub input: crate::input::InputConfig,
    /// Which saved cabinet settings the game starts with.
    pub slot: crate::cabinet::Slot,
    /// Window size and frame limit for the game's own settings file.
    pub display: crate::gameini::DisplaySettings,
    /// F-Zero AX only: this cabinet's number (0 based) and how many cabinets
    /// are linked. `None` plays alone.
    pub cabinet_link: Option<(u8, u8)>,
    /// F-Zero AX: the other cabinets are on other PCs, reached through
    /// the link proxy, instead of on this PC's loopback addresses.
    pub cabinet_online: bool,
}

impl LaunchOptions {
    /// Developer overrides from the environment, for testing two cabinets on
    /// one machine: `REVLINK_SERIAL_NO`, `REVLINK_WINDOWED=1`.
    pub fn from_env() -> LaunchOptions {
        LaunchOptions {
            seat: 0,
            serial_no: std::env::var("REVLINK_SERIAL_NO").ok().filter(|s| !s.is_empty()),
            addr_suffix: std::env::var("REVLINK_ADDR_SUFFIX").ok().and_then(|s| s.parse::<u8>().ok()).filter(|n| (1..=254).contains(n)),
            windowed: std::env::var("REVLINK_WINDOWED").is_ok_and(|v| v == "1"),
            bridge_port: None,
            input: crate::input::InputConfig::default(),
            slot: crate::cabinet::Slot::Solo,
            // `REVLINK_RENDER_SIZE=WxH`: the picture resolution (tests).
            display: crate::gameini::DisplaySettings {
                render: std::env::var("REVLINK_RENDER_SIZE").ok().and_then(|v| {
                    let (w, h) = v.split_once('x')?;
                    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
                }),
                ..crate::gameini::DisplaySettings::default()
            },
            cabinet_link: None,
            cabinet_online: false,
        }
    }

    /// Options for seat `seat` (1 or 2) of an online pair.
    pub fn for_seat(seat: u8, bridge_port: u16) -> LaunchOptions {
        LaunchOptions {
            seat,
            serial_no: Some(if seat >= 2 { SERIAL_SEAT_2 } else { SERIAL_SEAT_1 }.to_owned()),
            // Both seats keep segatools' address (.11): giving seat 2 `.12`
            // did not change the game's "A1" label and made it fail with
            // error 8306 (server machine not recognised).
            bridge_port: Some(bridge_port),
            slot: crate::cabinet::Slot::for_seat(seat),
            ..LaunchOptions::from_env()
        }
    }
}

/// Gets `game` ready and builds the command that runs it, playing alone.
pub fn prepare(
    game: &InstalledGame,
    info: &GameInfo,
    data_root: &Path,
    device_files: &[DeviceFile<'_>],
) -> Result<Launch, RunError> {
    prepare_with(game, info, data_root, device_files, &LaunchOptions::from_env())
}

/// Gets `game` ready and builds the command that runs it. `data_root` is
/// the launcher's data folder; per-game state lives beneath it.
pub fn prepare_with(
    game: &InstalledGame,
    info: &GameInfo,
    data_root: &Path,
    device_files: &[DeviceFile<'_>],
    options: &LaunchOptions,
) -> Result<Launch, RunError> {
    if info.runner != Runner::Idz {
        return Err(RunError::Unsupported(info.display_name().to_owned()));
    }
    let tools = Tools::locate()?;
    let data_dir = data_root.join("games").join(&game.id);
    ensure_dir(&data_dir)?;
    // Nothing in the game folder is touched before this start owns it.
    let lock = crate::cabinet::lock(&game.dir, &data_root.join("cabinet")).map_err(|e| RunError::Settings(e.to_string()))?;
    crate::oldname::move_game_files(&game.dir).map_err(io_err(&game.dir))?;
    let args = prepare_idz(&game.dir, &data_dir, &tools, device_files, options)?;
    // The launch is valid; now the cabinet settings of this way of playing,
    // then the display settings. A display problem must not stop the game.
    let cabinet_outcome = crate::cabinet::switch(&lock, &game.dir, options.slot).map_err(|e| RunError::Settings(e.to_string()))?;
    let display_result = crate::gameini::apply(&game.dir, &options.display);
    // Whether the game now limits its own frame rate (SYNCMODE = 1).
    let game_limits = fs::read(game.dir.join(crate::gameini::GAME_INI))
        .ok()
        .and_then(|b| crate::gameini::get_number(&b, "DebugSetting", "SYNCMODE"))
        == Some(1);

    let mut command = if cfg!(windows) {
        Command::new(&tools.inject)
    } else {
        let prefix = data_root.join("prefix");
        ensure_dir(&prefix)?;
        let mut c = Command::new(find_in_path("umu-run").ok_or(RunError::NoProtonRunner)?);
        c.arg(&tools.inject);
        c.env("WINEPREFIX", prefix).env("GAMEID", "0");
        // `cargo run` points this at the build folders and the Rust toolchain.
        // Inside Proton's container it breaks the graphics setup (an X GLX
        // error, and the game never opens a window).
        c.env_remove("LD_LIBRARY_PATH");
        // The games were built for 60 Hz cabinets. With the game's own frame
        // limit on (SYNCMODE = 1) it holds 60 by itself, measured on a 144 Hz
        // screen with DXVK's cap lifted. Without it, DXVK's limiter holds
        // them at 60 (a user's own setting wins).
        if !game_limits && options.display.frame_limit != Some(false) && std::env::var_os("DXVK_FRAME_RATE").is_none() {
            c.env("DXVK_FRAME_RATE", "60");
        }
        // Without a local build, umu fetches the latest GE-Proton itself.
        c.env("PROTONPATH", local_proton().map_or("GE-Proton".into(), PathBuf::into_os_string));
        c
    };
    let logs = data_root.join("logs");
    ensure_dir(&logs)?;
    // What this start was set up as, for anyone reading logs afterwards.
    let note = format!(
        "serial={} addrSuffix={} bridge={} windowed={} cabinet={}/{:?} frameLimit={} display={}\n",
        options.serial_no.as_deref().unwrap_or("default"),
        options.addr_suffix.map_or("default".to_owned(), |n| n.to_string()),
        options.bridge_port.map_or("none".to_owned(), |p| p.to_string()),
        options.windowed,
        options.slot.name(),
        cabinet_outcome,
        game_limits,
        match &display_result {
            Ok(true) => "changed".to_owned(),
            Ok(false) => "unchanged".to_owned(),
            Err(e) => format!("not applied ({e})"),
        }
    );
    let _ = fs::write(logs.join("launch.log"), note);
    command.args(args).current_dir(&game.dir).env("REVLINK_HOOK_LOG", windows_path(&logs.join("hook.log")))
        .env("REVLINK_CHILD_LOG_DIR", windows_path(&logs));
    // A fullscreen game runs without segatools' graphics hook on Windows
    // (see `gfx_section`), and that hook was what made it DPI aware;
    // rlhook does that instead.
    if cfg!(windows) {
        command.env("REVLINK_DPI_AWARE", "1");
    }
    // Study aid, off unless asked for: the game's datagrams (and TCP
    // payloads with REVLINK_CAPTURE_TCP) go to logs/capture.log.
    if std::env::var_os("REVLINK_CAPTURE").is_some() {
        command.env("REVLINK_CAPTURE_LOG", windows_path(&logs.join("capture.log")));
    }
    if let Some(port) = options.bridge_port {
        command.env("REVLINK_BRIDGE", format!("127.0.0.1:{port}"));
    }
    if options.input.device == crate::input::Device::Keyboard {
        command.env("REVLINK_KEYBOARD_PAD", "1").env("REVLINK_KEYMAP", options.input.keyboard.to_env());
    }
    if let Some(storebox) = tools.storebox.as_ref().filter(|_| std::env::var_os("REVLINK_STANDIN_STOREBOX").is_some()) {
        command.env("REVLINK_STOREBOX", windows_path(storebox));
    }
    Ok(Launch { command, log: logs.join(format!("{}.log", game.id)), lock: Some(lock) })
}

/// Gets Initial D THE ARCADE ready and builds the command that runs it:
/// `amdaemon` and the game, both with segatools' `idachook.dll` and our
/// `rlhook.dll`, from `amdaemon`'s folder as the cabinet does. Our files
/// in the dump are tracked like Initial D Zero's; the game's data, card and
/// user folder live in our data folder.
pub fn prepare_idac(game: &InstalledGame, data_root: &Path, device_files: &[DeviceFile<'_>], options: &LaunchOptions) -> Result<Launch, RunError> {
    use crate::idac;
    let tools = Tools::locate()?;
    let hook = tools.idachook.clone().ok_or(RunError::MissingTool(IDACHOOK_DLL))?;
    let daemon_dir = require(&game.dir, idac::DAEMON_DIR)?;
    require(&game.dir, &format!("{}/amdaemon.exe", idac::DAEMON_DIR))?;
    require(&game.dir, idac::GAME_EXE_PATH)?;
    let data_dir = data_root.join("games").join(&game.id);
    // Two starts of this game folder would overwrite each other's files.
    let lock = crate::cabinet::lock(&game.dir, &data_root.join("cabinet")).map_err(|e| RunError::Settings(e.to_string()))?;
    crate::oldname::move_game_files(&game.dir).map_err(io_err(&game.dir))?;
    let (amfs, appdata, option, user) = (data_dir.join("amfs"), data_dir.join("appdata"), data_dir.join("option"), data_dir.join("userdata"));
    for dir in [&amfs, &appdata, &option, &user] {
        ensure_dir(dir)?;
    }
    let card = data_dir.join("aime.txt");
    ensure_card(&card)?;
    let mut input = options.input.clone();
    // Only where names can be looked up (Linux): elsewhere an unresolved
    // name would hide a connected wheel, so names stay as typed.
    let missing = if input.device == crate::input::Device::Wheel && cfg!(target_os = "linux") {
        input.wheel.fill_names_from_ids(crate::input::usb_product_name)
    } else {
        Vec::new()
    };
    let ini = idac::SegatoolsIni {
        amfs: windows_path(&amfs),
        appdata: windows_path(&appdata),
        option: windows_path(&option),
        aime_card: windows_path(&card),
        service_ip: SERVICE_IP.to_owned(),
        input: input.clone(),
    };
    let mut manifest = Manifest::load(&game.dir);
    manifest.write(&game.dir, &format!("{}/segatools.ini", idac::DAEMON_DIR), ini.render().as_bytes())?;
    manifest.write(&game.dir, &format!("{}/{}", idac::DAEMON_DIR, idac::DAEMON_OVERRIDES), idac::DAEMON_OVERRIDES_JSON.as_bytes())?;
    // The security hook reads the billing key and CA from DEVICE beside amdaemon.
    ensure_dir(&daemon_dir.join("DEVICE"))?;
    for file in device_files {
        manifest.write(&game.dir, &format!("{}/DEVICE/{}", idac::DAEMON_DIR, file.name), file.contents)?;
    }

    let mut command = if cfg!(windows) {
        Command::new(&tools.inject)
    } else {
        let prefix = data_root.join("prefix-idac");
        ensure_dir(&prefix)?;
        let mut c = Command::new(find_in_path("umu-run").ok_or(RunError::NoProtonRunner)?);
        c.arg(&tools.inject);
        c.env("WINEPREFIX", prefix).env("GAMEID", "0");
        c.env_remove("LD_LIBRARY_PATH");
        c.env("PROTONPATH", local_proton().map_or("GE-Proton".into(), PathBuf::into_os_string));
        c
    };
    let logs = data_root.join("logs");
    ensure_dir(&logs)?;
    let _ = fs::write(
        logs.join("launch.log"),
        format!(
            "input={:?} wheel={:?} pedals={:?} shifter={:?}{}\n",
            input.device,
            input.wheel.device_name,
            input.wheel.pedals_name,
            input.wheel.shifter_name,
            if missing.is_empty() { String::new() } else { format!(" (picked but not connected: {})", missing.join(", ")) }
        ),
    );
    let mut args: Vec<String> = vec!["-k".into(), windows_path(&hook), "-k".into(), windows_path(&tools.rlhook)];
    args.extend(["--", "bg", "amdaemon.exe", "-c"].map(String::from));
    args.extend(idac::DAEMON_CONFIGS.iter().filter(|c| daemon_dir.join(c).is_file()).map(|c| c.to_string()));
    args.push(idac::DAEMON_OVERRIDES.to_owned());
    args.extend(["--", "fg", idac::GAME_EXE].map(String::from));
    // The cabinet's own arguments (App/DAC/boot.bat), English culture.
    args.extend([
        "-culture=en".to_owned(),
        "-launch=Cabinet".to_owned(),
        format!("ABSLOG={}", windows_path(&logs.join("GameProject.log"))),
        "-Master".to_owned(),
        format!("-UserDir={}", windows_path(&user)),
        "-NotInstalled".to_owned(),
        "-UNATTENDED".to_owned(),
    ]);
    command
        .args(args)
        .current_dir(&daemon_dir)
        .env("REVLINK_HOOK_LOG", windows_path(&logs.join("hook.log")))
        .env("REVLINK_CHILD_LOG_DIR", windows_path(&logs));
    if options.input.device == crate::input::Device::Keyboard {
        command.env("REVLINK_KEYBOARD_PAD", "1").env("REVLINK_KEYMAP", options.input.keyboard.to_env());
    }
    Ok(Launch { command, log: logs.join(format!("{}.log", game.id)), lock: Some(lock) })
}

/// What the Wangan game server tells the hook about itself.
#[derive(Debug, Clone)]
pub struct WmServices {
    /// The local CA as a PEM file: the game's own copy of its trust anchor
    /// is replaced by this one while it runs.
    pub ca_pem: PathBuf,
    /// Loopback port of the game server.
    pub port: u16,
}

/// A folder next to our own data that looks like the game folder (every
/// entry a link to the real one), so what the game writes beside itself
/// never lands in the dump. Windows cannot link without privileges; there
/// the game runs in its own folder.
fn work_folder(game_dir: &Path, work: &Path) -> Result<PathBuf, RunError> {
    if cfg!(windows) {
        return Ok(game_dir.to_owned());
    }
    ensure_dir(work)?;
    // Links must not depend on the folder we were started from.
    #[cfg(unix)]
    let game_dir = &fs::canonicalize(game_dir).map_err(io_err(game_dir))?;
    #[cfg(unix)]
    for entry in fs::read_dir(game_dir).map_err(io_err(game_dir))?.flatten() {
        let link = work.join(entry.file_name());
        // A link whose target went away is replaced; anything else is the
        // game's own output and stays.
        if link.is_symlink() && !link.exists() {
            let _ = fs::remove_file(&link);
        }
        if !link.exists() && !link.is_symlink() {
            std::os::unix::fs::symlink(entry.path(), &link).map_err(io_err(&link))?;
        }
    }
    Ok(work.to_owned())
}

/// The link node and the dongle serial of a seat (1 to 4). The serial's
/// last digit is the cabinet's board number, node + 1.
fn wangan_identity(seat: u8) -> (u8, String) {
    let node = seat.clamp(1, 4) - 1;
    (node, format!("28500350000{}", node + 1))
}

/// The window Wangan runs in: the size chosen in the launcher; failing that,
/// a windowed run (a test, or two cabinets on one screen) gets a default
/// one. `None` is full screen.
fn wangan_window(options: &LaunchOptions) -> Option<(u32, u32)> {
    options.display.window.or_else(|| options.windowed.then_some(if options.seat > 0 { (960, 540) } else { (1280, 720) }))
}

/// Gets Wangan Midnight Maximum Tune 6RR ready and builds the command that
/// runs it with `wmhook.dll` loaded. Nothing is written to the game folder.
pub fn prepare_wangan(game: &InstalledGame, data_root: &Path, services: &WmServices, options: &LaunchOptions) -> Result<Launch, RunError> {
    let tools = Tools::locate()?;
    let wmhook = tools.wmhook.clone().ok_or(RunError::MissingTool(WMHOOK_DLL))?;
    let data_dir = data_root.join("games").join(&game.id);
    ensure_dir(&data_dir)?;
    // A second game on this machine (a test) plays with its own card, so the
    // two do not share one save.
    let card = data_dir.join(match std::env::var("REVLINK_PREFIX_SUFFIX") {
        Ok(suffix) if !suffix.is_empty() => format!("aime-{suffix}.txt"),
        _ => "aime.txt".to_owned(),
    });
    ensure_card(&card)?;
    let work = work_folder(&game.dir, &data_dir.join("work"))?;
    let exe_name = game.executable.file_name().ok_or_else(|| RunError::MissingGameFile("game executable".into()))?;
    let exe = work.join(exe_name);

    let mut command = if cfg!(windows) {
        Command::new(&tools.inject)
    } else {
        // A second game on the same machine (testing a match alone) needs its own prefix.
        let prefix = data_root.join(match std::env::var("REVLINK_PREFIX_SUFFIX") {
            Ok(suffix) if !suffix.is_empty() => format!("prefix-wangan-{suffix}"),
            _ => "prefix-wangan".to_owned(),
        });
        ensure_dir(&prefix)?;
        let mut c = Command::new(find_in_path("umu-run").ok_or(RunError::NoProtonRunner)?);
        // A chosen window size (or a windowed test) runs the game on a Wine
        // virtual desktop of that size; otherwise it takes the whole screen.
        if let Some((width, height)) = wangan_window(options) {
            c.arg("explorer").arg(format!("/desktop=revlink,{width}x{height}"));
        }
        c.arg(&tools.inject);
        c.env("WINEPREFIX", prefix).env("GAMEID", "0");
        c.env_remove("LD_LIBRARY_PATH");
        c.env("PROTONPATH", local_proton().map_or("GE-Proton".into(), PathBuf::into_os_string));
        // Wine's own debug output would swamp the game's log.
        if std::env::var_os("WINEDEBUG").is_none() {
            c.env("WINEDEBUG", "-all");
        }
        // The game was built for 60 Hz cabinets and has no limiter of its
        // own here: unlimited it runs the whole game too fast.
        if options.display.frame_limit != Some(false) && std::env::var_os("DXVK_FRAME_RATE").is_none() {
            c.env("DXVK_FRAME_RATE", "60");
        }
        c
    };
    let logs = data_root.join("logs");
    ensure_dir(&logs)?;
    command
        .args(["-k".to_owned(), windows_path(&wmhook), "--".to_owned(), "fg".to_owned()])
        .arg(&exe)
        .current_dir(&work)
        .env("REVLINK_HOOK_LOG", windows_path(&logs.join(if options.seat > 1 { format!("wmhook-seat{}.log", options.seat) } else { "wmhook.log".to_owned() })))
        .env("REVLINK_NET", "addr,fwd,term")
        .env("REVLINK_GAME_CA", windows_path(&services.ca_pem))
        .env("REVLINK_GAME_PORT", services.port.to_string())
        .env("REVLINK_CARD_FILE", windows_path(&card));
    if let Some(port) = options.bridge_port {
        command.env("REVLINK_BRIDGE", format!("127.0.0.1:{port}"));
    }
    command.env("REVLINK_KEYMAP", options.input.keyboard.to_env());
    // The size the hook makes the game draw at (the cabinet's is 1360 x 768).
    if let Some((width, height)) = options.display.render {
        command.env("REVLINK_RENDER_SIZE", format!("{width}x{height}"));
    }
    if options.input.device == crate::input::Device::Wheel {
        command.env("REVLINK_WHEEL", options.input.wheel.to_wangan_env());
    }
    // Cabinets that share a link need their own node (0 to 3) and serial.
    let (node, serial) = wangan_identity(options.seat);
    command.env("REVLINK_LINK_NODE", node.to_string()).env("REVLINK_DONGLE_SERIAL", serial);
    Ok(Launch { command, log: logs.join(format!("{}.log", game.id)), lock: None })
}

/// F-Zero AX: our Dolphin with a user folder of its own for this cabinet.
/// The disc image is only read; everything Dolphin writes goes to the folder.
pub fn prepare_triforce(game: &InstalledGame, data_root: &Path, options: &LaunchOptions) -> Result<Launch, RunError> {
    use crate::triforce;
    if !cfg!(any(windows, target_os = "linux")) {
        return Err(RunError::DolphinWindowsOnly);
    }
    let dolphin = triforce::find_dolphin().ok_or(RunError::NoDolphin)?;
    // Dolphin runs in its own folder, so every path it gets must be absolute.
    let dolphin = std::path::absolute(&dolphin).unwrap_or(dolphin);
    let image = std::path::absolute(&game.executable).unwrap_or_else(|_| game.executable.clone());
    let segaboot = triforce::find_segaboot(data_root).ok_or(RunError::NoSegaboot)?;
    let (number, links) = options.cabinet_link.unwrap_or((0, 1));
    let user = triforce::user_dir(data_root, number, links);
    ensure_dir(&user)?;
    // Two starts must not share one cabinet's folder.
    let lock = crate::cabinet::lock(&user, &data_root.join("cabinet")).map_err(|e| RunError::Settings(e.to_string()))?;
    let notes = triforce::prepare_user_dir(&user, &game.executable, &segaboot, &options.input, number, links, !options.windowed, options.cabinet_online)?;
    let logs = data_root.join("logs");
    ensure_dir(&logs)?;
    let names = triforce::device_names(&options.input);
    let mut note = format!(
        "dolphin={} user={} cabinet={}/{} windowed={} input={} wheel={:?} pedals={:?}\n",
        dolphin.display(),
        user.display(),
        number + 1,
        links,
        options.windowed,
        options.input.device.label(),
        names.wheel,
        names.pedals
    );
    for n in &notes {
        note += &format!("input: {n}\n");
    }
    // Cabinets that run together keep a log each.
    let suffix = if links >= 2 { format!("-cabinet{}", number + 1) } else { String::new() };
    let _ = fs::write(logs.join(format!("launch{suffix}.log")), note);
    let mut command = Command::new(&dolphin);
    let user = std::path::absolute(&user).unwrap_or(user);
    command.arg("-u").arg(&user).arg("-b").arg("-e").arg(&image);
    if let Some(dir) = dolphin.parent().filter(|d| !d.as_os_str().is_empty()) {
        command.current_dir(dir);
    }
    // A native Linux Dolphin must load the system's libraries, not the ones
    // of whatever started the launcher (cargo's toolchain, for one).
    #[cfg(unix)]
    command.env_remove("LD_LIBRARY_PATH");
    Ok(Launch { command, log: logs.join(format!("{}{suffix}.log", game.id)), lock: Some(lock) })
}

#[cfg(test)]
mod tests {
    #[test]
    fn netenv_section_carries_the_address_suffix() {
        let mut c = SegatoolsConfig {
            amfs: "a".into(), appdata: "b".into(), option: "c".into(), aime_card: "d".into(),
            input: Default::default(), serial_no: None, addr_suffix: None, windowed: false,
        };
        assert!(c.render().contains("[netenv]\r\nenable=1\r\n\r\n"));
        c.addr_suffix = Some(12);
        assert!(c.render().contains("[netenv]\r\nenable=1\r\naddrSuffix=12\r\n\r\n"));
    }

    #[test]
    fn seats_keep_the_default_address() {
        // Seat 2 on .12 broke the game (error 8306), so neither seat sets one
        // itself (only the developer's environment variable can).
        let from_env = LaunchOptions::from_env().addr_suffix;
        assert_eq!(LaunchOptions::for_seat(1, 5).addr_suffix, from_env);
        assert_eq!(LaunchOptions::for_seat(2, 5).addr_suffix, from_env);
        assert_eq!(LaunchOptions::default().addr_suffix, None);
    }

    #[test]
    fn gfx_hooks_are_off_only_for_fullscreen_on_windows() {
        assert_eq!(super::gfx_section(false, false), "");
        assert!(super::gfx_section(false, true).contains("enable=0"));
        assert!(super::gfx_section(true, true).contains("windowed=1"));
        assert!(super::gfx_section(true, false).contains("enable=1"));
    }

    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("revlink-run-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
        fn file(&self, relative: &str, contents: &str) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fake_install(s: &Scratch) -> (PathBuf, PathBuf, Tools) {
        for f in ["idzhook.dll", "idzio.dll", "amdaemon.exe", "InitialD0_DX11_Nu.exe", "TeknoParrot/AMFS/ICF1"] {
            s.file(&format!("game/{f}"), "x");
        }
        s.file("game/configDHCP_Final_Common.json", "{}");
        s.file("game/configDHCP_Final_EX.json", "{}");
        let tools = Tools {
            inject: s.file("tools/rl-inject.exe", "inject"),
            aimeio: s.file("tools/aimeio.dll", "v1"),
            rlhook: s.file("tools/rlhook.dll", "hook"),
            idzhook: None,
            idachook: None,
            storebox: None,
            wmhook: None,
        };
        (s.0.join("game"), s.0.join("data"), tools)
    }

    #[test]
    fn prepares_a_game_folder() {
        let s = Scratch::new("ok");
        let (game, data, tools) = fake_install(&s);
        let key = [DeviceFile { name: "billing.pub", contents: b"key" }];
        let args = prepare_idz(&game, &data, &tools, &key, &LaunchOptions::default()).unwrap();
        assert_eq!(fs::read(game.join("DEVICE").join("billing.pub")).unwrap(), b"key");
        assert_eq!(
            args.join(" "),
            format!(
                "-k idzhook.dll -k {} -- bg amdaemon.exe -c configDHCP_Final_Common.json \
                 configDHCP_Final_EX.json config_revlink.json -- fg InitialD0_DX11_Nu.exe -m",
                windows_path(&tools.rlhook)
            )
        );
        let ini = fs::read_to_string(game.join("segatools.ini")).unwrap();
        assert!(ini.contains(&format!("amfs={}", windows_path(&game.join("TeknoParrot").join("AMFS")))));
        assert!(ini.contains(&format!("aimePath={}", windows_path(&data.join("aime.txt")))));
        assert!(game.join("DEVICE").is_dir() && data.join("appdata").is_dir());
        assert_eq!(fs::read_to_string(game.join("aimeio.dll")).unwrap(), "v1");

        // The card is created once and then kept.
        let card = fs::read_to_string(data.join("aime.txt")).unwrap();
        assert!(card.trim().len() == 20 && card.trim().chars().all(|c| c.is_ascii_digit()));

        // A second run updates our own files and keeps the card.
        fs::write(&tools.aimeio, "v2").unwrap();
        prepare_idz(&game, &data, &tools, &key, &LaunchOptions::default()).unwrap();
        assert_eq!(fs::read_to_string(game.join("aimeio.dll")).unwrap(), "v2");
        assert_eq!(fs::read_to_string(data.join("aime.txt")).unwrap(), card);
        assert_eq!(fs::read_to_string(game.join(MANIFEST)).unwrap(), "segatools.ini\naimeio.dll\nconfig_revlink.json\nDEVICE/billing.pub\n");
    }

    #[test]
    fn prefers_a_locally_built_hook() {
        let s = Scratch::new("built");
        let (game, data, mut tools) = fake_install(&s);
        // The dump's own hook files are not needed then.
        fs::remove_file(game.join("idzhook.dll")).unwrap();
        fs::remove_file(game.join("idzio.dll")).unwrap();
        let built = s.file("built/idzhook.dll", "new");
        tools.idzhook = Some(built.clone());
        let args = prepare_idz(&game, &data, &tools, &[], &LaunchOptions::default()).unwrap();
        assert_eq!(args[..2], ["-k".to_owned(), windows_path(&built)]);
        assert!(!game.join("aimeio.dll").exists());
        assert!(fs::read_to_string(game.join("segatools.ini")).unwrap().contains("[ffb]\r\nenable=1"));
    }

    #[test]
    fn never_overwrites_files_it_does_not_own() {
        let s = Scratch::new("foreign");
        let (game, data, tools) = fake_install(&s);
        s.file("game/segatools.ini", "user config");
        match prepare_idz(&game, &data, &tools, &[], &LaunchOptions::default()) {
            Err(RunError::ForeignFile(name)) => assert_eq!(name, "segatools.ini"),
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert_eq!(fs::read_to_string(game.join("segatools.ini")).unwrap(), "user config");
        assert!(!game.join("aimeio.dll").exists());
    }

    #[test]
    fn reports_missing_game_files() {
        let s = Scratch::new("missing");
        let (game, data, tools) = fake_install(&s);
        fs::remove_file(game.join("TeknoParrot/AMFS/ICF1")).unwrap();
        match prepare_idz(&game, &data, &tools, &[], &LaunchOptions::default()) {
            Err(RunError::MissingGameFile(name)) => assert_eq!(name, "TeknoParrot/AMFS/ICF1"),
            other => panic!("expected a missing file, got {other:?}"),
        }
        assert!(!game.join("segatools.ini").exists());
    }

    #[test]
    fn wangan_window_follows_the_chosen_size() {
        let o = LaunchOptions::default();
        assert_eq!(wangan_window(&o), None);
        let windowed = LaunchOptions { windowed: true, ..o };
        assert_eq!(wangan_window(&windowed), Some((1280, 720)));
        let seat = LaunchOptions { seat: 2, ..windowed.clone() };
        assert_eq!(wangan_window(&seat), Some((960, 540)));
        let sized = LaunchOptions { display: crate::gameini::DisplaySettings { window: Some((1600, 900)), frame_limit: None, render: None }, ..seat };
        assert_eq!(wangan_window(&sized), Some((1600, 900)));
    }

    #[test]
    fn wangan_seats_get_their_own_node_and_serial() {
        assert_eq!(wangan_identity(0), (0, "285003500001".to_owned()));
        assert_eq!(wangan_identity(1), (0, "285003500001".to_owned()));
        assert_eq!(wangan_identity(2), (1, "285003500002".to_owned()));
        assert_eq!(wangan_identity(9), (3, "285003500004".to_owned()));
    }

    #[cfg(not(windows))]
    #[test]
    fn wine_paths() {
        assert_eq!(windows_path(Path::new("/home/u/My Games/idz")), "Z:\\home\\u\\My Games\\idz");
    }
}
