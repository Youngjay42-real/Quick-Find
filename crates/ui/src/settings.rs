//! QuickFind settings window (GTK 3).

use gdk::keys::constants::{
    Alt_L, Alt_R, BackSpace, Control_L, Control_R, Escape, Hyper_L, Hyper_R, ISO_Level3_Shift,
    Meta_L, Meta_R, Shift_L, Shift_R, Super_L, Super_R,
};
use gdk::{keys::Key, EventKey, ModifierType};
use gtk::prelude::*;
use gtk::{
    Adjustment, Align, Box as GtkBox, Button, ComboBoxText, Dialog, FileChooserAction,
    FileChooserDialog, HeaderBar, Label, ListBox, ListBoxRow, MessageDialog, MessageType,
    Orientation, PositionType, ResponseType, Scale, ScrolledWindow, Switch, TextView, Window,
    WindowType,
};
use quickfind_core::{
    home_dir, integrate, load_config, save_config, set_autostart, send, ClientRequest, Config,
    IntegrationReport,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

type PersistResult = Result<Option<IntegrationReport>, (String, Vec<String>)>;

pub fn run() {
    if gtk::init().is_err() {
        eprintln!("QuickFind Settings: failed to initialize GTK");
        return;
    }

    let cfg = match load_config() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("QuickFind Settings: could not load config: {e}");
            return;
        }
    };

    let home = home_dir();
    let daemon_command = format!("{}/.local/bin/quickfindd", home.display());
    let ui_command = format!("{}/.local/bin/quickfind toggle", home.display());

    let cfg = Rc::new(RefCell::new(cfg));

    let window = Window::new(WindowType::Toplevel);
    window.set_title("QuickFind Settings");
    window.set_default_size(640, 640);
    window.set_resizable(true);

    let header = HeaderBar::new();
    header.set_title(Some("QuickFind Settings"));
    header.set_show_close_button(true);
    window.set_titlebar(Some(&header));

    let scroll = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
    scroll.set_vexpand(true);
    window.add(&scroll);

    let outer = GtkBox::new(Orientation::Vertical, 12);
    outer.set_margin_top(12);
    outer.set_margin_bottom(12);
    outer.set_margin_start(12);
    outer.set_margin_end(12);
    scroll.add(&outer);

    let shortcut_label = Label::new(None);
    shortcut_label.set_halign(Align::Start);
    shortcut_label.set_text(&shortcut_human(&cfg.borrow().shortcut));

    let integration_label = Label::new(None);
    integration_label.set_halign(Align::Start);
    integration_label.set_xalign(0.0);
    integration_label.set_line_wrap(true);
    integration_label.set_line_wrap_mode(gtk::pango::WrapMode::Word);
    integration_label.set_selectable(true);
    integration_label.set_text(integration_static_text());

    let status_state = status_line("State: —");
    let status_files = status_line("Files: —");
    let status_apps = status_line("Apps: —");
    let status_watch = status_line("Watch mode: —");
    let status_completed = status_line("Last completed: —");
    let status_error = status_line("Last error: —");
    status_error.set_line_wrap(true);
    let status_current = status_line("Current path: —");
    status_current.set_line_wrap(true);

    let indexed_list = ListBox::new();
    indexed_list.set_selection_mode(gtk::SelectionMode::None);
    let excluded_paths_list = ListBox::new();
    excluded_paths_list.set_selection_mode(gtk::SelectionMode::None);

    let exclude_names_view = TextView::new();
    exclude_names_view.set_wrap_mode(gtk::WrapMode::WordChar);
    exclude_names_view.set_left_margin(4);
    exclude_names_view.set_right_margin(4);
    exclude_names_view.set_top_margin(4);
    exclude_names_view.set_bottom_margin(4);
    if let Some(buf) = exclude_names_view.buffer() {
        let text = cfg.borrow().exclude_names.join("\n");
        buf.set_text(&text);
    }

    let theme_combo = ComboBoxText::new();
    theme_combo.append(Some("auto"), "System");
    theme_combo.append(Some("dark"), "Dark");
    theme_combo.append(Some("light"), "Light");
    let theme_owned = cfg.borrow().theme.clone();
    let active_id = match theme_owned.as_str() {
        "dark" => "dark",
        "light" => "light",
        _ => "auto",
    };
    theme_combo.set_active_id(Some(active_id));

    let sw_autostart = switch_row("Start automatically", None, cfg.borrow().autostart);
    let sw_hidden = switch_row("Include hidden files", None, cfg.borrow().include_hidden);
    let sw_mounts = switch_row("Index external drives", None, cfg.borrow().index_mounts);
    let sw_web = switch_row("Web search result", None, cfg.borrow().web_search);
    let sw_recents = switch_row(
        "Show recent apps and files",
        Some("When on, opening the launcher with an empty search lists recent items."),
        cfg.borrow().show_recents,
    );
    let sw_anim = switch_row("Animations", None, cfg.borrow().animations);
    let sw_dim = switch_row("Dim the background", None, cfg.borrow().dim_backdrop);
    let sw_content = switch_row(
        "Content search",
        Some("Off by default. This version indexes file names only."),
        cfg.borrow().content_search,
    );
    sw_content.1.style_context().add_class(gtk::STYLE_CLASS_DIM_LABEL);

    let indexed_dirs_cell: Rc<RefCell<Vec<PathBuf>>> =
        Rc::new(RefCell::new(cfg.borrow().indexed_dirs.clone()));
    let excluded_dirs_cell: Rc<RefCell<Vec<PathBuf>>> =
        Rc::new(RefCell::new(cfg.borrow().excluded_dirs.clone()));

    refresh_indexed_list_ui(&indexed_list, &indexed_dirs_cell, &window);
    refresh_excluded_list_ui(&excluded_paths_list, &excluded_dirs_cell);

    outer.pack_start(&section_label("Keyboard shortcut"), false, false, 0);
    let shortcut_row = GtkBox::new(Orientation::Horizontal, 8);
    shortcut_row.pack_start(&shortcut_label, true, true, 0);
    let change_shortcut = Button::with_label("Change");
    shortcut_row.pack_start(&change_shortcut, false, false, 0);
    outer.pack_start(&shortcut_row, false, false, 0);

    outer.pack_start(&section_label("Behavior"), false, false, 0);
    for row in [
        &sw_autostart.0,
        &sw_hidden.0,
        &sw_mounts.0,
        &sw_web.0,
        &sw_recents.0,
        &sw_anim.0,
        &sw_dim.0,
        &sw_content.0,
    ] {
        outer.pack_start(row, false, false, 0);
    }

    outer.pack_start(&section_label("Search bar position"), false, false, 0);
    let pos_help = Label::new(Some(
        "Drag the grip on the search bar to move it — the position is saved automatically. Or set vertical position here (0% = top, 50% = middle).",
    ));
    pos_help
        .style_context()
        .add_class(gtk::STYLE_CLASS_DIM_LABEL);
    pos_help.set_halign(Align::Start);
    pos_help.set_xalign(0.0);
    pos_help.set_line_wrap(true);
    outer.pack_start(&pos_help, false, false, 0);
    let pos_adj = Adjustment::new(
        f64::from(cfg.borrow().panel_top_percent),
        0.0,
        80.0,
        1.0,
        5.0,
        0.0,
    );
    let pos_scale = Scale::new(Orientation::Horizontal, Some(&pos_adj));
    pos_scale.set_digits(0);
    pos_scale.set_draw_value(true);
    pos_scale.set_value_pos(PositionType::Right);
    pos_scale.set_hexpand(true);
    outer.pack_start(&pos_scale, false, false, 0);

    outer.pack_start(&section_label("Theme"), false, false, 0);
    outer.pack_start(&theme_combo, false, false, 0);

    outer.pack_start(&section_label("Indexed folders"), false, false, 0);
    let indexed_scroll = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    indexed_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
    indexed_scroll.set_min_content_height(80);
    indexed_scroll.add(&indexed_list);
    outer.pack_start(&indexed_scroll, false, false, 0);
    let add_indexed = Button::with_label("Add folder…");
    outer.pack_start(&add_indexed, false, false, 0);

    outer.pack_start(&section_label("Excluded directory names"), false, false, 0);
    let names_help = Label::new(Some("One name per line (e.g. node_modules, .git)."));
    names_help.style_context().add_class(gtk::STYLE_CLASS_DIM_LABEL);
    names_help.set_halign(Align::Start);
    names_help.set_xalign(0.0);
    outer.pack_start(&names_help, false, false, 0);
    let names_scroll = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    names_scroll.set_min_content_height(100);
    names_scroll.add(&exclude_names_view);
    outer.pack_start(&names_scroll, false, false, 0);

    outer.pack_start(&section_label("Excluded paths"), false, false, 0);
    let excl_scroll = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    excl_scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
    excl_scroll.set_min_content_height(60);
    excl_scroll.add(&excluded_paths_list);
    outer.pack_start(&excl_scroll, false, false, 0);
    let add_excluded = Button::with_label("Add path…");
    outer.pack_start(&add_excluded, false, false, 0);

    outer.pack_start(&section_label("Index status"), false, false, 0);
    for lbl in [
        &status_state,
        &status_files,
        &status_apps,
        &status_watch,
        &status_completed,
        &status_error,
        &status_current,
    ] {
        outer.pack_start(lbl, false, false, 0);
    }
    let refresh_btn = Button::with_label("Refresh");
    outer.pack_start(&refresh_btn, false, false, 0);

    let rebuild_btn = Button::with_label("Rebuild index");
    outer.pack_start(&rebuild_btn, false, false, 0);

    outer.pack_start(&section_label("Desktop integration"), false, false, 0);
    outer.pack_start(&integration_label, false, false, 0);

    let bottom = GtkBox::new(Orientation::Horizontal, 8);
    bottom.set_halign(Align::End);
    bottom.set_margin_top(12);
    let save_btn = Button::with_label("Save");
    save_btn.style_context().add_class(gtk::STYLE_CLASS_SUGGESTED_ACTION);
    let close_btn = Button::with_label("Close");
    bottom.pack_start(&save_btn, false, false, 0);
    bottom.pack_start(&close_btn, false, false, 0);
    outer.pack_start(&bottom, false, false, 0);

    let refresh_status = {
        let status_state = status_state.clone();
        let status_files = status_files.clone();
        let status_apps = status_apps.clone();
        let status_watch = status_watch.clone();
        let status_completed = status_completed.clone();
        let status_error = status_error.clone();
        let status_current = status_current.clone();
        move || update_status_labels(
            &status_state,
            &status_files,
            &status_apps,
            &status_watch,
            &status_completed,
            &status_error,
            &status_current,
        )
    };

    change_shortcut.connect_clicked({
        let window = window.clone();
        let cfg = Rc::clone(&cfg);
        let shortcut_label = shortcut_label.clone();
        let integration_label = integration_label.clone();
        let daemon_command = daemon_command.clone();
        let ui_command = ui_command.clone();
        move |_| {
            open_shortcut_dialog(
                &window,
                &cfg,
                &shortcut_label,
                &integration_label,
                &daemon_command,
                &ui_command,
            );
        }
    });

    add_indexed.connect_clicked({
        let window = window.clone();
        let indexed_dirs_cell = Rc::clone(&indexed_dirs_cell);
        let indexed_list = indexed_list.clone();
        move |_| {
            if let Some(path) = pick_folder(&window, "Choose a folder to index") {
                let mut dirs = indexed_dirs_cell.borrow_mut();
                if !dirs.iter().any(|p| p == &path) {
                    dirs.push(path);
                }
                refresh_indexed_list_ui(&indexed_list, &indexed_dirs_cell, &window);
            }
        }
    });

    add_excluded.connect_clicked({
        let window = window.clone();
        let excluded_dirs_cell = Rc::clone(&excluded_dirs_cell);
        let excluded_paths_list = excluded_paths_list.clone();
        move |_| {
            if let Some(path) = pick_folder(&window, "Choose a path to exclude") {
                let mut dirs = excluded_dirs_cell.borrow_mut();
                if !dirs.iter().any(|p| p == &path) {
                    dirs.push(path);
                }
                refresh_excluded_list_ui(&excluded_paths_list, &excluded_dirs_cell);
            }
        }
    });

    refresh_btn.connect_clicked({
        let refresh_status = refresh_status.clone();
        move |_| refresh_status()
    });

    rebuild_btn.connect_clicked({
        let window = window.clone();
        move |_| match send(&ClientRequest::Reindex) {
            Ok(resp) if resp.ok => {}
            Ok(resp) => show_error(Some(&window), "Rebuild index", &resp.error),
            Err(e) => show_error(Some(&window), "Rebuild index", &e.to_string()),
        }
    });

    save_btn.connect_clicked({
        let cfg = Rc::clone(&cfg);
        let window = window.clone();
        let sw_autostart = sw_autostart.2.clone();
        let sw_hidden = sw_hidden.2.clone();
        let sw_mounts = sw_mounts.2.clone();
        let sw_web = sw_web.2.clone();
        let sw_recents = sw_recents.2.clone();
        let sw_anim = sw_anim.2.clone();
        let sw_dim = sw_dim.2.clone();
        let sw_content = sw_content.2.clone();
        let theme_combo = theme_combo.clone();
        let pos_scale = pos_scale.clone();
        let exclude_names_view = exclude_names_view.clone();
        let indexed_dirs_cell = Rc::clone(&indexed_dirs_cell);
        let excluded_dirs_cell = Rc::clone(&excluded_dirs_cell);
        let integration_label = integration_label.clone();
        let daemon_command = daemon_command.clone();
        let ui_command = ui_command.clone();
        move |_| {
            let new_cfg = collect_config_from_ui(
                &cfg.borrow(),
                &sw_autostart,
                &sw_hidden,
                &sw_mounts,
                &sw_web,
                &sw_recents,
                &sw_anim,
                &sw_dim,
                &sw_content,
                &theme_combo,
                &pos_scale,
                &exclude_names_view,
                &indexed_dirs_cell.borrow(),
                &excluded_dirs_cell.borrow(),
            );
            *cfg.borrow_mut() = new_cfg.clone();
            match persist_config(&new_cfg, &daemon_command, &ui_command) {
                Ok(report) => update_integration_label(&integration_label, report.as_ref(), &[]),
                Err((msg, conflicts)) => {
                    update_integration_label(&integration_label, None, &conflicts);
                    show_error(Some(&window), "Save settings", &msg);
                }
            }
        }
    });

    close_btn.connect_clicked({
        let window = window.clone();
        move |_| window.close()
    });

    refresh_status();

    let refresh_status_poll = refresh_status.clone();
    let source_id = Rc::new(RefCell::new(Some(glib::timeout_add_local(
        Duration::from_millis(1000),
        move || {
            refresh_status_poll();
            glib::ControlFlow::Continue
        },
    ))));

    window.connect_destroy({
        let source_id = Rc::clone(&source_id);
        move |_| {
            if let Some(id) = source_id.borrow_mut().take() {
                id.remove();
            }
        }
    });

    window.show_all();
    gtk::main();
}

