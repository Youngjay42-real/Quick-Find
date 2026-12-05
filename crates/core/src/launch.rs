//! Open files, apps, actions, calculations, and https links.
//!
//! Child processes are spawned with `std::process::Command` argument vectors.
//! Nothing is passed through a shell.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::{Error, Result};
use crate::model::Hit;

#[derive(Debug, Clone)]
pub enum ActivateEffect {
    Close,
    OpenSettings,
    Stay(String),
    SetQuery(String),
}

/// `https://` URLs with no ASCII control characters, spaces, quotes, or backslashes.
pub fn is_safe_https(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    url.bytes().all(|byte| {
        !byte.is_ascii_control() && byte != b' ' && byte != b'\\' && byte != b'"' && byte != b'\''
    })
}

/// `file://` URI for `path`.
///
/// Relative paths are joined to the current directory. Symlinks are not resolved.
pub fn file_uri(path: &Path) -> Result<String> {
    if path.as_os_str().is_empty() || path_has_forbidden_bytes(path) {
        return Err(Error::Msg("path is empty or contains a newline".into()));
    }
    let absolute = make_absolute(path)?;
    let mut uri = String::from("file://");
    for &byte in absolute.as_os_str().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                uri.push(byte as char);
            }
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                uri.push('%');
                uri.push(HEX[(byte >> 4) as usize] as char);
                uri.push(HEX[(byte & 0x0f) as usize] as char);
            }
        }
    }
    Ok(uri)
}

pub fn activate_hit(hit: &Hit) -> Result<ActivateEffect> {
    match hit.kind.as_str() {
        "file" => activate_file(hit),
        "app" => activate_app(hit),
        "action" => activate_action(hit),
        "calc" => activate_calc(hit),
        "web" => activate_web(hit),
        _ => Ok(ActivateEffect::Stay("Nothing to open".into())),
    }
}

pub fn reveal_path(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() || path_has_forbidden_bytes(path) {
        return Err(Error::Msg("path is empty or contains a newline".into()));
    }
    let absolute = make_absolute(path)?;
    let uri = file_uri(&absolute)?;
    if file_manager_show_items(&uri) {
        return Ok(());
    }
    if Path::new("/usr/bin/nautilus").is_file() {
        let mut cmd = Command::new("/usr/bin/nautilus");
        cmd.arg("--select").arg(&absolute);
        spawn_detached(cmd)?;
        return Ok(());
    }
    let parent = absolute
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("/"));
    gio_open(parent)
}

pub fn open_path(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() || path_has_forbidden_bytes(path) {
        return Err(Error::Msg("path is empty or contains a newline".into()));
    }
    gio_open(path)
}

fn activate_file(hit: &Hit) -> Result<ActivateEffect> {
    let path = Path::new(&hit.path);
    if path.as_os_str().is_empty() || path_has_forbidden_bytes(path) {
        return Ok(ActivateEffect::Stay("Invalid path".into()));
    }
    if path.is_dir() || path.is_file() {
        open_path(path)?;
        Ok(ActivateEffect::Close)
    } else {
        Ok(ActivateEffect::Stay(format!(
            "Path does not exist: {}",
            hit.path
        )))
    }
}

fn activate_app(hit: &Hit) -> Result<ActivateEffect> {
    let path = Path::new(&hit.path);
    if path.as_os_str().is_empty() || path_has_forbidden_bytes(path) {
        return Ok(ActivateEffect::Stay("Invalid path".into()));
    }
    if is_desktop_path(path) {
        if path.is_file() {
            let mut cmd = Command::new("gio");
            cmd.arg("launch").arg(path);
            spawn_detached(cmd)?;
            return Ok(ActivateEffect::Close);
        }
        return Ok(ActivateEffect::Stay(format!(
            "Application not found: {}",
            hit.path
        )));
    }
    // Hit does not carry AppEntry.terminal. Non-desktop apps run in a terminal.
    if path.is_file() {
        spawn_terminal(&[path.as_os_str().to_os_string()])?;
        return Ok(ActivateEffect::Close);
    }
    Ok(ActivateEffect::Stay(format!(
        "Application not found: {}",
        hit.path
    )))
}

