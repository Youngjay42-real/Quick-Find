//! Desktop shortcut registration across common Linux environments.
//!
//! `integrate` talks to live tools (gsettings, kwriteconfig, xfconf-query,
//! hyprctl). Parsing/conflict helpers and Hyprland file edits stay pure or
//! rooted at a directory argument so unit tests never touch the user config.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{Error, Result};

pub const QUICKFIND_KEYBINDING_PATH: &str =
    "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/quickfind/";

const GNOME_KEYS_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys";
const GNOME_BINDING_SCHEMA: &str = "org.gnome.settings-daemon.plugins.media-keys.custom-keybinding";
const SOURCE_COMMENT: &str = "# quickfind: managed source";
const SOURCE_LINE: &str = "source = ~/.config/hypr/quickfind.conf";
const WINDOW_RULE: &str = "windowrulev2 = blur on, class:^(dev\\.quickfind\\.QuickFind|quickfind)$";

#[derive(Debug, Clone)]
pub struct IntegrationReport {
    pub active: String,
    pub shortcut: String,
    pub conflicts: Vec<String>,
    pub notes: Vec<String>,
}

/// Register `shortcut` (a GTK accelerator) to run `command`.
///
/// Tries the active desktop first (GNOME, Cinnamon, KDE Plasma, XFCE, Hyprland),
/// then falls back to a portable hint file under XDG config.
pub fn integrate(shortcut: &str, command: &str) -> Result<IntegrationReport> {
    let shortcut = shortcut.trim();
    let command = command.trim();
    if shortcut.is_empty() || shortcut.contains('\n') || shortcut.contains('\0') {
        return Err(Error::Msg("shortcut is empty or unsafe".into()));
    }
    if command.is_empty()
        || command.contains('\n')
        || command.contains('\r')
        || command.contains('\0')
    {
        return Err(Error::Msg("command is empty or unsafe".into()));
    }

    let mut report = IntegrationReport {
        active: "none".into(),
        shortcut: shortcut.to_string(),
        conflicts: Vec::new(),
        notes: Vec::new(),
    };

    let mut any_backend = false;

    if gnome_available() {
        any_backend = true;
        match register_gnome(shortcut, command, &mut report) {
            Ok(GnomeRegister::Registered) => {
                report.active = "GNOME Settings Daemon (custom shortcut)".into();
            }
            Ok(GnomeRegister::Refused) => {
                report.active = match report.conflicts.first() {
                    Some(conflict) => format!("conflict: {conflict}"),
                    None => "conflict: shortcut already in use".into(),
                };
            }
            Err(error) => report
                .notes
                .push(format!("GNOME shortcut registration failed: {error}")),
        }
    }

    if cinnamon_available() {
        any_backend = true;
        match register_cinnamon(shortcut, command) {
            Ok(()) => {
                if report.active == "none" {
                    report.active = "Cinnamon custom shortcut".into();
                } else {
                    report
                        .notes
                        .push("Also registered a Cinnamon custom shortcut.".into());
                }
            }
            Err(error) => report
                .notes
                .push(format!("Cinnamon shortcut registration failed: {error}")),
        }
    }

    if kde_available() {
        any_backend = true;
        match register_kde(shortcut, command) {
            Ok(notes) => {
                report.notes.extend(notes);
                if report.active == "none" {
                    report.active = "KDE Plasma global shortcut".into();
                }
            }
            Err(error) => report
                .notes
                .push(format!("KDE shortcut registration failed: {error}")),
        }
    }

    if xfce_available() {
        any_backend = true;
        match register_xfce(shortcut, command) {
            Ok(()) => {
                if report.active == "none" {
                    report.active = "XFCE keyboard shortcut".into();
                } else {
                    report
                        .notes
                        .push("Also registered an XFCE custom command shortcut.".into());
                }
            }
            Err(error) => report
                .notes
                .push(format!("XFCE shortcut registration failed: {error}")),
        }
    }

    if hyprland_available() {
        any_backend = true;
        match ensure_hyprland_source(&hypr_config_dir(), command, shortcut) {
            Ok(notes) => {
                let hypr_conflict = notes
                    .iter()
                    .any(|note| note.contains("conflicts with an existing bind"));
                report.notes.extend(notes);
                if hypr_conflict && report.active == "none" {
                    let message = "Hyprland shortcut conflicts with an existing bind; QuickFind's bind was left commented out.";
                    report.conflicts.push(message.into());
                    report.active = format!("conflict: {message}");
                } else if report.active == "none" {
                    report.active = "Hyprland".into();
                }
                if command_on_path("hyprctl") {
                    if let Err(error) = reload_hyprland() {
                        report.notes.push(error.to_string());
                    }
                }
            }
            Err(error) => report
                .notes
                .push(format!("Hyprland integration failed: {error}")),
        }
    }

    // Always write a portable hint so any desktop can be wired by hand.
    if let Err(error) = write_portable_shortcut_hint(shortcut, command) {
        report
            .notes
            .push(format!("Could not write portable shortcut hint: {error}"));
    } else if report.active == "none" {
        report.active = "portable hint (~/.config/quickfind/shortcut.hint)".into();
        report.notes.push(format!(
            "No auto-detected desktop binder matched. Bind `{command}` to {} in your desktop settings, or see ~/.config/quickfind/shortcut.hint.",
            human_accel(shortcut)
        ));
    }

    if !any_backend && report.active.starts_with("portable") {
        // Soft success: binaries work; user binds the shortcut manually.
        report.notes.push(
            "Supported auto-binders: GNOME, Cinnamon, KDE Plasma, XFCE, Hyprland.".into(),
        );
    }

    Ok(report)
}