// --- persistence & integration -------------------------------------------------

fn persist_config(cfg: &Config, daemon_command: &str, ui_command: &str) -> PersistResult {
    // Register the shortcut before writing config so a rejected binding
    // is not saved as the active shortcut.
    let report = match integrate(&cfg.shortcut, ui_command) {
        Ok(r) => {
            if !r.conflicts.is_empty() {
                return Err((
                    "Shortcut conflicts with another desktop binding.".to_string(),
                    r.conflicts,
                ));
            }
            r
        }
        Err(e) => return Err((e.to_string(), Vec::new())),
    };

    if let Err(e) = save_config(cfg) {
        return Err((e.to_string(), Vec::new()));
    }

    if daemon_alive() {
        let toml = config_to_toml(cfg);
        match send(&ClientRequest::SetConfig { toml }) {
            Ok(resp) if !resp.ok => {
                return Err((
                    if resp.error.is_empty() {
                        "Daemon rejected configuration".to_string()
                    } else {
                        resp.error
                    },
                    Vec::new(),
                ));
            }
            Err(_) => {}
            _ => {}
        }
    }

    if let Err(e) = set_autostart(cfg.autostart, daemon_command) {
        return Err((e.to_string(), Vec::new()));
    }

    Ok(Some(report))
}

fn collect_config_from_ui(
    cfg_base: &Config,
    sw_autostart: &Switch,
    sw_hidden: &Switch,
    sw_mounts: &Switch,
    sw_web: &Switch,
    sw_recents: &Switch,
    sw_anim: &Switch,
    sw_dim: &Switch,
    sw_content: &Switch,
    theme_combo: &ComboBoxText,
    pos_scale: &Scale,
    exclude_names_view: &TextView,
    indexed: &[PathBuf],
    excluded: &[PathBuf],
) -> Config {
    let mut cfg = cfg_base.clone();
    cfg.autostart = sw_autostart.is_active();
    cfg.include_hidden = sw_hidden.is_active();
    cfg.index_mounts = sw_mounts.is_active();
    cfg.web_search = sw_web.is_active();
    cfg.show_recents = sw_recents.is_active();
    cfg.animations = sw_anim.is_active();
    cfg.dim_backdrop = sw_dim.is_active();
    cfg.content_search = sw_content.is_active();
    cfg.panel_top_percent = pos_scale.value().round().clamp(0.0, 80.0) as u8;
    cfg.theme = theme_combo
        .active_id()
        .map(|id| id.to_string())
        .unwrap_or_else(|| "auto".to_string());
    cfg.indexed_dirs = indexed.to_vec();
    cfg.excluded_dirs = excluded.to_vec();

    if let Some(buf) = exclude_names_view.buffer() {
        let (start, end) = buf.bounds();
        let raw = buf.text(&start, &end, true).unwrap_or_default();
        cfg.exclude_names = raw
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect();
    }
    cfg
}

