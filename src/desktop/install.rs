//! Putting narsil among the desktop's applications, so that it is opened from
//! an icon as well as from a terminal. On Linux that is an entry under
//! `~/.local/share/applications` and icons under `~/.local/share/icons`; on a
//! Mac it is `narsil.app` in `~/Applications`, with this program inside it.
//!
//! `narsil ui --install` does it and `narsil ui --uninstall` takes it away. On
//! Linux the window also does it for itself the first time it is opened, since
//! without the entry the desktop has no icon to show for the window.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The entry a Linux desktop lists narsil by. `Exec=narsil ui` in it is
/// replaced by where this program is.
const ENTRY: &str = include_str!("../../desktop/narsil.desktop");
/// What the Finder and the Dock read about `narsil.app`.
const PLIST: &str = include_str!("../../desktop/Info.plist");
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const ICNS: &[u8] = include_bytes!("../../desktop/icons/icon.icns");
#[cfg_attr(target_os = "macos", allow(dead_code))]
const ICONS: &[(u32, &[u8])] = &[
    (16, include_bytes!("../../desktop/icons/16x16.png")),
    (32, include_bytes!("../../desktop/icons/32x32.png")),
    (48, include_bytes!("../../desktop/icons/48x48.png")),
    (64, include_bytes!("../../desktop/icons/64x64.png")),
    (128, include_bytes!("../../desktop/icons/128x128.png")),
    (256, include_bytes!("../../desktop/icons/256x256.png")),
    (512, include_bytes!("../../desktop/icons/512x512.png")),
];

/// Put narsil among the applications, and say where it went.
pub fn install() -> Result<String> {
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe().context("finding this program")?;
        if let Some(app) = bundle_of(&exe) {
            return Ok(format!("narsil is already an application: {}", app.display()));
        }
        let app = bundle(&exe, &home().join("Applications"), crate::VERSION)?;
        // A Mac will not run what is unsigned on Apple silicon; signing it for this machine alone is enough.
        let _ = std::process::Command::new("codesign").args(["--force", "--sign", "-"]).arg(&app).output();
        Ok(format!("narsil is in {}: open it from Spotlight, the Launchpad or the Finder", app.display()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let data = data_dir();
        let _ = std::fs::remove_file(unlisted());
        list(&data, &stable(&std::env::current_exe().context("finding this program")?))?;
        refresh(&data);
        Ok(format!("narsil is among the applications: {}", data.join("applications/narsil.desktop").display()))
    }
}

/// Take away what `install` put there.
pub fn uninstall() -> Result<String> {
    #[cfg(target_os = "macos")]
    {
        if home().as_os_str().is_empty() {
            anyhow::bail!("there is no HOME to look for ~/Applications in");
        }
        let app = home().join("Applications/narsil.app");
        if !app.exists() {
            return Ok("narsil is not in ~/Applications; one that Homebrew installed is removed with `brew uninstall`".into());
        }
        // Only what `install` put there is taken away: narsil's own, and not Homebrew's.
        if !std::fs::read_to_string(app.join("Contents/Info.plist")).is_ok_and(|plist| plist.contains("io.github.alexsjones.narsil")) {
            return Ok(format!("{} is not narsil's; it is left as it is", app.display()));
        }
        if of_homebrew(&app) {
            return Ok(format!("{} is Homebrew's: it is removed with `brew uninstall --cask narsil`", app.display()));
        }
        std::fs::remove_dir_all(&app).with_context(|| format!("removing {}", app.display()))?;
        Ok(format!("removed {}", app.display()))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let data = data_dir();
        // Remembered, so that opening the window does not put it back.
        let _ = std::fs::write(unlisted(), "");
        let _ = std::fs::remove_file(data.join("applications/narsil.desktop"));
        for (size, _) in ICONS {
            let _ = std::fs::remove_file(icon_at(&data, *size));
        }
        refresh(&data);
        Ok("narsil is no longer among the applications".into())
    }
}

/// When the window opens on Linux: see that the desktop has an entry for it,
/// and so an icon. An entry that already starts this program is left as it is,
/// and so is a machine where a package listed narsil for everyone. Nothing is
/// said either way: the window opens whether or not this could be done.
pub fn keep_listed() {
    #[cfg(target_os = "linux")]
    {
        let Ok(exe) = std::env::current_exe() else { return };
        // Taken away with `narsil ui --uninstall`, it stays away until it is installed again.
        if unlisted().exists() {
            return;
        }
        let data = data_dir();
        let for_everyone = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        if std::env::split_paths(&for_everyone).any(|dir| dir.join("applications/narsil.desktop").is_file()) {
            return;
        }
        let entry = data.join("applications/narsil.desktop");
        let starts_this = std::fs::read_to_string(&entry).ok().and_then(|text| started_by(&text)).is_some_and(|listed| same_file(&listed, &exe));
        let icons = ICONS.iter().all(|(size, _)| icon_at(&data, *size).is_file());
        if starts_this && icons {
            return;
        }
        if list(&data, &stable(&exe)).is_ok() {
            refresh(&data);
        }
    }
}

/// Start narsil's window again, as a program of its own that outlives this one, on
/// `session` if one is given. It is started by a name an update does not move: the
/// file this program was started from may be gone.
pub fn open_again(session: Option<&str>) -> Result<()> {
    let exe = std::env::current_exe().context("finding this program")?;
    let mut again = match bundle_of(&exe).filter(|_| cfg!(target_os = "macos")) {
        // A Mac's application is opened as one, so that it is the application that runs.
        Some(app) => {
            let mut open = std::process::Command::new("open");
            open.arg("-n").arg(app).arg("--args");
            open
        }
        None => {
            let named = stable(&exe);
            std::process::Command::new(if named.is_file() { named } else { crate::service::program() })
        }
    };
    again.arg("ui");
    if let Some(session) = session {
        again.args(["--session", session]);
    }
    again.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    again.spawn().context("opening narsil again")?;
    Ok(())
}

/// The file that says narsil was taken from among the applications on purpose.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn unlisted() -> PathBuf {
    crate::config::Paths::resolve().state_dir.join("desktop-unlisted")
}