/// Remove QuickFind's registered shortcuts. Other bindings stay.
pub fn unintegrate() -> Result<()> {
    let mut errors = Vec::new();

    if gnome_available() {
        if let Err(error) = unintegrate_gnome() {
            errors.push(format!("GNOME: {error}"));
        }
    }
    if cinnamon_available() {
        if let Err(error) = unintegrate_cinnamon() {
            errors.push(format!("Cinnamon: {error}"));
        }
    }
    if kde_available() {
        if let Err(error) = unintegrate_kde() {
            errors.push(format!("KDE: {error}"));
        }
    }
    if xfce_available() {
        if let Err(error) = unintegrate_xfce() {
            errors.push(format!("XFCE: {error}"));
        }
    }

    let hypr_dir = hypr_config_dir();
    if hyprland_available()
        || hypr_dir.join("quickfind.conf").exists()
        || hypr_dir.join("hyprland.conf").is_file()
    {
        if let Err(error) = remove_hyprland_integration(&hypr_dir) {
            errors.push(format!("Hyprland: {error}"));
        } else if command_on_path("hyprctl") {
            let _ = reload_hyprland();
        }
    }

    let hint = xdg_config_home().join("quickfind/shortcut.hint");
    if hint.is_file() {
        let _ = std::fs::remove_file(hint);
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(Error::Msg(errors.join("; ")))
    }
}

/// Map a GTK accelerator to Hyprland `(modifiers, key)`.
///
/// `<Control><Alt>space` becomes `("CTRL ALT", "space")`. Letters and `space`
/// are lowercase. `Return` stays `Return`.
pub fn accelerator_to_hyprland(accel: &str) -> Result<(String, String)> {
    let accel = strip_surrounding_quotes(accel.trim());
    if accel.is_empty() {
        return Err(Error::Msg("empty accelerator".into()));
    }
    let mut mods = Vec::new();
    let mut rest = accel;
    while rest.starts_with('<') {
        let Some(end) = rest.find('>') else {
            return Err(Error::Msg("unclosed modifier".into()));
        };
        let name = &rest[1..end];
        let mapped = match name.to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "primary" => "CTRL",
            "alt" | "mod1" => "ALT",
            "super" | "mod4" | "meta" => "SUPER",
            "shift" => "SHIFT",
            other => {
                return Err(Error::Msg(format!("unknown modifier <{other}>")));
            }
        };
        if !mods.contains(&mapped) {
            mods.push(mapped);
        }
        rest = &rest[end + 1..];
    }
    if rest.is_empty() {
        return Err(Error::Msg("accelerator missing key".into()));
    }
    let key = map_hypr_key(rest)?;
    Ok((mods.join(" "), key))
}

pub fn parse_gsettings_string_array(value: &str) -> Vec<String> {
    let mut rest = value.trim();
    if let Some(stripped) = rest.strip_prefix("@as") {
        rest = stripped.trim_start();
    }
    let chars: Vec<char> = rest.chars().collect();
    let mut paths = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '\'' {
            index += 1;
            let mut current = String::new();
            while index < chars.len() {
                if chars[index] == '\\' && index + 1 < chars.len() {
                    current.push(chars[index + 1]);
                    index += 2;
                    continue;
                }
                if chars[index] == '\'' {
                    index += 1;
                    break;
                }
                current.push(chars[index]);
                index += 1;
            }
            paths.push(current);
        } else {
            index += 1;
        }
    }
    paths
}

pub fn render_gsettings_string_array(paths: &[String]) -> String {
    let mut rendered = String::from("[");
    for (index, path) in paths.iter().enumerate() {
        if index > 0 {
            rendered.push_str(", ");
        }
        rendered.push_str(&gvariant_quote(path));
    }
    rendered.push(']');
    rendered
}

/// Describe other custom bindings that already use `shortcut`. `our_path` is ignored.
pub fn gnome_conflict_scan(
    entries: &[(String, String)],
    our_path: &str,
    shortcut: &str,
) -> Vec<String> {
    let wanted = canonical_accel(shortcut);
    let mut conflicts = Vec::new();
    for (path, binding) in entries {
        if same_binding_path(path, our_path) {
            continue;
        }
        if canonical_accel(binding) == wanted {
            let shown = strip_surrounding_quotes(binding.trim());
            conflicts.push(format!("{path} is already bound to {shown}"));
        }
    }
    conflicts
}