fn activate_action(hit: &Hit) -> Result<ActivateEffect> {
    let Some(action) = known_action(&hit.id).or_else(|| known_action(&hit.path)) else {
        return Ok(ActivateEffect::Stay("Nothing to open".into()));
    };
    if action == "quickfind-settings" {
        return Ok(ActivateEffect::OpenSettings);
    }
    match action {
        "lock" => spawn_lock()?,
        "suspend" => spawn_first(&[("systemctl", &["suspend"][..]), ("loginctl", &["suspend"])])?,
        "screenshot" => spawn_screenshot()?,
        "settings" => spawn_settings()?,
        "files" => spawn_files()?,
        "terminal" => spawn_terminal(&[])?,
        "logout" => spawn_session_action("logout")?,
        "restart" => spawn_session_action("reboot")?,
        "poweroff" => spawn_session_action("poweroff")?,
        _ => return Ok(ActivateEffect::Stay("Nothing to open".into())),
    }
    Ok(ActivateEffect::Close)
}

fn activate_calc(hit: &Hit) -> Result<ActivateEffect> {
    if hit.path.is_empty() || hit.path.contains('\0') {
        return Ok(ActivateEffect::Stay("Nothing to copy".into()));
    }
    match copy_clipboard(&hit.path) {
        Ok(()) => Ok(ActivateEffect::Close),
        Err(message) => Ok(ActivateEffect::Stay(format!(
            "Could not copy to the clipboard: {message}"
        ))),
    }
}

fn activate_web(hit: &Hit) -> Result<ActivateEffect> {
    if !is_safe_https(&hit.path) {
        return Ok(ActivateEffect::Stay("Only https URLs can be opened".into()));
    }
    let mut cmd = Command::new("gio");
    cmd.arg("open").arg(&hit.path);
    spawn_detached(cmd)?;
    Ok(ActivateEffect::Close)
}

fn known_action(name: &str) -> Option<&'static str> {
    Some(match name.trim() {
        "lock" => "lock",
        "suspend" => "suspend",
        "screenshot" => "screenshot",
        "settings" => "settings",
        "files" => "files",
        "terminal" => "terminal",
        "logout" => "logout",
        "restart" => "restart",
        "poweroff" => "poweroff",
        "quickfind-settings" => "quickfind-settings",
        _ => return None,
    })
}

fn spawn_lock() -> Result<()> {
    // Portable first: systemd-logind works on most modern distros.
    if spawn_program("loginctl", &["lock-session"]).is_ok() {
        return Ok(());
    }
    let mut gnome = Command::new("dbus-send");
    gnome.args([
        "--session",
        "--type=method_call",
        "--dest=org.gnome.ScreenSaver",
        "/org/gnome/ScreenSaver",
        "org.gnome.ScreenSaver.Lock",
    ]);
    if spawn_detached(gnome).is_ok() {
        return Ok(());
    }
    let mut kde = Command::new("qdbus");
    kde.args(["org.freedesktop.ScreenSaver", "/ScreenSaver", "Lock"]);
    if spawn_detached(kde).is_ok() {
        return Ok(());
    }
    spawn_first(&[
        ("xdg-screensaver", &["lock"][..]),
        ("dm-tool", &["lock"]),
        ("i3lock", &[]),
    ])
}

fn spawn_screenshot() -> Result<()> {
    if spawn_program(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            "org.gnome.Shell.Screenshot",
            "--object-path",
            "/org/gnome/Shell/Screenshot",
            "--method",
            "org.gnome.Shell.Screenshot.InteractiveScreenshot",
        ],
    )
    .is_ok()
    {
        return Ok(());
    }
    spawn_first(&[
        ("spectacle", &["-i"][..]),
        ("xfce4-screenshooter", &[]),
        ("flameshot", &["gui"]),
        ("gnome-screenshot", &["-i"]),
        ("mate-screenshot", &["-i"]),
        ("scrot", &[]),
        ("grim", &[]),
    ])
}

fn spawn_settings() -> Result<()> {
    spawn_first(&[
        ("gnome-control-center", &[][..]),
        ("systemsettings", &[]),
        ("systemsettings5", &[]),
        ("systemsettings6", &[]),
        ("xfce4-settings-manager", &[]),
        ("cinnamon-settings", &[]),
        ("mate-control-center", &[]),
        ("lxqt-config", &[]),
        ("unity-control-center", &[]),
    ])
}

fn spawn_files() -> Result<()> {
    let home = crate::paths::home_dir();
    if command_on_path("xdg-open") {
        return spawn_program("xdg-open", &[home.to_str().unwrap_or("/home")]);
    }
    spawn_first(&[
        ("nautilus", &[][..]),
        ("dolphin", &[]),
        ("thunar", &[]),
        ("nemo", &[]),
        ("caja", &[]),
        ("pcmanfm", &[]),
        ("pcmanfm-qt", &[]),
    ])
}

