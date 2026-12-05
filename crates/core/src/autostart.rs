//! Session autostart for the QuickFind indexer.
//!
//! The desktop file is the fallback when `systemctl --user` has no session bus.
//! A systemctl failure does not fail [`set_autostart`].

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{Error, Result};

pub fn set_autostart(enabled: bool, daemon_command: &str) -> Result<()> {
    let desktop = autostart_desktop_path();
    let unit = systemd_unit_path();
    if !enabled {
        try_systemctl(&["disable", "--now", "quickfind.service"]);
        remove_if_exists(&unit)?;
        remove_if_exists(&desktop)?;
        return Ok(());
    }

    let command = daemon_command.trim();
    if command.is_empty()
        || command.contains('\n')
        || command.contains('\r')
        || command.contains('\0')
    {
        return Err(Error::Msg("daemon command is empty or unsafe".into()));
    }
    if let Some(parent) = desktop.parent() {
        std::fs::create_dir_all(parent).map_err(Error::Io)?;
    }
    if let Some(parent) = unit.parent() {
        std::fs::create_dir_all(parent).map_err(Error::Io)?;
    }
    std::fs::write(&desktop, autostart_desktop_contents(command)).map_err(Error::Io)?;
    std::fs::write(&unit, systemd_unit_contents(command)).map_err(Error::Io)?;
    try_systemctl(&["daemon-reload"]);
    try_systemctl(&["enable", "quickfind.service"]);
    Ok(())
}

pub fn autostart_enabled() -> bool {
    autostart_desktop_path().is_file()
}

pub fn autostart_desktop_contents(daemon_command: &str) -> String {
    format!(
        "\
[Desktop Entry]
Type=Application
Name=QuickFind
Comment=QuickFind search indexer
Exec={daemon_command}
X-GNOME-Autostart-enabled=true
NoDisplay=true
"
    )
}

pub fn systemd_unit_contents(daemon_command: &str) -> String {
    format!(
        "\
[Unit]
Description=QuickFind search indexer
After=graphical-session.target

[Service]
Type=simple
ExecStart={daemon_command}
Restart=on-failure
RestartSec=2
Nice=10

[Install]
WantedBy=default.target
"
    )
}

fn autostart_desktop_path() -> PathBuf {
    xdg_config_home()
        .join("autostart")
        .join("quickfind.desktop")
}

fn systemd_unit_path() -> PathBuf {
    xdg_config_home()
        .join("systemd")
        .join("user")
        .join("quickfind.service")
}

fn xdg_config_home() -> PathBuf {
    if let Some(value) = std::env::var_os("XDG_CONFIG_HOME") {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => PathBuf::from(home).join(".config"),
        _ => PathBuf::from("/tmp"),
    }
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Io(error)),
    }
}

fn try_systemctl(args: &[&str]) {
    if !command_on_path("systemctl") {
        return;
    }
    let _ = Command::new("systemctl").arg("--user").args(args).status();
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

    #[test]
    fn desktop_and_unit_snapshots() {
        let command = "/home/youngjay/.local/bin/quickfind --daemon";
        assert_eq!(
            autostart_desktop_contents(command),
            "\
[Desktop Entry]
Type=Application
Name=QuickFind
Comment=QuickFind search indexer
Exec=/home/youngjay/.local/bin/quickfind --daemon
X-GNOME-Autostart-enabled=true
NoDisplay=true
"
        );
        assert_eq!(
            systemd_unit_contents(command),
            "\
[Unit]
Description=QuickFind search indexer
After=graphical-session.target

[Service]
Type=simple
ExecStart=/home/youngjay/.local/bin/quickfind --daemon
Restart=on-failure
RestartSec=2
Nice=10

[Install]
WantedBy=default.target
"
        );
    }
}