/// Write `hypr_dir/quickfind.conf` and append a source line to an existing
/// `hyprland.conf`. Does not create `hyprland.conf` and does not call `hyprctl`.
pub fn ensure_hyprland_source(
    hypr_dir: &Path,
    command: &str,
    shortcut: &str,
) -> Result<Vec<String>> {
    let command = command.trim();
    let shortcut = shortcut.trim();
    if command.is_empty()
        || command.contains('\n')
        || command.contains('\r')
        || command.contains('\0')
    {
        return Err(Error::Msg("command is empty or unsafe".into()));
    }
    let (mods, key) = accelerator_to_hyprland(shortcut)?;
    std::fs::create_dir_all(hypr_dir).map_err(Error::Io)?;

    let user_conf = hypr_dir.join("hyprland.conf");
    let user_text = if user_conf.is_file() {
        std::fs::read_to_string(&user_conf).map_err(Error::Io)?
    } else {
        String::new()
    };

    let mut notes = vec![
        "Hyprland 0.40+ supports windowrulev2; the blur rule applies only to class quickfind / dev.quickfind.QuickFind.".to_string(),
    ];
    if command.contains(',') {
        notes.push("Command contains a comma; Hyprland splits the bind line on commas.".into());
    }

    let bind = format_bind(&mods, &key, command);
    let bind_line = if let Some(existing) = find_user_bind_conflict(&user_text, &mods, &key) {
        notes.push(format!(
            "Hyprland shortcut conflicts with an existing bind ({existing}); QuickFind's bind was written commented out and the user's bind was left unchanged."
        ));
        format!("# {bind}")
    } else {
        bind
    };

    let managed =
        format!("# QuickFind managed file. Safe to delete.\n{bind_line}\n{WINDOW_RULE}\n");
    std::fs::write(hypr_dir.join("quickfind.conf"), managed).map_err(Error::Io)?;

    if user_conf.is_file() {
        append_source_line(&user_conf, &user_text)?;
    } else {
        notes.push(
            "hyprland.conf does not exist; wrote quickfind.conf only and did not create hyprland.conf.".into(),
        );
    }
    Ok(notes)
}

enum GnomeRegister {
    Registered,
    Refused,
}

fn register_gnome(
    shortcut: &str,
    command: &str,
    report: &mut IntegrationReport,
) -> Result<GnomeRegister> {
    let raw = gsettings_stdout(&["get", GNOME_KEYS_SCHEMA, "custom-keybindings"])?;
    let existing = parse_gsettings_string_array(&raw);
    let mut entries = Vec::new();
    for path in &existing {
        if same_binding_path(path, QUICKFIND_KEYBINDING_PATH) {
            continue;
        }
        let schema = format!("{GNOME_BINDING_SCHEMA}:{path}");
        match gsettings_stdout(&["get", &schema, "binding"]) {
            Ok(binding) => entries.push((path.clone(), binding)),
            Err(error) => {
                report
                    .notes
                    .push(format!("Could not read binding for {path}: {error}"));
            }
        }
    }

    let custom = gnome_conflict_scan(&entries, QUICKFIND_KEYBINDING_PATH, shortcut);
    let (hard_builtin, soft_notes) = builtin_conflicts(shortcut);
    report.notes.extend(soft_notes);
    if let Some(message) = hard_builtin {
        // Built-in compositor shortcuts still block (none for Ctrl+Space).
        report.conflicts.push(message);
        report.notes.push(
            "gsettings was not changed. QuickFind will not replace an existing shortcut.".into(),
        );
        return Ok(GnomeRegister::Refused);
    }

    // If another custom binding already owns this chord (e.g. Ulauncher on
    // Ctrl+Space), clear that binding so QuickFind can take it. The previous
    // custom-keybindings list is saved for rollback first.
    if !custom.is_empty() {
        write_rollback(raw.trim())?;
        for (path, _) in &entries {
            let binding = match gsettings_stdout(&[
                "get",
                &format!("{GNOME_BINDING_SCHEMA}:{path}"),
                "binding",
            ]) {
                Ok(value) => value,
                Err(_) => continue,
            };
            if canonical_accel(&binding) != canonical_accel(shortcut) {
                continue;
            }
            let schema = format!("{GNOME_BINDING_SCHEMA}:{path}");
            // Empty GVariant string: gsettings requires quoted `''`, not a bare empty arg.
            if gsettings_ok(&["set", &schema, "binding", "''"]).is_ok() {
                report.notes.push(format!(
                    "Cleared conflicting shortcut on {path} so QuickFind can use {shortcut}."
                ));
            }
        }
        report.conflicts.clear();
    }

    let (paths, changed) = with_quickfind_path(&existing);
    if changed {
        if custom.is_empty() {
            write_rollback(raw.trim())?;
        }
        let rendered = render_gsettings_string_array(&paths);
        gsettings_ok(&["set", GNOME_KEYS_SCHEMA, "custom-keybindings", &rendered])?;
    }

    let schema = format!("{GNOME_BINDING_SCHEMA}:{QUICKFIND_KEYBINDING_PATH}");
    gsettings_ok(&["set", &schema, "name", "QuickFind"])?;
    gsettings_ok(&["set", &schema, "command", command])?;
    gsettings_ok(&["set", &schema, "binding", shortcut])?;
    report.notes.push(
        "XDG GlobalShortcuts portal is available on this system (GNOME implements org.freedesktop.impl.portal.GlobalShortcuts). QuickFind uses the settings daemon so the shortcut is registered immediately without a portal dialog.".into(),
    );
    Ok(GnomeRegister::Registered)
}

fn unintegrate_gnome() -> Result<()> {
    let raw = gsettings_stdout(&["get", GNOME_KEYS_SCHEMA, "custom-keybindings"])?;
    let existing = parse_gsettings_string_array(&raw);
    let kept = without_quickfind_path(&existing);
    if kept.len() != existing.len() {
        let rendered = render_gsettings_string_array(&kept);
        gsettings_ok(&["set", GNOME_KEYS_SCHEMA, "custom-keybindings", &rendered])?;
    }
    let schema = format!("{GNOME_BINDING_SCHEMA}:{QUICKFIND_KEYBINDING_PATH}");
    gsettings_ok(&["reset-recursively", &schema])?;
    Ok(())
}