fn update_status_labels(
    state: &Label,
    files: &Label,
    apps: &Label,
    watch: &Label,
    completed: &Label,
    error: &Label,
    current: &Label,
) {
    match send(&ClientRequest::Status) {
        Ok(resp) if resp.ok => {
            if let Some(st) = resp.status {
                state.set_text(&format!("State: {}", st.state));
                files.set_text(&format!("Files: {}", st.files));
                apps.set_text(&format!("Apps: {}", st.apps));
                watch.set_text(&format!("Watch mode: {}", st.watch_mode));
                completed.set_text(&format!(
                    "Last completed: {}",
                    format_last_completed(st.last_completed)
                ));
                let err = if st.last_error.is_empty() {
                    "—".to_string()
                } else {
                    st.last_error
                };
                error.set_text(&format!("Last error: {err}"));
                let cur = if st.current_path.is_empty() {
                    "—".to_string()
                } else {
                    st.current_path
                };
                current.set_text(&format!("Current path: {cur}"));
                return;
            }
        }
        _ => {}
    }
    state.set_text("Indexer is not running");
    files.set_text("Files: —");
    apps.set_text("Apps: —");
    watch.set_text("Watch mode: —");
    completed.set_text("Last completed: —");
    error.set_text("Last error: —");
    current.set_text("Current path: —");
}

