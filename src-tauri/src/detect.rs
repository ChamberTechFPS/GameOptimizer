//! What's installed and where: Steam, Epic, the Windows uninstall list, known folders,
//! the primary monitor, and running processes. Read-only. Other platforms get an empty PC
//! so the engine tests run on macOS.

use crate::catalog::{Game, Vars};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One snapshot of the PC, taken per scan or action.
#[derive(Default)]
pub struct Pc {
    /// Path tokens that exist on this PC, e.g. "documents" -> C:\Users\me\Documents.
    pub roots: HashMap<&'static str, PathBuf>,
    pub vars: Vars,
    /// Lowercase exe names of running processes.
    pub running: HashSet<String>,
    pub steam_libraries: Vec<PathBuf>,
    /// (AppName, DisplayName, InstallLocation) from Epic's launcher manifests.
    pub epic: Vec<(String, String, PathBuf)>,
    /// (DisplayName, InstallLocation) from the Windows uninstall list.
    pub uninstall: Vec<(String, Option<PathBuf>)>,
}

impl Pc {
    /// Where a game is installed and which launcher says so (None = the game's own launcher).
    /// Config-folder checks live in the engine.
    pub fn install_location(&self, game: &Game) -> Option<(PathBuf, Option<&'static str>)> {
        if let Some(id) = game.find.steam {
            for lib in &self.steam_libraries {
                let manifest = lib.join("steamapps").join(format!("appmanifest_{id}.acf"));
                if let Ok(text) = std::fs::read_to_string(&manifest) {
                    let dir = vdf_value(&text, "installdir").unwrap_or_default();
                    return Some((lib.join("steamapps").join("common").join(dir), Some("steam")));
                }
            }
        }
        if let Some(name) = &game.find.epic {
            let hit = self.epic.iter().find(|(app, display, _)| app.eq_ignore_ascii_case(name) || display.eq_ignore_ascii_case(name));
            if let Some((_, _, location)) = hit {
                return Some((location.clone(), Some("epic")));
            }
        }
        if let Some(name) = &game.find.uninstall {
            if let Some((_, location)) = self.uninstall.iter().find(|(display, _)| display.eq_ignore_ascii_case(name)) {
                // Some installers leave InstallLocation blank; the game is still there.
                return Some((location.clone().unwrap_or_default(), None));
            }
        }
        None
    }

    pub fn is_running(&self, game: &Game) -> bool {
        self.process_running(&game.process)
    }

    /// True when any exe from a game's `process` list (games/*.json) is in this snapshot.
    /// Snapshot names are lowercase; catalog names are compared the same way.
    pub fn process_running(&self, process: &[String]) -> bool {
        process.iter().any(|p| self.running.contains(&exe_key(p)))
    }

    /// One block per game whose exe is running. The message is what apply returns.
    pub fn apply_blocks(&self, games: &[Game]) -> Vec<ApplyBlock> {
        games.iter().filter_map(|g| self.apply_block(g)).collect()
    }

    pub fn apply_block(&self, game: &Game) -> Option<ApplyBlock> {
        self.is_running(game).then(|| ApplyBlock { slug: game.slug.clone(), message: close_before_applying(&game.name) })
    }
}

/// A game the UI must not apply while its exe is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyBlock {
    pub slug: String,
    pub message: String,
}

/// Shown on the Apply button and returned by apply, so both say the same thing.
pub fn close_before_applying(name: &str) -> String {
    format!("Close {name} before applying — the config can't be applied while the game is running.")
}