/// Hard conflicts block registration. Soft notes warn but still allow saving.
/// Ctrl+Space is soft: QuickFind may take it and clear a conflicting custom
/// binding such as Ulauncher when the user chooses that chord.
fn builtin_conflicts(shortcut: &str) -> (Option<String>, Vec<String>) {
    match canonical_accel(shortcut).as_str() {
        "ctrl+space" => (
            None,
            vec!["<Control>space may have been used by Ulauncher; conflicting custom bindings are cleared.".into()],
        ),
        "super+space" => (None, vec!["<Super>space switches input source".into()]),
        "alt+space" => (None, vec!["<Alt>space is the window menu".into()]),
        _ => (None, Vec::new()),
    }
}

fn with_quickfind_path(paths: &[String]) -> (Vec<String>, bool) {
    let mut merged = Vec::with_capacity(paths.len() + 1);
    let mut found = false;
    let mut changed = false;
    for path in paths {
        if same_binding_path(path, QUICKFIND_KEYBINDING_PATH) {
            if found {
                changed = true;
                continue;
            }
            found = true;
            if path != QUICKFIND_KEYBINDING_PATH {
                changed = true;
            }
            merged.push(QUICKFIND_KEYBINDING_PATH.to_string());
        } else {
            merged.push(path.clone());
        }
    }
    if !found {
        merged.push(QUICKFIND_KEYBINDING_PATH.to_string());
        changed = true;
    }
    (merged, changed)
}

fn without_quickfind_path(paths: &[String]) -> Vec<String> {
    paths
        .iter()
        .filter(|path| !same_binding_path(path, QUICKFIND_KEYBINDING_PATH))
        .cloned()
        .collect()
}

fn same_binding_path(left: &str, right: &str) -> bool {
    left.trim().trim_end_matches('/') == right.trim().trim_end_matches('/')
}

fn canonical_accel(accel: &str) -> String {
    match accelerator_to_hyprland(accel) {
        Ok((mods, key)) => {
            let mut parts: Vec<String> = mods
                .split_whitespace()
                .filter(|part| !part.is_empty())
                .map(|part| part.to_ascii_lowercase())
                .collect();
            parts.sort();
            if parts.is_empty() {
                key.to_ascii_lowercase()
            } else {
                format!("{}+{}", parts.join("+"), key.to_ascii_lowercase())
            }
        }
        Err(_) => strip_surrounding_quotes(accel.trim()).to_ascii_lowercase(),
    }
}

fn map_hypr_key(raw: &str) -> Result<String> {
    if raw.is_empty() || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(Error::Msg(format!("invalid key '{raw}'")));
    }
    if raw.chars().count() == 1 {
        let ch = raw.chars().next().expect("one char");
        if ch.is_ascii_alphabetic() {
            return Ok(ch.to_ascii_lowercase().to_string());
        }
        return Ok(ch.to_string());
    }
    match raw.to_ascii_lowercase().as_str() {
        "space" => Ok("space".into()),
        "return" | "enter" | "kp_enter" => Ok("Return".into()),
        "escape" | "esc" => Ok("escape".into()),
        "tab" => Ok("Tab".into()),
        "backspace" => Ok("BackSpace".into()),
        "delete" => Ok("Delete".into()),
        "insert" => Ok("Insert".into()),
        "home" => Ok("Home".into()),
        "end" => Ok("End".into()),
        "page_up" | "prior" => Ok("Prior".into()),
        "page_down" | "next" => Ok("Next".into()),
        "left" => Ok("Left".into()),
        "right" => Ok("Right".into()),
        "up" => Ok("Up".into()),
        "down" => Ok("Down".into()),
        other => {
            if let Some(number) = other.strip_prefix('f') {
                if !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Ok(format!("F{number}"));
                }
            }
            Ok(other.to_string())
        }
    }
}

fn format_bind(mods: &str, key: &str, command: &str) -> String {
    if mods.is_empty() {
        format!("bind = , {key}, exec, {command}")
    } else {
        format!("bind = {mods}, {key}, exec, {command}")
    }
}

fn find_user_bind_conflict(text: &str, mods: &str, key: &str) -> Option<String> {
    let wanted_mods = normalize_mod_set(mods);
    let wanted_key = key.to_ascii_lowercase();
    for line in text.lines() {
        let Some((line_mods, line_key)) = parse_hypr_bind(line) else {
            continue;
        };
        if line_mods == wanted_mods && line_key == wanted_key {
            return Some(line.trim().to_string());
        }
    }
    None
}

fn parse_hypr_bind(line: &str) -> Option<(Vec<String>, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let (head, rest) = trimmed.split_once('=')?;
    let head = head.trim();
    let Some(flags) = head.strip_prefix("bind") else {
        return None;
    };
    if !flags.chars().all(|ch| ch.is_ascii_alphabetic()) {
        return None;
    }
    let mut parts = rest.split(',');
    let mods = parts.next()?.trim();
    let key = parts.next()?.trim();
    if key.is_empty() {
        return None;
    }
    Some((normalize_mod_set(mods), key.to_ascii_lowercase()))
}

fn normalize_mod_set(mods: &str) -> Vec<String> {
    let mut values: Vec<String> = mods
        .split_whitespace()
        .filter(|part| !part.is_empty())
        .map(|part| part.to_ascii_uppercase())
        .collect();
    values.sort();
    values
}

fn append_source_line(path: &Path, text: &str) -> Result<()> {
    if text.lines().any(|line| line == SOURCE_LINE) {
        return Ok(());
    }
    let mut next = text.to_string();
    if !next.is_empty() && !next.ends_with('\n') {
        next.push('\n');
    }
    if !next.is_empty() {
        next.push('\n');
    }
    next.push_str(SOURCE_COMMENT);
    next.push('\n');
    next.push_str(SOURCE_LINE);
    next.push('\n');
    std::fs::write(path, next).map_err(Error::Io)?;
    Ok(())
}