fn update_integration_label(label: &Label, report: Option<&IntegrationReport>, conflicts: &[String]) {
    let mut text = integration_static_text().to_string();
    if let Some(r) = report {
        text.push_str(&format!("\n\nBinding status: {}", r.active));
        if !r.shortcut.is_empty() {
            text.push_str(&format!("\nShortcut: {}", shortcut_human(&r.shortcut)));
        }
        if !r.notes.is_empty() {
            for n in &r.notes {
                text.push_str(&format!("\n• {n}"));
            }
        }
    }
    if !conflicts.is_empty() {
        text.push_str("\n\nConflicts:");
        for c in conflicts {
            text.push_str(&format!("\n• {c}"));
        }
    }
    label.set_text(&text);
}

fn integration_static_text() -> &'static str {
    "Active binding is registered with the desktop (GNOME, KDE, XFCE, Cinnamon, or Hyprland when available). Default shortcut is Ctrl+Space."
}

fn daemon_alive() -> bool {
    send(&ClientRequest::Ping)
        .map(|r| r.ok)
        .unwrap_or(false)
}

fn format_last_completed(ts: Option<i64>) -> String {
    match ts {
        None | Some(0) => "—".to_string(),
        Some(v) => format!("{v} (Unix seconds)"),
    }
}

// --- UI helpers ----------------------------------------------------------------