fn spawn_session_action(action: &str) -> Result<()> {
    match action {
        "logout" => {
            if spawn_first(&[
                ("gnome-session-quit", &["--logout"][..]),
                ("qdbus", &["org.kde.Shutdown", "/Shutdown", "logout"]),
                ("xfce4-session-logout", &["--logout"]),
                ("cinnamon-session-quit", &["--logout"]),
                ("mate-session-save", &["--logout-dialog"]),
            ])
            .is_ok()
            {
                return Ok(());
            }
            if let Ok(user) = std::env::var("USER") {
                return spawn_program("loginctl", &["terminate-user", &user]);
            }
            Err(Error::Msg("no logout helper found".into()))
        }
        "reboot" => spawn_first(&[
            ("systemctl", &["reboot"][..]),
            ("gnome-session-quit", &["--reboot"]),
            ("qdbus", &["org.kde.Shutdown", "/Shutdown", "reboot"]),
            ("xfce4-session-logout", &["--reboot"]),
        ]),
        "poweroff" => spawn_first(&[
            ("systemctl", &["poweroff"][..]),
            ("gnome-session-quit", &["--power-off"]),
            ("qdbus", &["org.kde.Shutdown", "/Shutdown", "logoutAndShutdown"]),
            ("xfce4-session-logout", &["--halt"]),
        ]),
        _ => Err(Error::Msg(format!("unknown session action {action}"))),
    }
}

fn spawn_first(candidates: &[(&str, &[&str])]) -> Result<()> {
    let mut last = Error::Msg("no helper found".into());
    for (program, args) in candidates {
        if !command_on_path(program) {
            continue;
        }
        // Skip empty sentinel args used as placeholders.
        let filtered: Vec<&str> = args.iter().copied().filter(|arg| !arg.is_empty()).collect();
        match spawn_program(program, &filtered) {
            Ok(()) => return Ok(()),
            Err(error) => last = error,
        }
    }
    Err(last)
}

fn copy_clipboard(text: &str) -> std::result::Result<(), String> {
    for (program, prefix) in [
        ("wl-copy", &["--"][..]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ] {
        if !command_on_path(program) {
            continue;
        }
        let mut cmd = Command::new(program);
        cmd.args(prefix).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                if let Some(stdin) = child.stdin.as_mut() {
                    use std::io::Write;
                    let _ = stdin.write_all(text.as_bytes());
                }
                match child.wait() {
                    Ok(status) if status.success() => return Ok(()),
                    Ok(status) => {
                        return Err(format!("{program} exited with {status}"));
                    }
                    Err(err) => return Err(err.to_string()),
                }
            }
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("no clipboard helper found (wl-copy, xclip, or xsel)".into())
}

fn file_manager_show_items(uri: &str) -> bool {
    let mut cmd = Command::new("dbus-send");
    cmd.args([
        "--session",
        "--dest=org.freedesktop.FileManager1",
        "--print-reply",
        "--type=method_call",
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1.ShowItems",
        &format!("array:string:{uri}"),
        "string:",
    ]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    matches!(cmd.status(), Ok(status) if status.success())
}

fn gio_open(path: &Path) -> Result<()> {
    let mut cmd = Command::new("gio");
    cmd.arg("open").arg(path);
    spawn_detached(cmd)
}

fn spawn_program(program: &str, args: &[&str]) -> Result<()> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    spawn_detached(cmd)
}

fn spawn_terminal(command: &[OsString]) -> Result<()> {
    const TERMINALS: &[&str] = &[
        "x-terminal-emulator",
        "kgx",
        "gnome-terminal",
        "konsole",
        "xfce4-terminal",
        "mate-terminal",
        "lxterminal",
        "tilix",
        "alacritty",
        "kitty",
        "wezterm",
        "foot",
        "ghostty",
        "terminator",
    ];
    for terminal in TERMINALS {
        if !command_on_path(terminal) {
            continue;
        }
        let mut cmd = Command::new(terminal);
        if !command.is_empty() {
            match *terminal {
                "x-terminal-emulator" | "gnome-terminal" | "xfce4-terminal" | "mate-terminal"
                | "tilix" => {
                    cmd.arg("--");
                    cmd.args(command);
                }
                "wezterm" => {
                    cmd.args(["start", "--"]);
                    cmd.args(command);
                }
                _ => {
                    cmd.arg("-e");
                    cmd.args(command);
                }
            }
        }
        spawn_detached(cmd)?;
        return Ok(());
    }
    Err(Error::Msg("no terminal emulator found".into()))
}

fn spawn_detached(mut cmd: Command) -> Result<()> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.process_group(0);
    let child = cmd.spawn().map_err(Error::Io)?;
    drop(child);
    Ok(())
}