fn remove_hyprland_integration(hypr_dir: &Path) -> Result<()> {
    let managed = hypr_dir.join("quickfind.conf");
    match std::fs::remove_file(&managed) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::Io(error)),
    }
    let conf = hypr_dir.join("hyprland.conf");
    if !conf.is_file() {
        return Ok(());
    }
    let text = std::fs::read_to_string(&conf).map_err(Error::Io)?;
    let stripped = strip_managed_source_lines(&text);
    if stripped != text {
        std::fs::write(&conf, stripped).map_err(Error::Io)?;
    }
    Ok(())
}

fn strip_managed_source_lines(text: &str) -> String {
    let mut out = String::new();
    for line in text.split_inclusive('\n') {
        let logical = line.trim_end_matches(['\r', '\n']);
        if logical == SOURCE_COMMENT || logical == SOURCE_LINE {
            continue;
        }
        out.push_str(line);
    }
    out
}

fn gvariant_quote(value: &str) -> String {
    let mut quoted = String::from("'");
    for ch in value.chars() {
        match ch {
            '\\' => quoted.push_str("\\\\"),
            '\'' => quoted.push_str("\\'"),
            _ => quoted.push(ch),
        }
    }
    quoted.push('\'');
    quoted
}

fn strip_surrounding_quotes(value: &str) -> &str {
    let bytes = value.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'\'' && last == b'\'') || (first == b'"' && last == b'"') {
            return &value[1..value.len() - 1];
        }
    }
    value
}

fn write_rollback(previous_array: &str) -> Result<()> {
    let dir = xdg_config_home().join("quickfind");
    std::fs::create_dir_all(&dir).map_err(Error::Io)?;
    let mut body = String::from("{\n  \"custom_keybindings\": ");
    body.push_str(&json_string(previous_array));
    body.push_str("\n}\n");
    std::fs::write(dir.join("rollback.json"), body).map_err(Error::Io)?;
    Ok(())
}