fn status_line(text: &str) -> Label {
    let l = Label::new(Some(text));
    l.set_halign(Align::Start);
    l.set_xalign(0.0);
    l
}

fn section_label(title: &str) -> Label {
    let l = Label::new(None);
    l.set_markup(&format!("<b>{title}</b>"));
    l.set_halign(Align::Start);
    l.set_xalign(0.0);
    l
}

fn switch_row(title: &str, subtitle: Option<&str>, active: bool) -> (GtkBox, Label, Switch) {
    let row = GtkBox::new(Orientation::Horizontal, 12);
    let text = GtkBox::new(Orientation::Vertical, 2);
    let title_l = Label::new(Some(title));
    title_l.set_halign(Align::Start);
    title_l.set_xalign(0.0);
    text.pack_start(&title_l, false, false, 0);
    if let Some(sub) = subtitle {
        let sub_l = Label::new(Some(sub));
        sub_l.set_halign(Align::Start);
        sub_l.set_xalign(0.0);
        sub_l.style_context().add_class(gtk::STYLE_CLASS_DIM_LABEL);
        text.pack_start(&sub_l, false, false, 0);
    }
    row.pack_start(&text, true, true, 0);
    let sw = Switch::new();
    sw.set_active(active);
    sw.set_halign(Align::End);
    row.pack_start(&sw, false, false, 0);
    (row, title_l, sw)
}