/// Whether an application is the one Homebrew put there: its folder for narsil holds a link to it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn of_homebrew(app: &Path) -> bool {
    ["/opt/homebrew/Caskroom/narsil", "/usr/local/Caskroom/narsil"].iter().filter_map(|kept| std::fs::read_dir(kept).ok()).flatten().flatten().any(|version| {
        std::fs::read_link(version.path().join("narsil.app")).is_ok_and(|to| same_file(&to, app))
    })
}

/// Where a user's own applications and icons are kept.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|dir| dir.is_absolute()).unwrap_or_else(|| home().join(".local/share"))
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn icon_at(data: &Path, size: u32) -> PathBuf {
    data.join(format!("icons/hicolor/{size}x{size}/apps/narsil.png"))
}

/// Write the entry and the icons under `data`, the entry starting `exe`.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn list(data: &Path, exe: &Path) -> Result<()> {
    for (size, png) in ICONS {
        let at = icon_at(data, *size);
        std::fs::create_dir_all(at.parent().unwrap_or(data)).with_context(|| format!("making a place for {}", at.display()))?;
        std::fs::write(&at, png).with_context(|| format!("writing {}", at.display()))?;
    }
    let apps = data.join("applications");
    std::fs::create_dir_all(&apps).with_context(|| format!("making {}", apps.display()))?;
    let entry = apps.join("narsil.desktop");
    std::fs::write(&entry, entry_for(exe)).with_context(|| format!("writing {}", entry.display()))
}

/// The entry, starting `exe`. The desktop that reads it has a short PATH of
/// its own, so the program is named in full.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn entry_for(exe: &Path) -> String {
    // Inside the quotes of an Exec line these four are written with a backslash before them.
    let mut quoted = String::new();
    for c in exe.to_string_lossy().chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    ENTRY.replace("Exec=narsil ui", &format!("Exec=\"{quoted}\" ui"))
}

/// The program an entry starts: what is between the quotes of its Exec line.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn started_by(entry: &str) -> Option<PathBuf> {
    let exec = entry.lines().find_map(|line| line.strip_prefix("Exec="))?;
    let rest = exec.strip_prefix('"')?;
    let mut path = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(PathBuf::from(path)),
            '\\' => path.push(chars.next()?),
            c => path.push(c),
        }
    }
    None
}

#[cfg_attr(target_os = "macos", allow(dead_code))]
fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// A name for this program that an update will not move. Homebrew keeps each
/// version in a folder of its own and a link to the current one in its `bin`:
/// the entry is to start the link, or the icon would stop working at the next
/// update. Failing a link, the program is named as it is.
fn stable(exe: &Path) -> PathBuf {
    let home = home();
    let mut places: Vec<PathBuf> = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    places.extend(std::env::var_os("HOMEBREW_PREFIX").map(|prefix| PathBuf::from(prefix).join("bin")));
    places.extend(["/home/linuxbrew/.linuxbrew/bin", "/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    places.extend([home.join(".cargo/bin"), home.join(".local/bin")]);
    stable_among(exe, &places)
}

fn stable_among(exe: &Path, places: &[PathBuf]) -> PathBuf {
    places
        .iter()
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| ["narsil-desktop", "narsil"].map(|name| dir.join(name)))
        .find(|named| same_file(named, exe))
        .unwrap_or_else(|| exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf()))
}

/// Tell the desktop that its applications and icons have changed. Most notice
/// by themselves; these make sure of it, and it does not matter if they are not there.
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn refresh(data: &Path) {
    let quietly = |program: &str, args: &[&str], dir: PathBuf| {
        let _ = std::process::Command::new(program).args(args).arg(dir).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    };
    quietly("update-desktop-database", &["-q"], data.join("applications"));
    // A cache of the icons is brought up to date where there is one, and not made where
    // there is none: once made it would have to be kept, by everything that adds an icon.
    // Without one the folder's own time is what says it changed.
    let icons = data.join("icons/hicolor");
    if icons.join("icon-theme.cache").is_file() {
        quietly("gtk-update-icon-cache", &["-q", "-t", "-f"], icons);
    } else if let Ok(folder) = std::fs::File::open(&icons) {
        let _ = folder.set_modified(std::time::SystemTime::now());
    }
}