fn json_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => out.push_str(&format!("\\u{:04x}", u32::from(ch))),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn gsettings_stdout(args: &[&str]) -> Result<String> {
    let output = Command::new("gsettings")
        .args(args)
        .output()
        .map_err(Error::Io)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Msg(format!(
            "gsettings {} failed: {}",
            args.join(" "),
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn gsettings_ok(args: &[&str]) -> Result<()> {
    let output = Command::new("gsettings")
        .args(args)
        .output()
        .map_err(Error::Io)?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(Error::Msg(format!(
            "gsettings {} failed: {}",
            args.join(" "),
            stderr.trim()
        )))
    }
}

fn reload_hyprland() -> Result<()> {
    let output = Command::new("hyprctl")
        .arg("reload")
        .output()
        .map_err(Error::Io)?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        Err(Error::Msg(format!("hyprctl reload failed: {detail}")))
    }
}

fn current_desktop() -> String {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn desktop_has(token: &str) -> bool {
    current_desktop()
        .split([':', ';', ','])
        .any(|part| part.trim() == token || part.trim().contains(token))
}

fn gnome_available() -> bool {
    (desktop_has("gnome") || desktop_has("unity")) && command_on_path("gsettings")
}

fn cinnamon_available() -> bool {
    desktop_has("cinnamon") && command_on_path("gsettings")
}

fn kde_available() -> bool {
    (desktop_has("kde") || desktop_has("plasma"))
        && (command_on_path("kwriteconfig6") || command_on_path("kwriteconfig5"))
}

fn xfce_available() -> bool {
    desktop_has("xfce") && command_on_path("xfconf-query")
}

fn hyprland_available() -> bool {
    if command_on_path("hyprctl") {
        return true;
    }
    hypr_config_dir().join("hyprland.conf").is_file()
}

fn hypr_config_dir() -> PathBuf {
    xdg_config_home().join("hypr")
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

fn command_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

fn human_accel(accel: &str) -> String {
    accel
        .replace("<Control>", "Ctrl+")
        .replace("<Primary>", "Ctrl+")
        .replace("<Alt>", "Alt+")
        .replace("<Shift>", "Shift+")
        .replace("<Super>", "Super+")
        .replace('<', "")
        .replace('>', "")
}

fn accelerator_to_kde(accel: &str) -> Result<String> {
    let (mods, key) = accelerator_to_hyprland(accel)?;
    let mut parts: Vec<&str> = mods
        .split_whitespace()
        .map(|part| match part {
            "CTRL" => "Ctrl",
            "ALT" => "Alt",
            "SHIFT" => "Shift",
            "SUPER" => "Meta",
            other => other,
        })
        .collect();
    let key = match key.as_str() {
        "space" => "Space",
        "Return" => "Return",
        other if other.len() == 1 => other,
        other => other,
    };
    parts.push(key);
    Ok(parts.join("+"))
}

fn accelerator_to_xfce(accel: &str) -> Result<String> {
    let accel = strip_surrounding_quotes(accel.trim());
    let mut out = String::new();
    let mut rest = accel;
    while rest.starts_with('<') {
        let Some(end) = rest.find('>') else {
            return Err(Error::Msg("unclosed modifier".into()));
        };
        let name = &rest[1..end];
        match name.to_ascii_lowercase().as_str() {
            "control" | "ctrl" | "primary" => out.push_str("<Primary>"),
            "alt" | "mod1" => out.push_str("<Alt>"),
            "super" | "mod4" | "meta" => out.push_str("<Super>"),
            "shift" => out.push_str("<Shift>"),
            other => {
                return Err(Error::Msg(format!("unsupported modifier <{other}>")));
            }
        }
        rest = &rest[end + 1..];
    }
    if rest.is_empty() {
        return Err(Error::Msg("accelerator missing key".into()));
    }
    out.push_str(rest);
    Ok(out)
}

fn write_portable_shortcut_hint(shortcut: &str, command: &str) -> Result<()> {
    let dir = xdg_config_home().join("quickfind");
    std::fs::create_dir_all(&dir).map_err(Error::Io)?;
    let body = format!(
        "# QuickFind portable shortcut hint\n\
         # Written by `quickfind integrate`. Safe to delete.\n\
         #\n\
         # Bind this command in your desktop's keyboard settings:\n\
         #   Command: {command}\n\
         #   Shortcut: {human}  (GTK accel: {shortcut})\n\
         #\n\
         # Auto-binders tried when available: GNOME, Cinnamon, KDE Plasma, XFCE, Hyprland.\n",
        command = command,
        human = human_accel(shortcut),
        shortcut = shortcut,
    );
    std::fs::write(dir.join("shortcut.hint"), body).map_err(Error::Io)?;
    Ok(())
}

fn kwriteconfig_bin() -> Option<&'static str> {
    if command_on_path("kwriteconfig6") {
        Some("kwriteconfig6")
    } else if command_on_path("kwriteconfig5") {
        Some("kwriteconfig5")
    } else {
        None
    }
}

fn register_kde(shortcut: &str, command: &str) -> Result<Vec<String>> {
    let bin = kwriteconfig_bin().ok_or_else(|| Error::Msg("kwriteconfig not found".into()))?;
    let kde_accel = accelerator_to_kde(shortcut)?;
    // Plasma 6+ application launcher shortcut for our .desktop file.
    let group = "services][quickfind.desktop";
    run_ok(bin, &["--file", "kglobalshortcutsrc", "--group", group, "--key", "_k_friendly_name", "QuickFind"])?;
    run_ok(
        bin,
        &[
            "--file",
            "kglobalshortcutsrc",
            "--group",
            group,
            "--key",
            "_launch",
            &format!("{kde_accel},none,QuickFind"),
        ],
    )?;
    // Keep a small helper desktop action command documented for older Plasma.
    let _ = command;
    let mut notes = vec![format!(
        "Wrote Plasma global shortcut {kde_accel} for services][quickfind.desktop in kglobalshortcutsrc."
    )];
    notes.push(
        "If the shortcut does not appear immediately, log out/in or open System Settings → Shortcuts.".into(),
    );
    Ok(notes)
}

fn unintegrate_kde() -> Result<()> {
    let Some(bin) = kwriteconfig_bin() else {
        return Ok(());
    };
    let group = "services][quickfind.desktop";
    let _ = run_ok(
        bin,
        &[
            "--file",
            "kglobalshortcutsrc",
            "--group",
            group,
            "--key",
            "_launch",
            "--delete",
        ],
    );
    let _ = run_ok(
        bin,
        &[
            "--file",
            "kglobalshortcutsrc",
            "--group",
            group,
            "--key",
            "_k_friendly_name",
            "--delete",
        ],
    );
    Ok(())
}

fn register_xfce(shortcut: &str, command: &str) -> Result<()> {
    let xfce = accelerator_to_xfce(shortcut)?;
    let property = format!("/commands/custom/{xfce}");
    // Create or reset the property, then set the command.
    let _ = Command::new("xfconf-query")
        .args(["-c", "xfce4-keyboard-shortcuts", "-p", &property, "-r"])
        .status();
    let status = Command::new("xfconf-query")
        .args([
            "-c",
            "xfce4-keyboard-shortcuts",
            "-p",
            &property,
            "-n",
            "-t",
            "string",
            "-s",
            command,
        ])
        .status()
        .map_err(Error::Io)?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::Msg(format!(
            "xfconf-query failed to set {property}"
        )))
    }
}

fn unintegrate_xfce() -> Result<()> {
    // Best-effort: remove common QuickFind chords we may have written.
    for accel in ["<Primary>space", "<Primary><Alt>space", "<Super>space"] {
        let property = format!("/commands/custom/{accel}");
        let _ = Command::new("xfconf-query")
            .args(["-c", "xfce4-keyboard-shortcuts", "-p", &property, "-r"])
            .status();
    }
    Ok(())
}

const CINNAMON_KEYS_SCHEMA: &str = "org.cinnamon.desktop.keybindings";
const CINNAMON_BINDING_SCHEMA: &str =
    "org.cinnamon.desktop.keybindings.custom-keybinding";
const CINNAMON_KEYBINDING_PATH: &str =
    "/org/cinnamon/desktop/keybindings/custom-keybindings/quickfind/";