/// Lowercase exe name, the form `running_exes` stores.
fn exe_key(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Lowercase exe names of processes running right now. Empty off Windows.
pub fn running_exes() -> HashSet<String> {
    #[cfg(windows)]
    {
        windows::running_processes()
    }
    #[cfg(not(windows))]
    {
        HashSet::new()
    }
}

/// The primary monitor's mode and the CPU's core counts, without the game-install probes.
pub fn hardware() -> Vars {
    #[cfg(windows)]
    {
        windows::hardware()
    }
    #[cfg(not(windows))]
    {
        Vars::default()
    }
}

/// Install folder of each of `exes` found inside the player's library folders: the shallowest
/// folder up to four levels down that holds that exe, earlier libraries first. Four levels
/// covers a folder per launcher with that launcher's own layout inside, e.g.
/// D:\Games\Steam\steamapps\common\<game> and D:\Games\Epic Games\<game>.
/// One walk serves every exe and ends at the level where the last one turns up.
pub fn find_in_libraries(libs: &[PathBuf], exes: &[&str]) -> HashMap<String, PathBuf> {
    let mut found = HashMap::new();
    let mut missing = exes.to_vec();
    let mut level = libs.to_vec();
    for depth in 1..=4 {
        if missing.is_empty() {
            break;
        }
        level = each(&level, subfolders).into_iter().flatten().collect();
        let hits = each(&level, |dir| missing.iter().map(|exe| dir.join(exe).is_file()).collect::<Vec<_>>());
        for (dir, hits) in level.iter().zip(hits) {
            for (exe, _) in missing.iter().zip(hits).filter(|(_, hit)| *hit) {
                // A listing can name a folder Windows won't open by that name, e.g. "Game " with
                // a trailing space. Only folders that open the normal way count.
                if !found.contains_key(*exe) && dir.ancestors().take(depth).all(Path::is_dir) {
                    found.insert(exe.to_string(), dir.clone());
                }
            }
        }
        missing.retain(|exe| !found.contains_key(*exe));
    }
    found
}

/// Folders directly inside `dir`, links and junctions to folders included. The listing already
/// says what each entry is; only a link needs a second look.
fn subfolders(dir: &Path) -> Vec<PathBuf> {
    let is_dir = |e: &std::fs::DirEntry| e.file_type().is_ok_and(|t| t.is_dir() || (t.is_symlink() && e.path().is_dir()));
    std::fs::read_dir(dir).map(|it| it.flatten().filter(is_dir).map(|e| e.path()).collect()).unwrap_or_default()
}

/// `f` of every folder, in the same order. Long lists are split over a few threads, because
/// nearly all the time goes to waiting on one small file system call after another.
fn each<T: Send>(dirs: &[PathBuf], f: impl Fn(&Path) -> T + Sync) -> Vec<T> {
    const THREADS: usize = 8;
    if dirs.len() < 4 * THREADS {
        return dirs.iter().map(|d| f(d)).collect();
    }
    let run = |part: &[PathBuf]| part.iter().map(|d| f(d)).collect::<Vec<T>>();
    std::thread::scope(|s| {
        let parts: Vec<_> = dirs.chunks(dirs.len().div_ceil(THREADS)).map(|part| s.spawn(move || run(part))).collect();
        parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
    })
}

/// The quoted values on a VDF line, e.g. `"path"  "D:\\SteamLibrary"` -> ["path", "D:\SteamLibrary"].
fn vdf_tokens(line: &str) -> Vec<String> {
    line.split('"').skip(1).step_by(2).map(|t| t.replace("\\\\", "\\")).collect()
}

fn vdf_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| match vdf_tokens(l).as_slice() {
        [k, v] if k.eq_ignore_ascii_case(key) => Some(v.clone()),
        _ => None,
    })
}

/// Every Steam library folder, from libraryfolders.vdf (covers games on other drives).
#[cfg_attr(not(windows), allow(dead_code))] // used by the Windows probe and the tests
pub fn steam_libraries(steam: &Path) -> Vec<PathBuf> {
    let mut libs = vec![steam.to_path_buf()];
    if let Ok(text) = std::fs::read_to_string(steam.join("steamapps").join("libraryfolders.vdf")) {
        for line in text.lines() {
            if let [k, v] = vdf_tokens(line).as_slice() {
                if k.eq_ignore_ascii_case("path") && !libs.iter().any(|l| l.as_os_str().eq_ignore_ascii_case(v)) {
                    libs.push(PathBuf::from(v));
                }
            }
        }
    }
    libs
}