/// The `.app` this program is run from inside, if it is.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    (macos.ends_with("Contents/MacOS") && app.extension().is_some_and(|ext| ext == "app")).then(|| app.to_path_buf())
}

/// Make `narsil.app` in `into`, with a copy of `exe` as the program it runs.
/// The copy is what makes it an application of its own: the Dock shows the
/// icon of the bundle a program was started from.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn bundle(exe: &Path, into: &Path, version: &str) -> Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let app = into.join("narsil.app");
    let contents = app.join("Contents");
    for dir in ["MacOS", "Resources"] {
        std::fs::create_dir_all(contents.join(dir)).with_context(|| format!("making {}", contents.join(dir).display()))?;
    }
    std::fs::write(contents.join("Info.plist"), PLIST.replace("@VERSION@", version)).context("writing Info.plist")?;
    std::fs::write(contents.join("Resources/narsil.icns"), ICNS).context("writing the icon")?;
    let program = contents.join("MacOS/narsil");
    // Written beside it and moved into place, so that a narsil.app that is open is not cut short.
    let coming = contents.join("MacOS/.narsil.new");
    std::fs::copy(exe, &coming).with_context(|| format!("copying {} into {}", exe.display(), app.display()))?;
    std::fs::set_permissions(&coming, std::fs::Permissions::from_mode(0o755)).context("making the program runnable")?;
    std::fs::rename(&coming, &program).context("putting the program in place")?;
    Ok(app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("narsil-install-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_entry_starts_the_program_by_its_full_name_and_says_which_it_starts() {
        let entry = entry_for(Path::new("/opt/my apps/na$rsil"));
        assert!(entry.contains("Exec=\"/opt/my apps/na\\$rsil\" ui\n"), "{entry}");
        assert!(entry.contains("Icon=narsil\n") && entry.contains("StartupWMClass=narsil\n"), "{entry}");
        assert_eq!(started_by(&entry), Some(PathBuf::from("/opt/my apps/na$rsil")));
        // The entry as it is in the source names no place, and so starts nothing that can be compared.
        assert_eq!(started_by(ENTRY), None);
    }

    #[test]
    fn the_entry_and_every_icon_are_written_where_a_desktop_looks() {
        let data = scratch("list");
        list(&data, Path::new("/usr/bin/narsil")).unwrap();
        assert!(std::fs::read_to_string(data.join("applications/narsil.desktop")).unwrap().contains("Exec=\"/usr/bin/narsil\" ui"));
        for size in [16, 32, 48, 64, 128, 256, 512] {
            let png = std::fs::read(data.join(format!("icons/hicolor/{size}x{size}/apps/narsil.png"))).unwrap();
            // A PNG says its own width: the icon in each folder is the size the folder is named for.
            assert_eq!(u32::from_be_bytes([png[16], png[17], png[18], png[19]]), size);
        }
        let _ = std::fs::remove_dir_all(&data);
    }

    #[test]
    fn the_entry_starts_the_link_an_update_leaves_in_place() {
        let root = scratch("stable");
        let (cellar, bin) = (root.join("Caskroom/narsil/0.27.0"), root.join("bin"));
        std::fs::create_dir_all(&cellar).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let exe = cellar.join("narsil-desktop");
        std::fs::write(&exe, b"x").unwrap();
        // With no link to it, the program is named as it is.
        assert_eq!(stable_among(&exe, &[bin.clone()]), exe.canonicalize().unwrap());
        std::os::unix::fs::symlink(&exe, bin.join("narsil-desktop")).unwrap();
        assert_eq!(stable_among(&exe, &[PathBuf::from("relative"), bin.clone()]), bin.join("narsil-desktop"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_mac_application_is_made_around_the_program() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch("bundle");
        let exe = root.join("narsil");
        std::fs::write(&exe, b"the program").unwrap();
        let app = bundle(&exe, &root.join("Applications"), "1.2.3").unwrap();
        assert_eq!(app, root.join("Applications/narsil.app"));
        let plist = std::fs::read_to_string(app.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("<string>1.2.3</string>") && !plist.contains("@VERSION@"), "{plist}");
        // The plist names the program and the icon by the names they are written under.
        assert!(plist.contains("<key>CFBundleExecutable</key>\n\t<string>narsil</string>"), "{plist}");
        assert!(plist.contains("<key>CFBundleIconFile</key>\n\t<string>narsil</string>"), "{plist}");
        let program = app.join("Contents/MacOS/narsil");
        assert_eq!(std::fs::read(&program).unwrap(), b"the program");
        assert_eq!(std::fs::metadata(&program).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(&std::fs::read(app.join("Contents/Resources/narsil.icns")).unwrap()[..4], b"icns");
        assert_eq!(bundle_of(&program), Some(app.clone()));
        assert_eq!(bundle_of(&exe), None);
        // Made again over itself, as an update does.
        bundle(&exe, &root.join("Applications"), "1.2.4").unwrap();
        assert!(!app.join("Contents/MacOS/.narsil.new").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