fn register_cinnamon(shortcut: &str, command: &str) -> Result<()> {
    let raw = gsettings_stdout(&["get", CINNAMON_KEYS_SCHEMA, "custom-list"]).unwrap_or_else(|_| {
        "[]".into()
    });
    let existing = parse_gsettings_string_array(&raw);
    let mut paths = existing.clone();
    if !paths
        .iter()
        .any(|path| same_binding_path(path, CINNAMON_KEYBINDING_PATH))
    {
        paths.push(CINNAMON_KEYBINDING_PATH.to_string());
        let rendered = render_gsettings_string_array(&paths);
        gsettings_ok(&["set", CINNAMON_KEYS_SCHEMA, "custom-list", &rendered])?;
    }
    let schema = format!("{CINNAMON_BINDING_SCHEMA}:{CINNAMON_KEYBINDING_PATH}");
    gsettings_ok(&["set", &schema, "name", "QuickFind"])?;
    gsettings_ok(&["set", &schema, "command", command])?;
    // Cinnamon bindings are string arrays.
    let binding = render_gsettings_string_array(&[shortcut.to_string()]);
    gsettings_ok(&["set", &schema, "binding", &binding])?;
    Ok(())
}

fn unintegrate_cinnamon() -> Result<()> {
    let raw = gsettings_stdout(&["get", CINNAMON_KEYS_SCHEMA, "custom-list"])?;
    let existing = parse_gsettings_string_array(&raw);
    let kept: Vec<String> = existing
        .into_iter()
        .filter(|path| !same_binding_path(path, CINNAMON_KEYBINDING_PATH))
        .collect();
    let rendered = render_gsettings_string_array(&kept);
    gsettings_ok(&["set", CINNAMON_KEYS_SCHEMA, "custom-list", &rendered])?;
    let schema = format!("{CINNAMON_BINDING_SCHEMA}:{CINNAMON_KEYBINDING_PATH}");
    let _ = gsettings_ok(&["reset-recursively", &schema]);
    Ok(())
}