/// userdata folder of the most recently signed-in Steam account (not just the first one).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn steam_userdata(steam: &Path) -> Option<PathBuf> {
    let userdata = steam.join("userdata");
    if let Ok(text) = std::fs::read_to_string(steam.join("config").join("loginusers.vdf")) {
        let mut current: Option<u64> = None;
        for line in text.lines() {
            match vdf_tokens(line).as_slice() {
                [id] if id.len() == 17 && id.starts_with("7656119") => current = id.parse().ok(),
                [k, v] if k.eq_ignore_ascii_case("MostRecent") && v == "1" => {
                    // userdata folders use the 32-bit account id: SteamID64 minus the base.
                    let dir = current.and_then(|id| id.checked_sub(76_561_197_960_265_728)).map(|a| userdata.join(a.to_string()));
                    if let Some(dir) = dir.filter(|d| d.is_dir()) {
                        return Some(dir);
                    }
                }
                _ => {}
            }
        }
    }
    std::fs::read_dir(&userdata)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir() && p.file_name().is_some_and(|n| n != "0" && n.to_string_lossy().chars().all(|c| c.is_ascii_digit())))
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::core::GUID;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    use winreg::RegKey;

    pub(super) fn hardware() -> Vars {
        cpu_vars(display_vars())
    }

    impl Pc {
        pub fn probe() -> Pc {
            let mut pc = Pc { vars: hardware(), running: running_processes(), ..Pc::default() };
            use windows_sys::Win32::UI::Shell::{FOLDERID_Documents, FOLDERID_LocalAppData, FOLDERID_RoamingAppData, FOLDERID_SavedGames};
            for (token, id) in [
                ("localappdata", &FOLDERID_LocalAppData),
                ("appdata", &FOLDERID_RoamingAppData),
                ("documents", &FOLDERID_Documents), // follows OneDrive redirection
                ("savedgames", &FOLDERID_SavedGames),
            ] {
                if let Some(p) = known_folder(id) {
                    pc.roots.insert(token, p);
                }
            }
            if let Some(steam) = steam_root() {
                pc.steam_libraries = steam_libraries(&steam);
                if let Some(u) = steam_userdata(&steam) {
                    pc.roots.insert("steamuserdata", u);
                }
            }
            pc.epic = epic_installs();
            pc.uninstall = uninstall_list();
            pc
        }
    }

    fn known_folder(id: &GUID) -> Option<PathBuf> {
        use windows_sys::Win32::System::Com::CoTaskMemFree;
        use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
        let mut raw = std::ptr::null_mut();
        // SAFETY: documented out-pointer API; the buffer is freed with CoTaskMemFree either way.
        unsafe {
            let ok = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut raw) == 0 && !raw.is_null();
            let path = ok.then(|| {
                let len = (0..).take_while(|&i| *raw.add(i) != 0).count();
                PathBuf::from(OsString::from_wide(std::slice::from_raw_parts(raw, len)))
            });
            CoTaskMemFree(raw as _);
            path
        }
    }

    fn steam_root() -> Option<PathBuf> {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam").ok();
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey("SOFTWARE\\WOW6432Node\\Valve\\Steam").ok();
        let path: String = hkcu
            .and_then(|k| k.get_value("SteamPath").ok())
            .or_else(|| hklm.and_then(|k| k.get_value("InstallPath").ok()))?;
        Some(PathBuf::from(path.replace('/', "\\"))).filter(|p| p.is_dir())
    }

    fn epic_installs() -> Vec<(String, String, PathBuf)> {
        let data = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| "C:\\ProgramData".into());
        let dir = data.join("Epic\\EpicGamesLauncher\\Data\\Manifests");
        let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
        entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("item")))
            .filter_map(|e| {
                let item: serde_json::Value = serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()?;
                let field = |k: &str| item.get(k)?.as_str().map(String::from);
                Some((field("AppName")?, field("DisplayName").unwrap_or_default(), PathBuf::from(field("InstallLocation")?)))
            })
            .collect()
    }

    fn uninstall_list() -> Vec<(String, Option<PathBuf>)> {
        let mut out = Vec::new();
        for (hive, path) in [
            (HKEY_LOCAL_MACHINE, "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
            (HKEY_LOCAL_MACHINE, "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
            (HKEY_CURRENT_USER, "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall"),
        ] {
            let Ok(root) = RegKey::predef(hive).open_subkey(path) else { continue };
            for name in root.enum_keys().flatten() {
                let Ok(app) = root.open_subkey(&name) else { continue };
                let Ok(display) = app.get_value::<String, _>("DisplayName") else { continue };
                let location = app
                    .get_value::<String, _>("InstallLocation")
                    .ok()
                    .map(|s| PathBuf::from(s.trim().trim_matches('"')))
                    .filter(|p| !p.as_os_str().is_empty());
                out.push((display, location));
            }
        }
        out
    }

    fn display_vars() -> Vars {
        use windows_sys::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS};
        // SAFETY: zeroed DEVMODEW with dmSize set is the documented way to call this.
        unsafe {
            let mut mode: DEVMODEW = std::mem::zeroed();
            mode.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            if EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) != 0 {
                // 0 or 1 means "hardware default"; treat anything that low as 60 Hz.
                let refresh = if mode.dmDisplayFrequency < 30 { 60 } else { mode.dmDisplayFrequency };
                return Vars { refresh, width: mode.dmPelsWidth, height: mode.dmPelsHeight, ..Vars::default() };
            }
        }
        Vars::default()
    }

    /// Physical cores, logical processors, and performance cores from the CPU's own topology.
    fn cpu_vars(vars: Vars) -> Vars {
        use windows_sys::Win32::System::SystemInformation::{
            GetLogicalProcessorInformationEx, RelationProcessorCore, SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
        };
        let mut len = 0u32;
        // SAFETY: the first call only reports the buffer size; the second fills a buffer that
        // big, and each record is read within it using the size Windows wrote into it.
        unsafe {
            GetLogicalProcessorInformationEx(RelationProcessorCore, std::ptr::null_mut(), &mut len);
            let mut buf = vec![0u8; len as usize];
            if len == 0 || GetLogicalProcessorInformationEx(RelationProcessorCore, buf.as_mut_ptr().cast(), &mut len) == 0 {
                return vars;
            }
            // (efficiency class, logical processors) per physical core
            let mut cores: Vec<(u8, u32)> = Vec::new();
            let mut at = 0usize;
            while at < len as usize {
                let rec = &*(buf.as_ptr().add(at) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX);
                let p = &rec.Anonymous.Processor;
                let masks = std::slice::from_raw_parts(p.GroupMask.as_ptr(), p.GroupCount.max(1) as usize);
                cores.push((p.EfficiencyClass, masks.iter().map(|m| m.Mask.count_ones()).sum()));
                at += rec.Size as usize;
            }
            // Hybrid CPUs give P-cores a higher efficiency class; everything else reports 0.
            let top = cores.iter().map(|c| c.0).max().unwrap_or(0);
            match cores.len() as u32 {
                0 => vars,
                n => Vars {
                    cores: n,
                    threads: cores.iter().map(|c| c.1).sum(),
                    pcores: cores.iter().filter(|c| c.0 == top).count() as u32,
                    ..vars
                },
            }
        }
    }

    pub(super) fn running_processes() -> HashSet<String> {
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
        };
        let mut out = HashSet::new();
        // SAFETY: standard ToolHelp snapshot walk; the handle is closed before returning.
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap == INVALID_HANDLE_VALUE {
                return out;
            }
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snap, &mut entry) != 0;
            while more {
                let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
                out.insert(super::exe_key(&String::from_utf16_lossy(&entry.szExeFile[..len])));
                more = Process32NextW(snap, &mut entry) != 0;
            }
            CloseHandle(snap);
        }
        out
    }
}