fn clear_list_box(list: &ListBox) {
    while let Some(row) = list.row_at_index(0) {
        list.remove(&row);
    }
}

fn populate_path_list_with_remove<F: Fn(PathBuf) + 'static>(
    list: &ListBox,
    paths: &[PathBuf],
    on_remove: F,
) {
    let on_remove = Rc::new(on_remove);
    for path in paths {
        let row = ListBoxRow::new();
        let h = GtkBox::new(Orientation::Horizontal, 6);
        let label = Label::new(Some(&path.display().to_string()));
        label.set_hexpand(true);
        label.set_xalign(0.0);
        label.set_selectable(true);
        h.pack_start(&label, true, true, 0);
        let remove = Button::with_label("Remove");
        let path_cb = path.clone();
        let on_remove = Rc::clone(&on_remove);
        remove.connect_clicked(move |_| on_remove(path_cb.clone()));
        h.pack_start(&remove, false, false, 0);
        row.add(&h);
        list.add(&row);
    }
    list.show_all();
}

fn refresh_indexed_list_ui(
    list: &ListBox,
    dirs: &Rc<RefCell<Vec<PathBuf>>>,
    window: &Window,
) {
    clear_list_box(list);
    let paths = dirs.borrow().clone();
    let dirs_cell = Rc::clone(dirs);
    let list = list.clone();
    let window = window.clone();
    populate_path_list_with_remove(&list.clone(), &paths, move |path| {
        let mut d = dirs_cell.borrow_mut();
        if d.len() <= 1 && d.contains(&path) {
            drop(d);
            let confirm = MessageDialog::new(
                Some(&window),
                gtk::DialogFlags::MODAL,
                MessageType::Warning,
                gtk::ButtonsType::YesNo,
                "QuickFind will not index anything if you remove the last folder.\n\nRemove it anyway?",
            );
            confirm.connect_response({
                let dirs_cell = Rc::clone(&dirs_cell);
                let list = list.clone();
                let window = window.clone();
                let path = path.clone();
                move |dlg, response| {
                    if response == ResponseType::Yes {
                        dirs_cell.borrow_mut().retain(|p| p != &path);
                        refresh_indexed_list_ui(&list, &dirs_cell, &window);
                    }
                    dlg.close();
                }
            });
            confirm.show_all();
            return;
        }
        d.retain(|p| p != &path);
        drop(d);
        refresh_indexed_list_ui(&list, &dirs_cell, &window);
    });
}

fn refresh_excluded_list_ui(list: &ListBox, dirs: &Rc<RefCell<Vec<PathBuf>>>) {
    clear_list_box(list);
    let paths = dirs.borrow().clone();
    let dirs_cell = Rc::clone(dirs);
    let list = list.clone();
    populate_path_list_with_remove(&list.clone(), &paths, move |path| {
        dirs_cell.borrow_mut().retain(|p| p != &path);
        refresh_excluded_list_ui(&list, &dirs_cell);
    });
}