fn run_ok(program: &str, args: &[&str]) -> Result<()> {
    let output = Command::new(program).args(args).output().map_err(Error::Io)?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(Error::Msg(format!(
            "{program} {} failed: {}",
            args.join(" "),
            stderr.trim()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ULAUNCHER: &str =
        "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/";
    const CLIPMAN: &str =
        "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/clipman/";
    const MACHINE_LIST: &str = "['/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/', '/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/clipman/']";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("quickfind-{label}-{}-{nanos}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parse_gsettings_string_array_accepts_empty_and_paths() {
        assert!(parse_gsettings_string_array("@as []").is_empty());
        assert!(parse_gsettings_string_array("[]").is_empty());
        assert!(parse_gsettings_string_array("  @as []  \n").is_empty());
        assert_eq!(
            parse_gsettings_string_array("['/org/foo/', '/org/bar/']"),
            vec!["/org/foo/".to_string(), "/org/bar/".to_string()]
        );
        assert_eq!(
            parse_gsettings_string_array(MACHINE_LIST),
            vec![ULAUNCHER.to_string(), CLIPMAN.to_string()]
        );
    }

    #[test]
    fn render_gsettings_string_array_uses_single_quotes() {
        let rendered = render_gsettings_string_array(&["/org/foo/".into(), "/org/bar/".into()]);
        assert_eq!(rendered, "['/org/foo/', '/org/bar/']");
        assert_eq!(render_gsettings_string_array(&[]), "[]");
        let quoted = render_gsettings_string_array(&["a'b".into()]);
        assert_eq!(
            parse_gsettings_string_array(&quoted),
            vec!["a'b".to_string()]
        );
    }

    #[test]
    fn quickfind_path_is_appended_after_ulauncher_and_clipman() {
        assert_eq!(
            QUICKFIND_KEYBINDING_PATH,
            "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/quickfind/"
        );
        let existing = parse_gsettings_string_array(MACHINE_LIST);
        let (merged, changed) = with_quickfind_path(&existing);
        assert!(changed);
        assert_eq!(
            render_gsettings_string_array(&merged),
            "['/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/', '/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/clipman/', '/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/quickfind/']"
        );
        let (again, changed_again) = with_quickfind_path(&merged);
        assert!(!changed_again);
        assert_eq!(again, merged);

        let kept = without_quickfind_path(&merged);
        assert_eq!(render_gsettings_string_array(&kept), MACHINE_LIST);
    }

    #[test]
    fn control_space_is_a_soft_note_and_super_space_is_only_a_note() {
        let (hard, soft) = builtin_conflicts("<Control>space");
        assert!(hard.is_none());
        assert!(!soft.is_empty());
        let (hard, soft) = builtin_conflicts("<Primary>space");
        assert!(hard.is_none());
        assert!(!soft.is_empty());
        let (hard, soft) = builtin_conflicts("<Super>space");
        assert!(hard.is_none());
        assert!(soft[0].contains("input source"));
        let (hard, soft) = builtin_conflicts("<Alt>space");
        assert!(hard.is_none());
        assert!(soft[0].contains("window menu"));
        let (hard, soft) = builtin_conflicts("<Control><Alt>space");
        assert!(hard.is_none());
        assert!(soft.is_empty());
    }

    #[test]
    fn accelerator_to_kde_and_xfce_map_control_space() {
        assert_eq!(accelerator_to_kde("<Control>space").unwrap(), "Ctrl+Space");
        assert_eq!(
            accelerator_to_xfce("<Control><Alt>space").unwrap(),
            "<Primary><Alt>space"
        );
        assert_eq!(human_accel("<Control>space"), "Ctrl+space");
    }

    #[test]
    fn accelerator_to_hyprland_uses_canonical_names() {
        assert_eq!(
            accelerator_to_hyprland("<Control><Alt>space").unwrap(),
            ("CTRL ALT".into(), "space".into())
        );
        assert_eq!(
            accelerator_to_hyprland("<Super>k").unwrap(),
            ("SUPER".into(), "k".into())
        );
        assert_eq!(
            accelerator_to_hyprland("<Control>Return").unwrap(),
            ("CTRL".into(), "Return".into())
        );
        assert!(accelerator_to_hyprland("<Foo>a").is_err());
    }

    #[test]
    fn gnome_conflict_scan_ignores_our_path_and_matches_quotes() {
        let entries = vec![
            (ULAUNCHER.to_string(), "'<Control>space'".into()),
            (CLIPMAN.to_string(), "'<Shift><Control>v'".into()),
            (
                QUICKFIND_KEYBINDING_PATH.to_string(),
                "<Control><Alt>space".into(),
            ),
        ];
        let ctrl = gnome_conflict_scan(&entries, QUICKFIND_KEYBINDING_PATH, "<Control>space");
        assert_eq!(ctrl.len(), 1);
        assert!(ctrl[0].contains("custom0"));
        assert!(!ctrl[0].contains("clipman"));

        let clip = gnome_conflict_scan(&entries, QUICKFIND_KEYBINDING_PATH, "<Control><Shift>v");
        assert_eq!(clip.len(), 1);
        assert!(clip[0].contains("clipman"));

        let ours = gnome_conflict_scan(&entries, QUICKFIND_KEYBINDING_PATH, "<Control><Alt>space");
        assert!(ours.is_empty());

        let both = vec![
            (
                QUICKFIND_KEYBINDING_PATH.to_string(),
                "<Control><Alt>space".into(),
            ),
            (ULAUNCHER.to_string(), "<Alt><Control>space".into()),
        ];
        let found = gnome_conflict_scan(&both, QUICKFIND_KEYBINDING_PATH, "<Control><Alt>space");
        assert_eq!(found.len(), 1);
        assert!(found[0].contains("custom0"));
    }

    #[test]
    fn ensure_hyprland_source_appends_without_damaging_binds() {
        let dir = TempDir::new("hypr");
        let conf = dir.0.join("hyprland.conf");
        let original = "bind = SUPER, Q, exec, kitty\n# keep me\n";
        std::fs::write(&conf, original).unwrap();
        let command = "/home/youngjay/.local/bin/quickfind toggle";
        let notes = ensure_hyprland_source(&dir.0, command, "<Control><Alt>space").unwrap();
        assert!(notes.iter().any(|note| note.contains("0.40")));

        let after = std::fs::read_to_string(&conf).unwrap();
        assert!(after.starts_with(original), "{after}");
        assert!(after.contains("bind = SUPER, Q, exec, kitty\n"));
        assert!(after.contains("# keep me\n"));
        assert_eq!(
            after
                .matches("source = ~/.config/hypr/quickfind.conf")
                .count(),
            1
        );
        assert_eq!(after.matches("# quickfind: managed source").count(), 1);

        let managed = std::fs::read_to_string(dir.0.join("quickfind.conf")).unwrap();
        assert!(managed.starts_with("# QuickFind managed file. Safe to delete.\n"));
        assert!(managed.contains(
            "bind = CTRL ALT, space, exec, /home/youngjay/.local/bin/quickfind toggle\n"
        ));
        assert!(managed
            .contains("windowrulev2 = blur on, class:^(dev\\.quickfind\\.QuickFind|quickfind)$\n"));
        assert!(!managed.contains("noblur"));

        let again = ensure_hyprland_source(&dir.0, command, "<Control><Alt>space").unwrap();
        assert!(!again
            .iter()
            .any(|note| note.to_lowercase().contains("conflict")));
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), after);
    }

    #[test]
    fn hyprland_conflict_comments_only_our_bind() {
        let dir = TempDir::new("hypr-conflict");
        let conf = dir.0.join("hyprland.conf");
        let original = "bind = ALT CTRL, space, exec, kitty\nbind = SUPER, Q, exec, kitty\n";
        std::fs::write(&conf, original).unwrap();
        let notes = ensure_hyprland_source(
            &dir.0,
            "/home/youngjay/.local/bin/quickfind toggle",
            "<Control><Alt>space",
        )
        .unwrap();
        let after = std::fs::read_to_string(&conf).unwrap();
        assert!(after.starts_with(original), "{after}");
        assert!(after.contains("bind = ALT CTRL, space, exec, kitty\n"));
        assert!(after.contains("bind = SUPER, Q, exec, kitty\n"));
        assert!(!after.contains("# bind = SUPER, Q"));

        let managed = std::fs::read_to_string(dir.0.join("quickfind.conf")).unwrap();
        assert!(managed.contains(
            "# bind = CTRL ALT, space, exec, /home/youngjay/.local/bin/quickfind toggle\n"
        ));
        assert!(managed.lines().all(|line| !line.starts_with("bind =")));
        assert!(notes
            .iter()
            .any(|note| note.to_lowercase().contains("conflict")));
    }

    #[test]
    fn remove_hyprland_source_keeps_user_binds() {
        let dir = TempDir::new("hypr-remove");
        std::fs::write(
            dir.0.join("hyprland.conf"),
            "bind = SUPER, Q, exec, kitty\n\n# quickfind: managed source\nsource = ~/.config/hypr/quickfind.conf\n",
        )
        .unwrap();
        std::fs::write(dir.0.join("quickfind.conf"), "managed\n").unwrap();
        remove_hyprland_integration(&dir.0).unwrap();
        assert!(!dir.0.join("quickfind.conf").exists());
        let text = std::fs::read_to_string(dir.0.join("hyprland.conf")).unwrap();
        assert_eq!(text, "bind = SUPER, Q, exec, kitty\n\n");
    }
}