#[cfg(not(windows))]
impl Pc {
    /// Nothing to detect off Windows; the app only ships for Windows.
    pub fn probe() -> Pc {
        Pc::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("chamber-detect-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn steam_libraries_include_other_drives() {
        let steam = temp("libs");
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        std::fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t}\n}\n",
        )
        .unwrap();
        let libs = steam_libraries(&steam);
        assert!(libs.contains(&PathBuf::from("D:\\SteamLibrary")));
        assert!(libs.contains(&PathBuf::from("C:\\Program Files (x86)\\Steam")));
        std::fs::remove_dir_all(steam).unwrap();
    }

    #[test]
    fn library_folders_find_games_in_each_launchers_layout() {
        let lib = temp("library");
        let exe = "Binaries/Win64/Game.exe";
        let place = |game: &str| {
            std::fs::create_dir_all(lib.join(game).join("Binaries/Win64")).unwrap();
            std::fs::write(lib.join(game).join(exe), "").unwrap();
        };
        let libs = vec![lib.join("missing"), lib.clone()];
        let find = |exe: &str| find_in_libraries(&libs, &[exe]).remove(exe);
        assert_eq!(find(exe), None);
        place("Steam/steamapps/common/Rocket League");
        assert_eq!(find(exe), Some(lib.join("Steam/steamapps/common/Rocket League")));
        place("Epic Games/Rocket League"); // the shallowest copy wins
        assert_eq!(find(exe), Some(lib.join("Epic Games/Rocket League")));
        place("a/b/c/d/Too Deep");
        assert_eq!(find("Other.exe"), None);
        std::fs::remove_dir_all(lib).unwrap();
    }

    /// The one-exe-at-a-time search that find_in_libraries replaced, kept word for word to
    /// check the shared walk against.
    fn walk_per_exe(libs: &[PathBuf], exe: &str) -> Option<PathBuf> {
        let children = |dir: &PathBuf| -> Vec<PathBuf> {
            std::fs::read_dir(dir).map(|it| it.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default()
        };
        let mut level = libs.to_vec();
        for _ in 0..4 {
            level = level.iter().flat_map(children).collect();
            if let Some(hit) = level.iter().find(|dir| dir.join(exe).is_file()) {
                return Some(hit.clone());
            }
        }
        None
    }

    #[cfg(windows)]
    fn link(to: &Path, at: &Path) {
        // A junction: unlike a symlink it needs no special rights.
        let plain = |p: &Path| p.to_str().unwrap().replace('/', "\\"); // cmd reads / as a switch
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).args([at, to].map(plain)).output().unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    #[cfg(not(windows))]
    fn link(to: &Path, at: &Path) {
        std::os::unix::fs::symlink(to, at).unwrap();
    }

    #[test]
    fn one_walk_finds_what_a_walk_per_exe_found() {
        let exes = ["Game.exe", "bin/win64/deep.exe", "UPPER.EXE", "Dot.exe.", "folder.exe", "linked.exe", "nowhere.exe", "Game.exe"];
        let mut seed = 7u32;
        let mut roll = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (seed >> 16) % n
        };
        let mut hits = 0;
        for round in 0..12 {
            let root = temp(&format!("walk-{round}"));
            let (a, b, out) = (root.join("a"), root.join("b"), root.join("outside"));
            // Later rounds are wide enough to use threads. Copies land anywhere from the library
            // folder itself (too shallow) to five levels down (too deep).
            for i in 0..if round < 6 { 8 } else { 60 } {
                let mut dir = if roll(2) == 0 { a.clone() } else { b.clone() };
                for _ in 0..roll(6) {
                    dir.push(format!("d{}", roll(if round < 6 { 3 } else { 40 })));
                }
                std::fs::create_dir_all(dir.join("bin/win64")).unwrap();
                std::fs::write(dir.join("notes.txt"), "").unwrap();
                match roll(12) {
                    0 => std::fs::write(dir.join("game.EXE"), "").unwrap(),
                    1 => std::fs::write(dir.join("bin/win64/deep.exe"), "").unwrap(),
                    2 => std::fs::write(dir.join("upper.exe"), "").unwrap(),
                    3 => std::fs::write(dir.join("Dot.exe"), "").unwrap(),
                    4 => std::fs::create_dir_all(dir.join("folder.exe")).unwrap(),
                    _ => std::fs::create_dir_all(dir.join(format!("empty{i}"))).unwrap(),
                }
            }
            std::fs::create_dir_all(a.join("x/y")).unwrap();
            std::fs::create_dir_all(out.join("Linked")).unwrap();
            std::fs::write(out.join("Linked/linked.exe"), "").unwrap();
            link(&out, &a.join("x/to-outside"));
            link(&a, &a.join("x/y/loop"));
            std::fs::create_dir_all(root.join("gone")).unwrap();
            link(&root.join("gone"), &a.join("x/broken"));
            std::fs::remove_dir(root.join("gone")).unwrap();

            let file = a.join("notes.txt");
            std::fs::write(&file, "").unwrap();
            for libs in [vec![a.clone(), b.clone()], vec![b.clone(), root.join("missing"), file, a.clone(), a.join("x")], vec![root.clone()], vec![]] {
                let found = find_in_libraries(&libs, &exes);
                for exe in exes {
                    assert_eq!(found.get(exe), walk_per_exe(&libs, exe).as_ref(), "round {round}, {exe} in {libs:?}");
                }
                hits += found.len();
            }
            assert_eq!(find_in_libraries(std::slice::from_ref(&a), &["linked.exe"])["linked.exe"], a.join("x/to-outside/Linked"));
            std::fs::remove_dir_all(root).unwrap();
        }
        assert!(hits > 60, "the trees hold too few games to prove anything: {hits}");
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_windows_cannot_open_by_name_does_not_count() {
        let lib = temp("odd-names");
        let raw = std::fs::canonicalize(&lib).unwrap(); // \\?\ paths keep the trailing space
        for dir in ["Game ", "Dots..", "Game /inner"] {
            std::fs::create_dir_all(raw.join(dir.replace('/', "\\"))).unwrap();
        }
        for file in ["Game \\a.exe", "Dots..\\b.exe", "Game \\inner\\c.exe"] {
            std::fs::write(raw.join(file), "").unwrap();
        }
        let libs = [lib];
        let exes = ["a.exe", "b.exe", "c.exe"];
        let found = find_in_libraries(&libs, &exes);
        for exe in exes {
            assert_eq!(found.get(exe), walk_per_exe(&libs, exe).as_ref(), "{exe}");
        }
        std::fs::remove_dir_all(raw).unwrap();
    }

    #[test]
    fn steam_userdata_follows_the_most_recent_login() {
        let steam = temp("users");
        for id in ["11111111", "22222222"] {
            std::fs::create_dir_all(steam.join("userdata").join(id)).unwrap();
        }
        std::fs::create_dir_all(steam.join("config")).unwrap();
        // 76561197982487950 - 76561197960265728 = 22222222 (MostRecent); the other is 11111111.
        std::fs::write(
            steam.join("config/loginusers.vdf"),
            "\"users\"\n{\n\t\"76561197971376839\"\n\t{\n\t\t\"MostRecent\"\t\t\"0\"\n\t}\n\t\"76561197982487950\"\n\t{\n\t\t\"MostRecent\"\t\t\"1\"\n\t}\n}\n",
        )
        .unwrap();
        assert_eq!(steam_userdata(&steam), Some(steam.join("userdata/22222222")));
        std::fs::remove_dir_all(steam).unwrap();
    }

    fn game(slug: &str, name: &str, process: &[&str]) -> Game {
        serde_json::from_value(serde_json::json!({
            "slug": slug,
            "name": name,
            "tile": "TG",
            "launcher": "other",
            "process": process,
        }))
        .unwrap()
    }

    #[test]
    fn a_running_exe_blocks_only_the_game_that_lists_it() {
        let cs = game("cs2", "Counter-Strike 2", &["cs2.exe"]);
        let fortnite = game("fortnite", "Fortnite", &["FortniteClient-Win64-Shipping.exe"]);
        let quiet = game("quiet", "Quiet", &[]);
        let idle = Pc::default();
        assert!(!idle.is_running(&cs));
        assert!(idle.apply_blocks(&[cs.clone(), fortnite.clone()]).is_empty());

        // Snapshot names are lowercase. Catalog names keep the casing from games/*.json.
        let pc = Pc { running: HashSet::from(["cs2.exe".into(), "steam.exe".into()]), ..Pc::default() };
        assert!(pc.is_running(&cs));
        assert!(!pc.is_running(&fortnite), "a different game's exe does not count");
        assert!(!pc.is_running(&quiet), "no process list never matches");
        let blocks = pc.apply_blocks(&[cs.clone(), fortnite.clone(), quiet]);
        assert_eq!(
            blocks,
            vec![ApplyBlock {
                slug: "cs2".into(),
                message: "Close Counter-Strike 2 before applying — the config can't be applied while the game is running.".into(),
            }]
        );

        let either = game("call-of-duty", "Call of Duty", &["cod.exe", "ModernWarfare.exe"]);
        let helper = Pc { running: HashSet::from(["modernwarfare.exe".into()]), ..Pc::default() };
        assert!(helper.is_running(&either), "any listed exe blocks the game");
        assert!(!helper.is_running(&cs));
        assert!(!pc.process_running(&["cs2_helper.exe".into()]), "names have to match the whole exe");
    }

    #[test]
    fn close_before_applying_names_the_game() {
        assert_eq!(
            close_before_applying("Overwatch 2"),
            "Close Overwatch 2 before applying — the config can't be applied while the game is running."
        );
    }
}