fn show_error<W: IsA<Window>>(parent: Option<&W>, title: &str, message: &str) {
    let dialog = MessageDialog::new(
        parent.map(|p| p.upcast_ref()),
        gtk::DialogFlags::MODAL,
        MessageType::Error,
        gtk::ButtonsType::Ok,
        &format!("{title}\n\n{message}"),
    );
    dialog.connect_response(|d, _| d.close());
    dialog.show_all();
}

fn pick_folder(parent: &Window, title: &str) -> Option<PathBuf> {
    let dialog = FileChooserDialog::new(
        Some(title),
        Some(parent),
        FileChooserAction::SelectFolder,
    );
    dialog.add_button("Cancel", ResponseType::Cancel);
    dialog.add_button("Open", ResponseType::Accept);
    let response = dialog.run();
    let result = if response == ResponseType::Accept {
        dialog.filename()
    } else {
        None
    };
    dialog.close();
    result
}

fn open_shortcut_dialog(
    parent: &Window,
    cfg: &Rc<RefCell<Config>>,
    shortcut_label: &Label,
    integration_label: &Label,
    daemon_command: &str,
    ui_command: &str,
) {
    let dialog = Dialog::new();
    dialog.set_title("Press a shortcut");
    dialog.set_transient_for(Some(parent));
    dialog.set_modal(true);
    dialog.set_default_size(360, 140);

    let content = dialog.content_area();
    let v = GtkBox::new(Orientation::Vertical, 8);
    v.set_margin_top(12);
    v.set_margin_bottom(12);
    v.set_margin_start(12);
    v.set_margin_end(12);
    let prompt = Label::new(Some(
        "Press the keys for the new shortcut.\nRequires Ctrl, Alt, or Super. Escape cancels.",
    ));
    prompt.set_line_wrap(true);
    prompt.set_xalign(0.0);
    v.pack_start(&prompt, false, false, 0);
    let conflict_l = Label::new(None);
    conflict_l.set_line_wrap(true);
    conflict_l.set_xalign(0.0);
    conflict_l.style_context().add_class(gtk::STYLE_CLASS_ERROR);
    v.pack_start(&conflict_l, false, false, 0);
    content.pack_start(&v, true, true, 0);

    dialog.add_button("Cancel", ResponseType::Cancel);

    let cfg = Rc::clone(cfg);
    let shortcut_label = shortcut_label.clone();
    let integration_label = integration_label.clone();
    let daemon_command = daemon_command.to_string();
    let ui_command = ui_command.to_string();
    let conflict_l = conflict_l.clone();

    dialog.connect_key_press_event(move |dlg, event: &EventKey| {
        let keyval = event.keyval();
        if is_modifier_key(keyval) {
            return gtk::glib::Propagation::Proceed;
        }
        if keyval == Escape {
            dlg.response(ResponseType::Cancel);
            return gtk::glib::Propagation::Stop;
        }
        if keyval == BackSpace {
            return gtk::glib::Propagation::Proceed;
        }
        let Some(accel) = accel_from_event(event) else {
            conflict_l.set_text("Use Ctrl, Alt, or Super with another key.");
            return gtk::glib::Propagation::Stop;
        };

        let previous = cfg.borrow().shortcut.clone();
        cfg.borrow_mut().shortcut = accel.clone();
        shortcut_label.set_text(&shortcut_human(&accel));

        let cfg_snapshot = cfg.borrow().clone();
        match persist_config(&cfg_snapshot, &daemon_command, &ui_command) {
            Ok(report) => {
                conflict_l.set_text("");
                update_integration_label(&integration_label, report.as_ref(), &[]);
                dlg.response(ResponseType::Accept);
            }
            Err((msg, conflicts)) => {
                cfg.borrow_mut().shortcut = previous;
                shortcut_label.set_text(&shortcut_human(&cfg.borrow().shortcut));
                if conflicts.is_empty() {
                    conflict_l.set_text(&msg);
                } else {
                    conflict_l.set_text(&format!(
                        "{}\n{}",
                        msg,
                        conflicts
                            .iter()
                            .map(|c| format!("• {c}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    ));
                }
                update_integration_label(&integration_label, None, &conflicts);
            }
        }
        gtk::glib::Propagation::Stop
    });

    dialog.connect_response(|d, _| d.close());
    dialog.show_all();
    dialog.present();
}

// --- shortcut formatting -------------------------------------------------------

fn shortcut_human(accel: &str) -> String {
    let mut rest = accel;
    let mut parts = Vec::new();
    while let Some(start) = rest.find('<') {
        if start > 0 {
            parts.push(capitalize_key_segment(&rest[..start]));
            rest = &rest[start..];
            continue;
        }
        let Some(end) = rest.find('>') else {
            break;
        };
        let token = &rest[1..end];
        let human = match token {
            "Control" => "Ctrl",
            "Alt" => "Alt",
            "Super" => "Super",
            "Shift" => "Shift",
            other => other,
        };
        parts.push(human.to_string());
        rest = &rest[end + 1..];
    }
    if !rest.is_empty() {
        parts.push(capitalize_key_segment(rest));
    }
    parts.join("+")
}

fn capitalize_key_segment(s: &str) -> String {
    if s.is_empty() {
        return String::new();
    }
    let lower = s.to_lowercase();
    if lower == "space" {
        return "Space".to_string();
    }
    let mut chars = lower.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => format!("{}{}", c.to_uppercase(), chars.as_str()),
    }
}

fn is_modifier_key(keyval: Key) -> bool {
    matches!(
        keyval,
        Control_L | Control_R | Shift_L | Shift_R | Alt_L | Alt_R | Super_L | Super_R | Meta_L
            | Meta_R | ISO_Level3_Shift | Hyper_L | Hyper_R
    )
}

fn has_required_modifier(state: ModifierType) -> bool {
    state.contains(ModifierType::CONTROL_MASK)
        || state.contains(ModifierType::MOD1_MASK)
        || state.contains(ModifierType::MOD4_MASK)
}

fn accel_from_event(event: &EventKey) -> Option<String> {
    if !has_required_modifier(event.state()) {
        return None;
    }
    let key_name = event.keyval().name()?;
    let mut accel = String::new();
    if event.state().contains(ModifierType::CONTROL_MASK) {
        accel.push_str("<Control>");
    }
    if event.state().contains(ModifierType::MOD1_MASK) {
        accel.push_str("<Alt>");
    }
    if event.state().contains(ModifierType::SHIFT_MASK) {
        accel.push_str("<Shift>");
    }
    if event.state().contains(ModifierType::MOD4_MASK) {
        accel.push_str("<Super>");
    }
    accel.push_str(&key_name);
    Some(accel)
}

// --- manual TOML (no toml crate in ui) -----------------------------------------

fn toml_quote(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
    )
}

fn config_to_toml(cfg: &Config) -> String {
    let mut out = String::new();
    out.push_str(&format!("include_hidden = {}\n", cfg.include_hidden));
    out.push_str(&format!("index_mounts = {}\n", cfg.index_mounts));
    out.push_str(&format!("content_search = {}\n", cfg.content_search));
    out.push_str(&format!("web_search = {}\n", cfg.web_search));
    out.push_str(&format!("show_recents = {}\n", cfg.show_recents));
    out.push_str(&format!("animations = {}\n", cfg.animations));
    out.push_str(&format!("dim_backdrop = {}\n", cfg.dim_backdrop));
    out.push_str(&format!("theme = {}\n", toml_quote(&cfg.theme)));
    out.push_str(&format!("shortcut = {}\n", toml_quote(&cfg.shortcut)));
    out.push_str(&format!("autostart = {}\n", cfg.autostart));
    out.push_str(&format!("max_results = {}\n", cfg.max_results));
    out.push_str(&format!("panel_top_percent = {}\n", cfg.panel_top_percent));
    out.push_str(&format!("panel_x_percent = {}\n", cfg.panel_x_percent));

    out.push_str("indexed_dirs = [");
    for (i, p) in cfg.indexed_dirs.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&toml_quote(&p.to_string_lossy()));
    }
    out.push_str("]\n");

    out.push_str("excluded_dirs = [");
    for (i, p) in cfg.excluded_dirs.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&toml_quote(&p.to_string_lossy()));
    }
    out.push_str("]\n");

    out.push_str("exclude_names = [");
    for (i, n) in cfg.exclude_names.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&toml_quote(n));
    }
    out.push_str("]\n");
    out
}