fn make_absolute(path: &Path) -> Result<PathBuf> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        let cwd = std::env::current_dir().map_err(Error::Io)?;
        Ok(cwd.join(path))
    }
}

fn path_has_forbidden_bytes(path: &Path) -> bool {
    path.as_os_str()
        .as_bytes()
        .iter()
        .any(|byte| *byte == b'\n' || *byte == b'\r' || *byte == 0)
}

fn is_desktop_path(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("desktop"))
}

fn command_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(kind: &str, id: &str, path: &str) -> Hit {
        Hit {
            kind: kind.to_string(),
            id: id.to_string(),
            title: String::new(),
            subtitle: String::new(),
            icon: String::new(),
            path: path.to_string(),
            score: 0,
            is_dir: false,
            mime_hint: String::new(),
        }
    }

    #[test]
    fn file_uri_percent_encodes_spaces() {
        let uri = file_uri(Path::new("/tmp/my files/a b")).unwrap();
        assert_eq!(uri, "file:///tmp/my%20files/a%20b");
    }

    #[test]
    fn file_uri_rejects_newlines() {
        let error = file_uri(Path::new("/tmp/bad\npath")).unwrap_err();
        let Error::Msg(message) = error else {
            panic!("expected Msg");
        };
        assert!(message.contains("newline"));
    }

    #[test]
    fn file_uri_does_not_canonicalize_symlink() {
        let dir = std::env::temp_dir().join(format!(
            "quickfind-uri-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("target");
        let link = dir.join("link name");
        std::fs::write(&target, b"x").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let uri = file_uri(&link).unwrap();
        assert!(uri.ends_with("link%20name"), "{uri}");
        assert!(!uri.ends_with("/target"), "{uri}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_safe_https_accepts_only_https() {
        assert!(is_safe_https("https://example.com"));
        assert!(is_safe_https("https://example.com/a?b=1&c=2"));
        assert!(!is_safe_https("http://example.com"));
        assert!(!is_safe_https("https://"));
        assert!(!is_safe_https("https://example.com\nhttps://evil.example"));
        assert!(!is_safe_https("file:///etc/passwd"));
        assert!(!is_safe_https("HTTPS://example.com"));
        assert!(!is_safe_https(" https://example.com"));
        assert!(!is_safe_https("https://example.com/a b"));
        assert!(!is_safe_https("javascript:alert(1)"));
    }

    #[test]
    fn quickfind_settings_returns_open_settings_without_spawning() {
        let by_id = hit("action", "quickfind-settings", "");
        assert!(matches!(
            activate_hit(&by_id).unwrap(),
            ActivateEffect::OpenSettings
        ));
        let by_path = hit("action", "not-an-action", "quickfind-settings");
        assert!(matches!(
            activate_hit(&by_path).unwrap(),
            ActivateEffect::OpenSettings
        ));
    }

    #[test]
    fn unsafe_or_unknown_hits_stay_closed() {
        match activate_hit(&hit("nope", "", "x")).unwrap() {
            ActivateEffect::Stay(message) => assert_eq!(message, "Nothing to open"),
            other => panic!("expected Stay, got {other:?}"),
        }
        match activate_hit(&hit("web", "", "http://example.com")).unwrap() {
            ActivateEffect::Stay(message) => {
                assert_eq!(message, "Only https URLs can be opened");
            }
            other => panic!("expected Stay, got {other:?}"),
        }
        match activate_hit(&hit("file", "", "/tmp/bad\nname")).unwrap() {
            ActivateEffect::Stay(message) => assert_eq!(message, "Invalid path"),
            other => panic!("expected Stay, got {other:?}"),
        }
        match activate_hit(&hit("file", "", "/this/quickfind/path/does/not/exist")).unwrap() {
            ActivateEffect::Stay(message) => {
                assert!(message.contains("does not exist"));
            }
            other => panic!("expected Stay, got {other:?}"),
        }
        match activate_hit(&hit("app", "", "/this/quickfind/app/does/not/exist")).unwrap() {
            ActivateEffect::Stay(message) => assert!(message.contains("not found")),
            other => panic!("expected Stay, got {other:?}"),
        }
    }
}
