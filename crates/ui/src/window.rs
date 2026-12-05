//! Spotlight-style search panel. The window is fullscreen and transparent so
//! the centered card can sit on the monitor under the pointer; Wayland clients
//! cannot position toplevels themselves.

use cairo::Operator;
use gdk::keys::constants::{Down, Escape, KP_Enter, Return, Right, Tab, Up};
use gdk::{EventButton, EventKey, ModifierType, WindowState};
use glib::{ControlFlow, Propagation};
use gtk::prelude::*;
use gtk::{
    Align, Button, Dialog, DialogFlags, Entry, EventBox, IconSize, Image, Label, ListBox,
    ListBoxRow, Menu, MenuItem, Orientation, PolicyType, ReliefStyle, ResponseType, ScrolledWindow,
    SelectionMode, ShadowType,
};
use quickfind_core::{
    activate_hit, load_config, reveal_path, save_config, send, ActivateEffect, ClientRequest, Hit,
};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

const PANEL_WIDTH: i32 = 560;
const BAR_HEIGHT: i32 = 52;
const LIST_MAX_HEIGHT: i32 = 520;
/// Fallback when config is missing: 16% from the top, horizontally centered.
const DEFAULT_TOP_RATIO: f64 = 0.16;
const DEFAULT_X_RATIO: f64 = 0.5;
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(30);
const CLICK_GRACE: Duration = Duration::from_millis(200);
const FOCUS_GRACE: Duration = Duration::from_millis(250);
const FADE_MS: f64 = 140.0;
thread_local! {
    /// GTK widgets are not `Send`. Worker threads deliver through
    /// `MainContext::invoke`, which requires a `Send` closure, and pick the
    /// UI back up on the main thread here.
    static ACTIVE: RefCell<Option<Rc<RefCell<Ui>>>> = RefCell::new(None);
}

struct Ui {
    window: gtk::ApplicationWindow,
    panel: EventBox,
    entry: Entry,
    list: ListBox,
    scrolled: ScrolledWindow,
    status: Label,
    error: Label,
    hits: Vec<Hit>,
    selected: usize,
    generation: u64,
    limit: u32,
    daemon_ready: bool,
    closing: bool,
    activating: bool,
    opened_at: Instant,
    /// True while a menu or dialog is up so focus loss does not dismiss the panel.
    modal_open: Rc<Cell<bool>>,
    modal_depth: Cell<u32>,
    animations: bool,
    /// Fraction of monitor height from the top edge (0.0–0.8).
    top_ratio: f64,
    /// Fraction of monitor width for the bar's horizontal center (0.0–1.0).
    x_ratio: f64,
    /// Last placed top-left (absolute for dialogs, margins for layer-shell).
    pos_x: Cell<i32>,
    pos_y: Cell<i32>,
    layer_shell: bool,
    dragging: Cell<bool>,
    drag_offset_x: Cell<i32>,
    drag_offset_y: Cell<i32>,
}

enum BusMsg {
    DaemonReady,
    DaemonFailed(String),
    Results { gen: u64, hits: Vec<Hit> },
    SearchFailed { gen: u64, message: String },
}

struct Appearance {
    dark: bool,
    animations: bool,
    dim_backdrop: bool,
    limit: u32,
    top_ratio: f64,
    x_ratio: f64,
}

pub fn run() {
    // Mutter ignores client-side window moves on Wayland. Prefer X11 on GNOME
    // so drag-to-reposition and saved panel placement actually apply.
    prefer_x11_on_gnome();
    let app = gtk::Application::new(
        Some("dev.quickfind.QuickFind"),
        gio::ApplicationFlags::FLAGS_NONE,
    );
    app.connect_activate(|app| {
        let open = app.windows();
        if !open.is_empty() {
            for window in &open {
                window.close();
            }
            app.quit();
            return;
        }
        present_search(app);
    });
    // Drop argv tokens such as `toggle` from GNOME shortcuts. Gio would
    // otherwise try to open them as files and skip activate.
    let exe = std::env::args()
        .next()
        .unwrap_or_else(|| "quickfind".to_string());
    std::process::exit(app.run_with_args(&[exe]).into());
}

fn present_search(app: &gtk::Application) {
    let appearance = appearance();
    let layer = layer_shell_supported();
    let ui = build_window(app, &appearance, layer);
    ACTIVE.with(|slot| *slot.borrow_mut() = Some(ui.clone()));

    {
        let guard = ui.borrow();
        install_css(&guard.window, appearance.dark, appearance.dim_backdrop && layer);
        setup_overlay_window(&guard.window, layer, appearance.x_ratio, appearance.top_ratio);
        if guard.animations {
            guard.panel.set_opacity(0.05);
        } else {
            guard.panel.set_opacity(1.0);
        }
    }

    let window = ui.borrow().window.clone();
    let entry = ui.borrow().entry.clone();
    let error = ui.borrow().error.clone();
    window.show_all();
    {
        let guard = ui.borrow();
        error.hide();
        guard.status.hide();
        guard.scrolled.hide();
    }
    window.present();
    place_panel(&ui);
    fit_bar_height(&ui.borrow());
    entry.grab_focus();
    let entry_later = entry.clone();
    let ui_place = ui.clone();
    glib::idle_add_local(move || {
        place_panel(&ui_place);
        entry_later.grab_focus();
        ControlFlow::Break
    });

    if ui.borrow().animations {
        fade_in(ui.borrow().panel.clone());
    }

    ui.borrow_mut().opened_at = Instant::now();
    bootstrap_daemon();
}

fn build_window(
    app: &gtk::Application,
    appearance: &Appearance,
    layer_shell: bool,
) -> Rc<RefCell<Ui>> {
    let window = gtk::ApplicationWindow::new(app);
    window.set_title("QuickFind");
    window.set_decorated(false);
    window.set_app_paintable(true);
    window.set_skip_taskbar_hint(true);
    window.set_skip_pager_hint(true);
    window.set_keep_above(true);
    window.set_accept_focus(true);
    // Non-resizable locks max height on Wayland, which clips growing results.
    // Compact mode stays user-fixed width via size request; height follows content.
    window.set_resizable(!layer_shell);
    window.set_default(None::<&gtk::Widget>);
    window.add_events(
        gdk::EventMask::BUTTON_PRESS_MASK
            | gdk::EventMask::BUTTON_RELEASE_MASK
            | gdk::EventMask::BUTTON_MOTION_MASK
            | gdk::EventMask::POINTER_MOTION_MASK,
    );

    let panel = EventBox::new();
    panel.set_size_request(PANEL_WIDTH, BAR_HEIGHT);
    panel.set_halign(Align::Center);
    panel.set_valign(Align::Center);
    panel.set_can_focus(false);
    panel.set_visible_window(true);
    panel.style_context().add_class("panel");

    // Placeholder backdrop used only for the layer-shell path.
    let backdrop = EventBox::new();
    backdrop.set_can_focus(false);
    backdrop.set_visible_window(true);
    backdrop.style_context().add_class("backdrop");

    let inner = gtk::Box::new(Orientation::Vertical, 0);
    inner.set_hexpand(true);
    panel.add(&inner);

    let entry_row = gtk::Box::new(Orientation::Horizontal, 6);
    entry_row.set_margin_start(4);
    entry_row.set_margin_end(6);
    entry_row.set_margin_top(0);
    entry_row.set_margin_bottom(0);
    entry_row.set_size_request(-1, BAR_HEIGHT - 8);

    let grip = EventBox::new();
    grip.set_can_focus(false);
    grip.set_visible_window(true);
    grip.set_tooltip_text(Some("Drag to move"));
    grip.style_context().add_class("grip");
    grip.add_events(
        gdk::EventMask::BUTTON_PRESS_MASK
            | gdk::EventMask::BUTTON_RELEASE_MASK
            | gdk::EventMask::BUTTON_MOTION_MASK
            | gdk::EventMask::POINTER_MOTION_MASK,
    );
    let grip_icon = Image::from_icon_name(Some(grip_icon_name()), IconSize::Button);
    grip_icon.set_sensitive(false);
    grip.add(&grip_icon);
    grip.set_valign(Align::Center);
    grip.set_margin_start(4);
    grip.set_size_request(28, BAR_HEIGHT - 12);

    let entry = Entry::new();
    entry.set_hexpand(true);
    entry.set_has_frame(false);
    entry.set_placeholder_text(Some(""));
    entry.set_can_focus(true);

    let settings = Button::from_icon_name(Some(settings_icon_name()), IconSize::Button);
    settings.set_relief(ReliefStyle::None);
    settings.set_valign(Align::Center);
    settings.set_can_default(false);
    settings.set_tooltip_text(Some("Settings"));
    settings.style_context().add_class("settings");

    entry_row.pack_start(&grip, false, false, 0);
    entry_row.pack_start(&entry, true, true, 0);
    entry_row.pack_end(&settings, false, false, 0);

    let status = Label::new(None);
    status.set_halign(Align::Start);
    status.set_xalign(0.0);
    status.set_margin_start(14);
    status.set_margin_end(14);
    status.set_margin_top(2);
    status.set_margin_bottom(4);
    status.set_ellipsize(pango::EllipsizeMode::End);
    status.style_context().add_class("status");
    status.set_no_show_all(true);

    let scrolled = ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
    scrolled.set_policy(PolicyType::Never, PolicyType::Automatic);
    scrolled.set_propagate_natural_height(true);
    scrolled.set_max_content_height(LIST_MAX_HEIGHT);
    scrolled.set_min_content_height(0);
    scrolled.set_shadow_type(ShadowType::None);
    scrolled.set_overlay_scrolling(true);
    scrolled.set_hexpand(true);
    scrolled.set_can_focus(false);
    scrolled.set_no_show_all(true);

    let list = ListBox::new();
    list.set_selection_mode(SelectionMode::Single);
    list.set_can_focus(false);
    list.set_activate_on_single_click(false);
    scrolled.add(&list);

    let error = Label::new(None);
    error.set_halign(Align::Start);
    error.set_xalign(0.0);
    error.set_line_wrap(true);
    error.set_line_wrap_mode(pango::WrapMode::WordChar);
    error.set_max_width_chars(64);
    error.set_margin_start(14);
    error.set_margin_end(14);
    error.set_margin_top(4);
    error.style_context().add_class("error");
    error.set_no_show_all(true);

    inner.pack_start(&entry_row, false, false, 0);
    inner.pack_start(&status, false, false, 0);
    inner.pack_start(&scrolled, false, false, 0);
    inner.pack_start(&error, false, false, 0);

    if layer_shell {
        // Anchored by margins from place_panel; keep the card top-left aligned.
        panel.set_halign(Align::Start);
        panel.set_valign(Align::Start);
        let wrap = gtk::Box::new(Orientation::Vertical, 0);
        wrap.set_halign(Align::Fill);
        wrap.pack_start(&panel, false, false, 0);
        window.add(&wrap);
        let _ = &backdrop;
    } else {
        // GNOME Wayland: compact floating bar only (no fullscreen plate).
        panel.set_halign(Align::Fill);
        panel.set_valign(Align::Fill);
        window.add(&panel);
        window.set_default_size(PANEL_WIDTH, BAR_HEIGHT);
        window.set_size_request(PANEL_WIDTH, BAR_HEIGHT);
        let _ = &backdrop;
    }

    let ui = Rc::new(RefCell::new(Ui {
        window: window.clone(),
        panel: panel.clone(),
        entry: entry.clone(),
        list: list.clone(),
        scrolled: scrolled.clone(),
        status: status.clone(),
        error: error.clone(),
        hits: Vec::new(),
        selected: 0,
        generation: 0,
        limit: appearance.limit,
        daemon_ready: false,
        closing: false,
        activating: false,
        opened_at: Instant::now(),
        modal_open: Rc::new(Cell::new(false)),
        modal_depth: Cell::new(0),
        animations: appearance.animations,
        top_ratio: appearance.top_ratio,
        x_ratio: appearance.x_ratio,
        pos_x: Cell::new(0),
        pos_y: Cell::new(0),
        layer_shell,
        dragging: Cell::new(false),
        drag_offset_x: Cell::new(0),
        drag_offset_y: Cell::new(0),
    }));

    wire_window(&ui, &window, &backdrop, &panel);
    wire_drag(&ui, &grip);
    wire_keys(&ui, &window, &entry);
    wire_settings(&ui, &settings);
    wire_typing(&ui, &entry);

    let app_for_destroy = app.clone();
    window.connect_destroy(move |_| {
        ACTIVE.with(|slot| slot.borrow_mut().take());
        app_for_destroy.quit();
    });

    ui
}

fn wire_window(ui: &Rc<RefCell<Ui>>, window: &gtk::ApplicationWindow, backdrop: &EventBox, panel: &EventBox) {
    let ui_click = ui.clone();
    window.connect_button_press_event(move |window, event| {
        if outside_panel_click(&ui_click, window, event) {
            request_close(&ui_click);
            Propagation::Stop
        } else {
            Propagation::Proceed
        }
    });

    let ui_backdrop = ui.clone();
    backdrop.connect_button_press_event(move |_, _| {
        if dismiss_allowed(&ui_backdrop) {
            request_close(&ui_backdrop);
            Propagation::Stop
        } else {
            Propagation::Proceed
        }
    });

    // Padding of the card has no child window. Swallow it so it does not fall through.
    panel.connect_button_press_event(|_, _| Propagation::Stop);

    let ui_state = ui.clone();
    window.connect_window_state_event(move |_, event| {
        let changed = event.changed_mask();
        let state = event.new_window_state();
        if changed.contains(WindowState::FOCUSED) && !state.contains(WindowState::FOCUSED) {
            lost_focus(&ui_state);
        }
        Propagation::Proceed
    });

    let ui_focus = ui.clone();
    window.connect_focus_out_event(move |_, _| {
        lost_focus(&ui_focus);
        Propagation::Proceed
    });
}

fn wire_keys(ui: &Rc<RefCell<Ui>>, window: &gtk::ApplicationWindow, entry: &Entry) {
    let ui_entry = ui.clone();
    entry.connect_key_press_event(move |_, event| on_key(&ui_entry, event));
    // GtkEntry fires `activate` on Enter; key-press alone is not enough on GNOME.
    let ui_activate = ui.clone();
    entry.connect_activate(move |_| {
        activate_selected(&ui_activate);
    });
    let ui_window = ui.clone();
    window.connect_key_press_event(move |_, event| on_key(&ui_window, event));
}

fn wire_settings(ui: &Rc<RefCell<Ui>>, settings: &Button) {
    let ui = ui.clone();
    settings.connect_clicked(move |_| open_settings(&ui));
}

fn wire_drag(ui: &Rc<RefCell<Ui>>, grip: &EventBox) {
    let ui_press = ui.clone();
    grip.connect_button_press_event(move |grip, event| {
        if event.button() != 1 {
            return Propagation::Proceed;
        }
        let guard = ui_press.borrow();
        let (root_x, root_y) = event.root();
        guard
            .drag_offset_x
            .set(root_x as i32 - guard.pos_x.get());
        guard
            .drag_offset_y
            .set(root_y as i32 - guard.pos_y.get());
        guard.dragging.set(true);
        let display = grip.display();
        if let (Some(gdk_window), Some(seat)) = (grip.window(), display.default_seat()) {
            let cursor = gdk::Cursor::from_name(&display, "grabbing")
                .or_else(|| gdk::Cursor::from_name(&display, "move"))
                .or_else(|| gdk::Cursor::for_display(&display, gdk::CursorType::Fleur));
            let _ = seat.grab(
                &gdk_window,
                gdk::SeatCapabilities::POINTER,
                false,
                cursor.as_ref(),
                Some(event),
                None::<&mut dyn FnMut(&gdk::Seat, &gdk::Window)>,
            );
        }
        Propagation::Stop
    });

    let ui_motion = ui.clone();
    grip.connect_motion_notify_event(move |_, event| {
        if !ui_motion.borrow().dragging.get() {
            return Propagation::Proceed;
        }
        let (root_x, root_y) = event.root();
        drag_to(&ui_motion, root_x as i32, root_y as i32);
        Propagation::Stop
    });

    let ui_release = ui.clone();
    grip.connect_button_release_event(move |_, event| {
        if event.button() != 1 || !ui_release.borrow().dragging.get() {
            return Propagation::Proceed;
        }
        let (root_x, root_y) = event.root();
        drag_to(&ui_release, root_x as i32, root_y as i32);
        end_drag(&ui_release);
        Propagation::Stop
    });

    // Keep receiving motion/release after the pointer leaves the grip.
    let ui_win = ui.clone();
    ui.borrow().window.connect_motion_notify_event(move |_, event| {
        if !ui_win.borrow().dragging.get() {
            return Propagation::Proceed;
        }
        let (root_x, root_y) = event.root();
        drag_to(&ui_win, root_x as i32, root_y as i32);
        Propagation::Stop
    });
    let ui_win_up = ui.clone();
    ui.borrow()
        .window
        .connect_button_release_event(move |_, event| {
            if event.button() != 1 || !ui_win_up.borrow().dragging.get() {
                return Propagation::Proceed;
            }
            let (root_x, root_y) = event.root();
            drag_to(&ui_win_up, root_x as i32, root_y as i32);
            end_drag(&ui_win_up);
            Propagation::Stop
        });
}

fn drag_to(ui: &Rc<RefCell<Ui>>, root_x: i32, root_y: i32) {
    let (window, layer, ox, oy) = {
        let guard = ui.borrow();
        (
            guard.window.clone(),
            guard.layer_shell,
            guard.drag_offset_x.get(),
            guard.drag_offset_y.get(),
        )
    };
    let x = root_x - ox;
    let y = root_y - oy;
    let (cx, cy) = clamp_to_monitor(&window, x, y);
    apply_panel_origin(ui, cx, cy, layer);
}

fn end_drag(ui: &Rc<RefCell<Ui>>) {
    {
        let guard = ui.borrow();
        guard.dragging.set(false);
        if let Some(display) = gdk::Display::default() {
            if let Some(seat) = display.default_seat() {
                seat.ungrab();
            }
        }
        let (x_ratio, top_ratio) = ratios_from_origin(
            &guard.window,
            guard.pos_x.get(),
            guard.pos_y.get(),
            guard.layer_shell,
        );
        drop(guard);
        let mut guard = ui.borrow_mut();
        guard.x_ratio = x_ratio;
        guard.top_ratio = top_ratio;
    }
    persist_panel_position(ui);
}

fn persist_panel_position(ui: &Rc<RefCell<Ui>>) {
    let (x_ratio, top_ratio) = {
        let guard = ui.borrow();
        (guard.x_ratio, guard.top_ratio)
    };
    let Ok(mut cfg) = load_config() else {
        return;
    };
    cfg.panel_x_percent = (x_ratio * 100.0).round().clamp(0.0, 100.0) as u8;
    cfg.panel_top_percent = (top_ratio * 100.0).round().clamp(0.0, 80.0) as u8;
    let _ = save_config(&cfg);
}

fn wire_typing(ui: &Rc<RefCell<Ui>>, entry: &Entry) {
    let ui = ui.clone();
    entry.connect_changed(move |_| schedule_search(&ui));
}

fn on_key(ui: &Rc<RefCell<Ui>>, event: &EventKey) -> Propagation {
    let key = event.keyval();
    let ctrl = event.state().contains(ModifierType::CONTROL_MASK);
    if key == Escape {
        request_close(ui);
        return Propagation::Stop;
    }
    if key == Up {
        move_selection(ui, -1);
        return Propagation::Stop;
    }
    if key == Down {
        move_selection(ui, 1);
        return Propagation::Stop;
    }
    if key == Return || key == KP_Enter {
        if ctrl {
            reveal_selected(ui);
        } else {
            activate_selected(ui);
        }
        return Propagation::Stop;
    }
    if key == Tab || key == Right {
        let into_dir = {
            let guard = ui.borrow();
            guard
                .hits
                .get(guard.selected)
                .is_some_and(|hit| hit.is_dir && !hit.path.is_empty())
        };
        if into_dir {
            enter_selected_directory(ui);
            return Propagation::Stop;
        }
    }
    Propagation::Proceed
}

fn schedule_search(ui: &Rc<RefCell<Ui>>) {
    let gen = {
        let mut guard = ui.borrow_mut();
        guard.generation = guard.generation.wrapping_add(1);
        guard.error.hide();
        guard.generation
    };
    let ui = ui.clone();
    glib::timeout_add_local(SEARCH_DEBOUNCE, move || {
        let go = {
            let guard = ui.borrow();
            !guard.closing && guard.daemon_ready && guard.generation == gen
        };
        if go {
            start_search(&ui, gen);
        }
        ControlFlow::Break
    });
}

fn start_search(ui: &Rc<RefCell<Ui>>, gen: u64) {
    let (query, limit) = {
        let guard = ui.borrow();
        if guard.closing || !guard.daemon_ready || guard.generation != gen {
            return;
        }
        (guard.entry.text().to_string(), guard.limit)
    };
    std::thread::spawn(move || {
        let msg = match send(&ClientRequest::Search { query, limit }) {
            Ok(resp) if resp.ok => BusMsg::Results {
                gen,
                hits: resp.results,
            },
            Ok(resp) => BusMsg::SearchFailed {
                gen,
                message: if resp.error.is_empty() {
                    "Search failed".to_string()
                } else {
                    resp.error
                },
            },
            Err(err) => BusMsg::SearchFailed {
                gen,
                message: err.to_string(),
            },
        };
        deliver(msg);
    });
}

fn bootstrap_daemon() {
    std::thread::spawn(|| {
        if ping().is_ok() {
            deliver(BusMsg::DaemonReady);
            return;
        }
        let spawned = spawn_daemon();
        let mut last = match &spawned {
            Ok(()) => "Search is not available".to_string(),
            Err(err) => err.clone(),
        };
        for delay in [50_u64, 100, 200, 400] {
            std::thread::sleep(Duration::from_millis(delay));
            match ping() {
                Ok(()) => {
                    deliver(BusMsg::DaemonReady);
                    return;
                }
                Err(err) => {
                    if spawned.is_ok() {
                        last = err;
                    }
                }
            }
        }
        deliver(BusMsg::DaemonFailed(last));
    });
}

fn deliver(msg: BusMsg) {
    glib::MainContext::default().invoke(move || {
        ACTIVE.with(|slot| {
            let Some(ui) = slot.borrow().clone() else {
                return;
            };
            if ui.borrow().closing {
                return;
            }
            match msg {
                BusMsg::DaemonReady => on_daemon_ready(&ui),
                BusMsg::DaemonFailed(message) => {
                    ui.borrow_mut().daemon_ready = false;
                    show_error(&ui.borrow(), &message);
                }
                BusMsg::Results { gen, hits } => {
                    if ui.borrow().generation != gen || !ui.borrow().daemon_ready {
                        return;
                    }
                    apply_hits(&ui, hits);
                }
                BusMsg::SearchFailed { gen, message } => {
                    let guard = ui.borrow();
                    if guard.generation != gen || !guard.daemon_ready {
                        return;
                    }
                    drop(guard);
                    show_error(&ui.borrow(), &message);
                }
            }
        });
    });
}

fn on_daemon_ready(ui: &Rc<RefCell<Ui>>) {
    let gen = {
        let mut guard = ui.borrow_mut();
        guard.daemon_ready = true;
        guard.generation = guard.generation.wrapping_add(1);
        guard.generation
    };
    start_search(ui, gen);
}

fn apply_hits(ui: &Rc<RefCell<Ui>>, hits: Vec<Hit>) {
    {
        let mut guard = ui.borrow_mut();
        let query_empty = guard.entry.text().trim().is_empty();
        let empty = hits.is_empty();
        guard.hits = hits;
        guard.selected = 0;
        guard.error.hide();
        if empty && !query_empty {
            guard.status.set_text("No results");
            guard.status.show();
        } else {
            guard.status.hide();
        }
    }
    rebuild_results(ui);
}

fn rebuild_results(ui: &Rc<RefCell<Ui>>) {
    let (hits, query, list) = {
        let guard = ui.borrow();
        (
            guard.hits.clone(),
            guard.entry.text().to_string(),
            guard.list.clone(),
        )
    };
    for child in list.children() {
        list.remove(&child);
    }
    for (index, hit) in hits.iter().enumerate() {
        list.add(&result_row(ui, index, hit, &query));
    }
    list.show_all();
    {
        let guard = ui.borrow();
        if guard.hits.is_empty() {
            guard.scrolled.hide();
        } else {
            guard.scrolled.show();
            mark_selected(&guard);
        }
    }
    fit_window_to_content(ui);
}

fn result_row(ui: &Rc<RefCell<Ui>>, index: usize, hit: &Hit, query: &str) -> ListBoxRow {
    let row = ListBoxRow::new();
    row.set_can_focus(false);
    row.set_widget_name("result");

    let hbox = gtk::Box::new(Orientation::Horizontal, 10);
    let icon = icon_widget(hit);
    icon.set_valign(Align::Center);

    let text = gtk::Box::new(Orientation::Vertical, 1);
    text.set_hexpand(true);
    text.set_valign(Align::Center);

    let title = Label::new(None);
    title.set_markup(&highlight_title(&hit.title, query));
    title.set_halign(Align::Start);
    title.set_xalign(0.0);
    title.set_hexpand(true);
    title.set_ellipsize(pango::EllipsizeMode::End);
    title.set_single_line_mode(true);
    text.pack_start(&title, false, false, 0);

    if !hit.subtitle.is_empty() {
        let subtitle = Label::new(Some(&hit.subtitle));
        subtitle.set_halign(Align::Start);
        subtitle.set_xalign(0.0);
        subtitle.set_hexpand(true);
        subtitle.set_ellipsize(pango::EllipsizeMode::End);
        subtitle.set_single_line_mode(true);
        subtitle.style_context().add_class("subtitle");
        text.pack_start(&subtitle, false, false, 0);
    }

    let kind = Label::new(Some(type_label(hit)));
    kind.set_halign(Align::End);
    kind.set_valign(Align::Center);
    kind.set_margin_start(8);
    kind.style_context().add_class("kind");

    hbox.pack_start(&icon, false, false, 0);
    hbox.pack_start(&text, true, true, 0);
    hbox.pack_end(&kind, false, false, 0);
    row.add(&hbox);

    let ui_click = ui.clone();
    row.connect_button_press_event(move |_, event| {
        if event.button() == 3 {
            select_only(&ui_click, index);
            if let Some(hit) = ui_click.borrow().hits.get(index).cloned() {
                popup_menu(&ui_click, hit, event);
            }
            Propagation::Stop
        } else if event.button() == 1 {
            select_only(&ui_click, index);
            activate_selected(&ui_click);
            Propagation::Stop
        } else {
            Propagation::Proceed
        }
    });
    row
}

fn activate_selected(ui: &Rc<RefCell<Ui>>) {
    let (hit, query) = {
        let mut guard = ui.borrow_mut();
        if guard.activating || guard.closing {
            return;
        }
        if guard.hits.is_empty() {
            return;
        }
        if guard.selected >= guard.hits.len() {
            guard.selected = 0;
        }
        let hit = guard.hits[guard.selected].clone();
        guard.activating = true;
        (hit, guard.entry.text().to_string())
    };
    match activate_hit(&hit) {
        Ok(ActivateEffect::Close) => {
            if hit.kind == "file" || hit.kind == "app" {
                let _ = send(&ClientRequest::RecordUse {
                    kind: hit.kind,
                    key: hit.id,
                    query,
                });
            }
            request_close(ui);
        }
        Ok(ActivateEffect::OpenSettings) => open_settings(ui),
        Ok(ActivateEffect::Stay(message)) => {
            ui.borrow_mut().activating = false;
            show_error(&ui.borrow(), &message);
        }
        Ok(ActivateEffect::SetQuery(query)) => {
            ui.borrow_mut().activating = false;
            let entry = ui.borrow().entry.clone();
            entry.set_text(&query);
            entry.set_position(-1);
            entry.select_region(0, 0);
            entry.grab_focus();
        }
        Err(err) => {
            ui.borrow_mut().activating = false;
            show_error(&ui.borrow(), &err.to_string());
        }
    }
}

fn reveal_selected(ui: &Rc<RefCell<Ui>>) {
    let hit = {
        let guard = ui.borrow();
        guard.hits.get(guard.selected).cloned()
    };
    let Some(hit) = hit else {
        return;
    };
    if hit.kind != "file" {
        show_error(&ui.borrow(), "Nothing to reveal");
        return;
    }
    reveal_hit(ui, &hit);
}

fn reveal_hit(ui: &Rc<RefCell<Ui>>, hit: &Hit) {
    if hit.path.is_empty() {
        show_error(&ui.borrow(), "Nothing to reveal");
        return;
    }
    match reveal_path(Path::new(&hit.path)) {
        Ok(()) => request_close(ui),
        Err(err) => show_error(&ui.borrow(), &err.to_string()),
    }
}

fn enter_selected_directory(ui: &Rc<RefCell<Ui>>) {
    let path = {
        let guard = ui.borrow();
        let Some(hit) = guard.hits.get(guard.selected) else {
            return;
        };
        if !hit.is_dir || hit.path.is_empty() {
            return;
        }
        let mut path = hit.path.clone();
        if !path.ends_with('/') {
            path.push('/');
        }
        path
    };
    let entry = ui.borrow().entry.clone();
    entry.set_text(&path);
    entry.set_position(-1);
    entry.select_region(0, 0);
    entry.grab_focus();
}

fn open_settings(ui: &Rc<RefCell<Ui>>) {
    match spawn_settings() {
        Ok(()) => request_close(ui),
        Err(err) => {
            ui.borrow_mut().activating = false;
            show_error(&ui.borrow(), &err);
        }
    }
}

fn popup_menu(ui: &Rc<RefCell<Ui>>, hit: Hit, event: &EventButton) {
    push_modal(&ui.borrow());
    let menu = Menu::new();
    menu.set_attach_widget(Some(&ui.borrow().window));

    match hit.kind.as_str() {
        "app" => {
            let ui_open = ui.clone();
            add_menu_item(&menu, "Launch", move || activate_selected(&ui_open));
            let command = hit.path.clone();
            let ui_copy = ui.clone();
            add_menu_item(&menu, "Copy command", move || copy_text(&ui_copy, &command));
        }
        "calc" => {
            let result = if hit.path.is_empty() {
                hit.title.clone()
            } else {
                hit.path.clone()
            };
            let ui_copy = ui.clone();
            add_menu_item(&menu, "Copy result", move || copy_text(&ui_copy, &result));
        }
        "web" => {
            let ui_open = ui.clone();
            add_menu_item(&menu, "Open", move || activate_selected(&ui_open));
            let url = hit.path.clone();
            let ui_copy = ui.clone();
            add_menu_item(&menu, "Copy link", move || copy_text(&ui_copy, &url));
        }
        "action" => {
            let ui_open = ui.clone();
            add_menu_item(&menu, "Open", move || activate_selected(&ui_open));
        }
        _ => {
            let ui_open = ui.clone();
            add_menu_item(&menu, "Open", move || activate_selected(&ui_open));
            let revealed = hit.clone();
            let ui_reveal = ui.clone();
            add_menu_item(&menu, "Open containing folder", move || {
                reveal_hit(&ui_reveal, &revealed);
            });
            let path = hit.path.clone();
            let ui_copy = ui.clone();
            add_menu_item(&menu, "Copy path", move || copy_text(&ui_copy, &path));
            let shown = hit.clone();
            let ui_props = ui.clone();
            add_menu_item(&menu, "Properties", move || show_properties(&ui_props, &shown));
        }
    }

    let ui_menu = ui.clone();
    menu.connect_deactivate(move |_| pop_modal(&ui_menu.borrow()));
    menu.show_all();
    menu.popup_at_pointer(Some(event));
}

fn add_menu_item(menu: &Menu, label: &str, on_activate: impl Fn() + 'static) {
    let item = MenuItem::with_label(label);
    item.connect_activate(move |_| on_activate());
    menu.append(&item);
}

fn show_properties(ui: &Rc<RefCell<Ui>>, hit: &Hit) {
    push_modal(&ui.borrow());
    let window = ui.borrow().window.clone();
    window.set_keep_above(false);
    let dialog = Dialog::with_buttons(
        Some("Properties"),
        Some(&window),
        DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT,
        &[("Close", ResponseType::Close)],
    );
    dialog.set_default_size(460, 220);
    dialog.set_default_response(ResponseType::Close);

    let grid = gtk::Grid::new();
    grid.set_column_spacing(16);
    grid.set_row_spacing(8);
    grid.set_margin_start(16);
    grid.set_margin_end(16);
    grid.set_margin_top(12);
    grid.set_margin_bottom(8);
    add_property(&grid, 0, "Name", &hit.title);
    add_property(&grid, 1, "Path", &hit.path);
    add_property(&grid, 2, "Kind", &display_kind(&hit.kind));
    add_property(&grid, 3, "Subtitle", &hit.subtitle);

    let area = dialog.content_area();
    area.pack_start(&grid, true, true, 0);
    dialog.show_all();
    let _response = dialog.run();
    dialog.close();
    pop_modal(&ui.borrow());
}

fn add_property(grid: &gtk::Grid, row: i32, key: &str, value: &str) {
    let key_label = Label::new(Some(key));
    key_label.set_halign(Align::End);
    key_label.set_valign(Align::Start);
    key_label.style_context().add_class("subtitle");

    let shown = if value.is_empty() { "—" } else { value };
    let value_label = Label::new(Some(shown));
    value_label.set_halign(Align::Start);
    value_label.set_valign(Align::Start);
    value_label.set_xalign(0.0);
    value_label.set_selectable(true);
    value_label.set_line_wrap(true);
    value_label.set_line_wrap_mode(pango::WrapMode::WordChar);
    value_label.set_max_width_chars(48);
    value_label.set_hexpand(true);
    grid.attach(&key_label, 0, row, 1, 1);
    grid.attach(&value_label, 1, row, 1, 1);
}

fn copy_text(ui: &Rc<RefCell<Ui>>, text: &str) {
    if text.is_empty() {
        show_error(&ui.borrow(), "Nothing to copy");
        return;
    }
    gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(text);
    let _ = spawn_detached(Path::new("/usr/bin/wl-copy"), &[text]);
    ui.borrow().error.hide();
}

fn select_only(ui: &Rc<RefCell<Ui>>, index: usize) {
    let mut guard = ui.borrow_mut();
    if index >= guard.hits.len() {
        return;
    }
    guard.selected = index;
    mark_selected(&guard);
}

fn move_selection(ui: &Rc<RefCell<Ui>>, delta: i32) {
    let mut guard = ui.borrow_mut();
    if guard.hits.is_empty() {
        return;
    }
    let last = guard.hits.len() - 1;
    if delta < 0 {
        guard.selected = guard.selected.saturating_sub(delta.unsigned_abs() as usize);
    } else {
        guard.selected = (guard.selected + delta as usize).min(last);
    }
    mark_selected(&guard);
}

fn mark_selected(ui: &Ui) {
    if ui.hits.is_empty() {
        ui.list.unselect_all();
        return;
    }
    let selected = ui.selected.min(ui.hits.len() - 1);
    let rows = ui.hits.len() as i32;
    for index in 0..rows {
        let Some(row) = ui.list.row_at_index(index) else {
            continue;
        };
        if index as usize == selected {
            row.style_context().add_class("selected");
            row.set_widget_name("selected");
            ui.list.select_row(Some(&row));
            scroll_row_into_view(&ui.scrolled, &row);
        } else {
            row.style_context().remove_class("selected");
            row.set_widget_name("result");
        }
    }
}

fn scroll_row_into_view(scrolled: &ScrolledWindow, row: &ListBoxRow) {
    let adj = scrolled.vadjustment();
    let alloc = row.allocation();
    let y = alloc.y() as f64;
    let bottom = y + alloc.height() as f64;
    let page = adj.page_size();
    let value = adj.value();
    if page <= 1.0 {
        return;
    }
    if y < value {
        adj.set_value(y);
    } else if bottom > value + page {
        adj.set_value((bottom - page).max(0.0));
    }
}

fn outside_panel_click(ui: &Rc<RefCell<Ui>>, window: &gtk::ApplicationWindow, event: &EventButton) -> bool {
    if !dismiss_allowed(ui) {
        return false;
    }
    let guard = ui.borrow();
    !pointer_inside(&guard.panel, window, event.position())
}

fn dismiss_allowed(ui: &Rc<RefCell<Ui>>) -> bool {
    let guard = ui.borrow();
    !guard.closing
        && !guard.modal_open.get()
        && guard.opened_at.elapsed() >= CLICK_GRACE
}

fn lost_focus(ui: &Rc<RefCell<Ui>>) {
    let close = {
        let guard = ui.borrow();
        !guard.closing && !guard.modal_open.get() && guard.opened_at.elapsed() >= FOCUS_GRACE
    };
    if close {
        request_close(ui);
    }
}

fn pointer_inside(panel: &impl IsA<gtk::Widget>, window: &impl IsA<gtk::Widget>, at: (f64, f64)) -> bool {
    let Some((origin_x, origin_y)) = panel.translate_coordinates(window, 0, 0) else {
        return true;
    };
    let alloc = panel.allocation();
    if alloc.width() <= 0 || alloc.height() <= 0 {
        return true;
    }
    let x = at.0.round() as i32;
    let y = at.1.round() as i32;
    x >= origin_x && y >= origin_y && x < origin_x + alloc.width() && y < origin_y + alloc.height()
}

fn request_close(ui: &Rc<RefCell<Ui>>) {
    let window = {
        let mut guard = ui.borrow_mut();
        if guard.closing {
            return;
        }
        guard.closing = true;
        guard.window.clone()
    };
    window.close();
}

fn push_modal(ui: &Ui) {
    let depth = ui.modal_depth.get().saturating_add(1);
    ui.modal_depth.set(depth);
    ui.modal_open.set(true);
    ui.window.set_keep_above(false);
}

fn pop_modal(ui: &Ui) {
    let depth = ui.modal_depth.get().saturating_sub(1);
    ui.modal_depth.set(depth);
    let open = depth > 0;
    ui.modal_open.set(open);
    if !open && !ui.closing {
        ui.window.set_keep_above(true);
    }
}

fn show_error(ui: &Ui, message: &str) {
    ui.status.hide();
    ui.error.set_text(message);
    ui.error.show();
}

fn fit_bar_height(ui: &Ui) {
    ui.window.resize(PANEL_WIDTH, BAR_HEIGHT);
    ui.window.set_size_request(PANEL_WIDTH, BAR_HEIGHT);
}

fn fit_window_to_content(ui: &Rc<RefCell<Ui>>) {
    let (window, panel, has_hits) = {
        let guard = ui.borrow();
        (
            guard.window.clone(),
            guard.panel.clone(),
            !guard.hits.is_empty() || guard.error.is_visible(),
        )
    };
    if !has_hits {
        let guard = ui.borrow();
        guard.status.hide();
        guard.scrolled.hide();
    }
    // Let GTK compute the natural height of the bar + result rows.
    let nat = panel.preferred_height().1.max(BAR_HEIGHT);
    let height = if has_hits {
        nat.min(BAR_HEIGHT + LIST_MAX_HEIGHT + 28).max(BAR_HEIGHT)
    } else {
        BAR_HEIGHT
    };
    window.set_size_request(PANEL_WIDTH, BAR_HEIGHT);
    window.resize(PANEL_WIDTH, height);
    place_panel(ui);
}

fn place_panel(ui: &Rc<RefCell<Ui>>) {
    let (window, x_ratio, top_ratio, layer) = {
        let guard = ui.borrow();
        (
            guard.window.clone(),
            guard.x_ratio,
            guard.top_ratio,
            guard.layer_shell,
        )
    };
    let display = window.display();
    let monitor = window
        .window()
        .and_then(|gdk_window| display.monitor_at_window(&gdk_window))
        .or_else(|| display.primary_monitor())
        .or_else(|| display.monitor(0));
    let Some(monitor) = monitor else {
        return;
    };
    let geo = monitor.geometry();
    let x_ratio = x_ratio.clamp(0.0, 1.0);
    let y_ratio = top_ratio.clamp(0.0, 0.8);
    let center_x = geo.x() as f64 + geo.width() as f64 * x_ratio;
    let x = (center_x - PANEL_WIDTH as f64 / 2.0).round() as i32;
    let y = geo.y() + ((geo.height() as f64) * y_ratio).round() as i32;
    let (x, y) = clamp_to_monitor(&window, x, y);
    apply_panel_origin(ui, x, y, layer);
}

fn apply_panel_origin(ui: &Rc<RefCell<Ui>>, x: i32, y: i32, layer_shell: bool) {
    let window = ui.borrow().window.clone();
    ui.borrow().pos_x.set(x);
    ui.borrow().pos_y.set(y);
    if layer_shell {
        apply_layer_shell_origin(&window, x, y);
        return;
    }
    window.set_gravity(gdk::Gravity::NorthWest);
    window.move_(x, y);
}

#[cfg(feature = "layer-shell")]
fn apply_layer_shell_origin(window: &gtk::ApplicationWindow, x: i32, y: i32) {
    use gtk_layer_shell::{Edge, LayerShell};
    let display = window.display();
    let monitor = display.primary_monitor().or_else(|| display.monitor(0));
    let (ox, oy) = monitor
        .as_ref()
        .map(|m| (m.geometry().x(), m.geometry().y()))
        .unwrap_or((0, 0));
    window.set_layer_shell_margin(Edge::Left, (x - ox).max(0));
    window.set_layer_shell_margin(Edge::Top, (y - oy).max(0));
}

#[cfg(not(feature = "layer-shell"))]
fn apply_layer_shell_origin(_window: &gtk::ApplicationWindow, _x: i32, _y: i32) {}

fn clamp_to_monitor(window: &gtk::ApplicationWindow, x: i32, y: i32) -> (i32, i32) {
    let display = window.display();
    let monitor = display
        .monitor_at_point(x, y)
        .or_else(|| display.primary_monitor())
        .or_else(|| display.monitor(0));
    let Some(monitor) = monitor else {
        return (x, y);
    };
    let geo = monitor.geometry();
    let win_h = window.allocation().height().max(BAR_HEIGHT);
    let max_x = geo.x() + (geo.width() - PANEL_WIDTH).max(0);
    let max_y = geo.y() + (geo.height() - win_h).max(0);
    (x.clamp(geo.x(), max_x), y.clamp(geo.y(), max_y))
}

fn ratios_from_origin(
    window: &gtk::ApplicationWindow,
    x: i32,
    y: i32,
    _layer_shell: bool,
) -> (f64, f64) {
    let display = window.display();
    let monitor = display
        .monitor_at_point(x, y)
        .or_else(|| display.primary_monitor())
        .or_else(|| display.monitor(0));
    let Some(monitor) = monitor else {
        return (DEFAULT_X_RATIO, DEFAULT_TOP_RATIO);
    };
    let geo = monitor.geometry();
    let width = geo.width().max(1) as f64;
    let height = geo.height().max(1) as f64;
    let x_ratio = (x - geo.x()) as f64 + PANEL_WIDTH as f64 / 2.0;
    let y_ratio = (y - geo.y()) as f64;
    (
        (x_ratio / width).clamp(0.0, 1.0),
        (y_ratio / height).clamp(0.0, 0.8),
    )
}

fn prepare_transparent_window(window: &gtk::ApplicationWindow) {
    window.set_app_paintable(true);
    if let Some(screen) = gtk::prelude::WidgetExt::screen(window) {
        if let Some(visual) = screen.rgba_visual() {
            window.set_visual(Some(&visual));
        }
    }
    window.connect_draw(|_, cr| {
        cr.set_operator(Operator::Source);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
        let _ = cr.paint();
        cr.set_operator(Operator::Over);
        Propagation::Proceed
    });
    window.connect_realize(|window| {
        if let Some(gdk_window) = window.window() {
            gdk_window.set_opaque_region(Some(&cairo::Region::create()));
        }
    });
}

/// Wayland: layer-shell overlay when the compositor supports it (Hyprland,
/// Sway, …). GNOME does not, and ignores alpha on normal fullscreen windows,
/// so there we use a compact centered dialog instead of a black full screen.
fn setup_overlay_window(
    window: &gtk::ApplicationWindow,
    layer_shell: bool,
    x_ratio: f64,
    top_ratio: f64,
) {
    if layer_shell {
        setup_layer_shell_window(window, x_ratio, top_ratio);
        return;
    }
    // Compact floating dialog (GNOME and most non-wlroots desktops). Skip
    // RGBA/app-paintable tricks — they can paint a black fullscreen plate.
    window.set_app_paintable(false);
    window.set_type_hint(gdk::WindowTypeHint::Dialog);
    window.set_position(gtk::WindowPosition::None);
    window.set_keep_above(true);
    window.set_default_size(PANEL_WIDTH, BAR_HEIGHT);
    window.set_size_request(PANEL_WIDTH, BAR_HEIGHT);
}

#[cfg(feature = "layer-shell")]
fn setup_layer_shell_window(window: &gtk::ApplicationWindow, x_ratio: f64, top_ratio: f64) {
    prepare_transparent_window(window);
    use gtk_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
    window.init_layer_shell();
    window.set_namespace("quickfind");
    window.set_layer(Layer::Overlay);
    window.set_anchor(Edge::Top, true);
    window.set_anchor(Edge::Left, true);
    window.set_anchor(Edge::Right, false);
    window.set_anchor(Edge::Bottom, false);
    let (left, top) = layer_margins(x_ratio, top_ratio);
    window.set_layer_shell_margin(Edge::Left, left);
    window.set_layer_shell_margin(Edge::Top, top);
    window.set_exclusive_zone(0);
    window.set_keyboard_mode(KeyboardMode::Exclusive);
}

#[cfg(not(feature = "layer-shell"))]
fn setup_layer_shell_window(_window: &gtk::ApplicationWindow, _x_ratio: f64, _top_ratio: f64) {}

fn layer_shell_supported() -> bool {
    #[cfg(feature = "layer-shell")]
    {
        gtk_layer_shell::is_supported()
    }
    #[cfg(not(feature = "layer-shell"))]
    {
        false
    }
}

fn layer_margins(x_ratio: f64, top_ratio: f64) -> (i32, i32) {
    let x_ratio = x_ratio.clamp(0.0, 1.0);
    let top_ratio = top_ratio.clamp(0.0, 0.8);
    if let Some(display) = gdk::Display::default() {
        if let Some(monitor) = display.primary_monitor().or_else(|| display.monitor(0)) {
            let geo = monitor.geometry();
            let center_x = geo.width() as f64 * x_ratio;
            let left = (center_x - PANEL_WIDTH as f64 / 2.0)
                .round()
                .clamp(0.0, (geo.width() - PANEL_WIDTH).max(0) as f64) as i32;
            let top = ((geo.height() as f64) * top_ratio).round() as i32;
            return (left, top);
        }
    }
    (
        ((1920.0 * x_ratio) - PANEL_WIDTH as f64 / 2.0).round().max(0.0) as i32,
        (1080.0 * top_ratio).round() as i32,
    )
}

fn fade_in(panel: EventBox) {
    let started = Instant::now();
    glib::timeout_add_local(Duration::from_millis(16), move || {
        let t = (started.elapsed().as_secs_f64() / (FADE_MS / 1000.0)).min(1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        panel.set_opacity(0.05 + 0.95 * eased);
        if t >= 1.0 {
            panel.set_opacity(1.0);
            ControlFlow::Break
        } else {
            ControlFlow::Continue
        }
    });
}

fn appearance() -> Appearance {
    let loaded = load_config().ok();
    let theme = loaded
        .as_ref()
        .map(|cfg| cfg.theme.clone())
        .unwrap_or_else(|| "auto".to_string());
    let animations = loaded.as_ref().map(|cfg| cfg.animations).unwrap_or(true);
    let dim_backdrop = loaded.as_ref().map(|cfg| cfg.dim_backdrop).unwrap_or(true);
    let top_ratio = loaded
        .as_ref()
        .map(|cfg| (cfg.panel_top_percent as f64 / 100.0).clamp(0.0, 0.8))
        .unwrap_or(DEFAULT_TOP_RATIO);
    let x_ratio = loaded
        .as_ref()
        .map(|cfg| (cfg.panel_x_percent as f64 / 100.0).clamp(0.0, 1.0))
        .unwrap_or(DEFAULT_X_RATIO);
    let mut limit = loaded.as_ref().map(|cfg| cfg.max_results).unwrap_or(16);
    if limit == 0 {
        limit = 16;
    }
    limit = limit.max(16);
    Appearance {
        dark: prefers_dark(&theme),
        animations,
        dim_backdrop,
        limit: limit.min(u32::MAX as usize) as u32,
        top_ratio,
        x_ratio,
    }
}

fn prefers_dark(theme: &str) -> bool {
    if theme.eq_ignore_ascii_case("dark") {
        return true;
    }
    if theme.eq_ignore_ascii_case("light") {
        return false;
    }
    color_scheme_is_dark() || gtk_theme_is_dark()
}

fn color_scheme_is_dark() -> bool {
    let Ok(output) = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .stdin(Stdio::null())
        .output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    String::from_utf8_lossy(&output.stdout)
        .to_ascii_lowercase()
        .contains("dark")
}

fn gtk_theme_is_dark() -> bool {
    gtk::Settings::default()
        .and_then(|settings| settings.gtk_theme_name())
        .is_some_and(|name| name.to_ascii_lowercase().contains("dark"))
}

fn install_css(window: &gtk::ApplicationWindow, dark: bool, dim_backdrop: bool) {
    let provider = gtk::CssProvider::new();
    if provider
        .load_from_data(stylesheet(dark, dim_backdrop).as_bytes())
        .is_err()
    {
        return;
    }
    let Some(screen) = gtk::prelude::WidgetExt::screen(window) else {
        return;
    };
    gtk::StyleContext::add_provider_for_screen(
        &screen,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn stylesheet(dark: bool, dim_backdrop: bool) -> String {
    let (panel, border, fg, muted, hint, hover, selected, error, button_hover) = if dark {
        (
            // Near-opaque so the card stays readable when the compositor
            // cannot blur or composite translucent toplevels (GNOME Wayland).
            "rgba(32,32,36,0.96)",
            "rgba(255,255,255,0.14)",
            "rgba(255,255,255,0.96)",
            "rgba(255,255,255,0.62)",
            "rgba(255,255,255,0.40)",
            "rgba(255,255,255,0.07)",
            "rgba(140,188,255,0.30)",
            "rgba(255,160,160,0.96)",
            "rgba(255,255,255,0.10)",
        )
    } else {
        (
            "rgba(248,248,250,0.98)",
            "rgba(0,0,0,0.08)",
            "rgba(20,20,24,0.94)",
            "rgba(20,20,24,0.58)",
            "rgba(20,20,24,0.42)",
            "rgba(0,0,0,0.05)",
            "rgba(36,99,210,0.16)",
            "rgba(168,32,42,0.96)",
            "rgba(0,0,0,0.06)",
        )
    };
    let backdrop = if dim_backdrop {
        "rgba(0,0,0,0.20)"
    } else {
        "transparent"
    };
    format!(
        r#"
window, window.background, .background {{
  background-color: {panel};
  background-image: none;
  border-radius: 20px;
}}
.backdrop {{
  background-color: {backdrop};
}}
.panel {{
  background-color: {panel};
  color: {fg};
  border-radius: 14px;
  border: 1px solid {border};
  box-shadow: 0 18px 48px rgba(0,0,0,0.40);
  padding: 6px 8px 6px 8px;
}}
.panel label {{
  color: {fg};
}}
.panel entry {{
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  color: {fg};
  caret-color: {fg};
  font-size: 18px;
  min-height: 28px;
  padding-left: 4px;
  padding-right: 4px;
}}
.panel entry:focus {{
  border: none;
  box-shadow: none;
}}
.panel entry selection {{
  background-color: @theme_selected_bg_color;
  color: @theme_fg_color;
}}
.panel entry placeholder {{
  color: {muted};
}}
.panel scrolledwindow,
.panel viewport,
.panel list {{
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
}}
.panel row {{
  border-radius: 12px;
  padding: 8px 10px;
  margin: 2px 8px;
  background-color: transparent;
}}
.panel row:hover {{
  background-color: {hover};
}}
.panel row.selected,
.panel row:selected {{
  background-color: {selected};
}}
.panel .subtitle,
.panel .kind,
.panel .status {{
  color: {muted};
}}
.panel .subtitle,
.panel .status {{
  font-size: 12px;
}}
.panel .kind {{
  font-size: 11px;
}}
.panel .hint {{
  color: {hint};
  font-size: 11px;
}}
.panel .error {{
  color: {error};
  font-size: 13px;
}}
.panel button.settings {{
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  padding: 6px;
  border-radius: 999px;
}}
.panel button.settings:hover {{
  background-color: {button_hover};
}}
.panel .grip {{
  background-color: transparent;
  border-radius: 8px;
  opacity: 0.55;
}}
.panel .grip:hover {{
  background-color: {button_hover};
  opacity: 1.0;
}}
.panel scrollbar {{
  background-color: transparent;
  border: none;
  min-width: 8px;
}}
.panel scrollbar slider {{
  background-color: {hint};
  border-radius: 8px;
  min-width: 6px;
}}
"#
    )
}

fn search_icon_name() -> &'static str {
    match gtk::IconTheme::default() {
        Some(theme) if theme.has_icon("edit-find-symbolic") => "edit-find-symbolic",
        _ => "system-search-symbolic",
    }
}

fn settings_icon_name() -> &'static str {
    match gtk::IconTheme::default() {
        Some(theme) if theme.has_icon("emblem-system-symbolic") => "emblem-system-symbolic",
        _ => "preferences-system-symbolic",
    }
}

fn grip_icon_name() -> &'static str {
    match gtk::IconTheme::default() {
        Some(theme) if theme.has_icon("view-app-grid-symbolic") => "view-app-grid-symbolic",
        Some(theme) if theme.has_icon("open-menu-symbolic") => "open-menu-symbolic",
        _ => "view-list-symbolic",
    }
}

fn prefer_x11_on_gnome() {
    if std::env::var_os("GDK_BACKEND").is_some() {
        return;
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_default();
    let gnome = desktop.to_ascii_uppercase().contains("GNOME");
    let wayland = session.eq_ignore_ascii_case("wayland")
        || std::env::var_os("WAYLAND_DISPLAY").is_some();
    if gnome && wayland {
        std::env::set_var("GDK_BACKEND", "x11");
    }
}

fn icon_widget(hit: &Hit) -> Image {
    let name = icon_name_for(hit);
    let image = if name.contains('/') {
        Image::from_file(&name)
    } else {
        Image::from_icon_name(Some(&name), IconSize::Dnd)
    };
    image.set_pixel_size(32);
    image
}

fn icon_name_for(hit: &Hit) -> String {
    if !hit.icon.is_empty() {
        return hit.icon.clone();
    }
    let name = match hit.kind.as_str() {
        "app" => "application-x-executable",
        "calc" => "accessories-calculator",
        "web" => "web-browser",
        "action" => "preferences-system",
        _ if hit.is_dir || hit.mime_hint == "folder" => "folder",
        _ => match hit.mime_hint.as_str() {
            "image" => "image-x-generic",
            "video" => "video-x-generic",
            "audio" => "audio-x-generic",
            "archive" => "package-x-generic",
            "code" => "text-x-script",
            "folder" => "folder",
            _ => "text-x-generic",
        },
    };
    name.to_string()
}

fn type_label(hit: &Hit) -> &'static str {
    match hit.kind.as_str() {
        "app" => "Application",
        "calc" => "Calculator",
        "web" => "Web",
        "action" => "Action",
        _ if hit.is_dir => "Folder",
        _ => match hit.mime_hint.as_str() {
            "folder" | "inode/directory" => "Folder",
            "application" => "Application",
            "document" => "Document",
            "image" => "Image",
            "video" => "Video",
            "audio" => "Audio",
            "archive" => "Archive",
            "code" => "Code",
            "file" => "File",
            hint => mime_fallback(hint),
        },
    }
}

fn mime_fallback(hint: &str) -> &'static str {
    let hint = hint.to_ascii_lowercase();
    if hint.contains("folder") || hint.contains("directory") {
        "Folder"
    } else if hint.starts_with("image/") {
        "Image"
    } else if hint.starts_with("video/") {
        "Video"
    } else if hint.starts_with("audio/") {
        "Audio"
    } else if hint.contains("pdf") || hint.contains("document") || hint.starts_with("text/") {
        "Document"
    } else {
        "File"
    }
}

fn display_kind(kind: &str) -> String {
    let mut chars = kind.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => "Unknown".to_string(),
    }
}

fn highlight_title(title: &str, query: &str) -> String {
    let needle = highlight_needle(query);
    if needle.is_empty() {
        return escape_markup(title);
    }
    let lower_title = title.to_lowercase();
    if lower_title.len() != title.len() {
        return escape_markup(title);
    }
    let lower_needle = needle.to_lowercase();
    if lower_needle.len() != needle.len() {
        return escape_markup(title);
    }
    let Some(start) = lower_title.find(&lower_needle) else {
        return escape_markup(title);
    };
    let end = start + lower_needle.len();
    if !title.is_char_boundary(start) || !title.is_char_boundary(end) {
        return escape_markup(title);
    }
    format!(
        "{}<span weight=\"bold\" foreground=\"#8CBCFF\">{}</span>{}",
        escape_markup(&title[..start]),
        escape_markup(&title[start..end]),
        escape_markup(&title[end..])
    )
}

fn highlight_needle(query: &str) -> &str {
    let query = query.trim();
    match query.rfind('/') {
        Some(slash) => &query[slash + 1..],
        None => query,
    }
}

fn escape_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn ping() -> Result<(), String> {
    match send(&ClientRequest::Ping) {
        Ok(resp) if resp.ok => Ok(()),
        Ok(resp) => Err(if resp.error.is_empty() {
            "Search is not available".to_string()
        } else {
            resp.error
        }),
        Err(err) => Err(err.to_string()),
    }
}

fn spawn_daemon() -> Result<(), String> {
    spawn_detached(&daemon_program()?, &[])
}

fn spawn_settings() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|err| format!("Could not locate QuickFind: {err}"))?;
    spawn_detached(&exe, &["settings"])
}

fn daemon_program() -> Result<PathBuf, String> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("quickfindd");
            if sibling.is_file() {
                return Ok(sibling);
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let fallback = PathBuf::from(home).join(".local/bin/quickfindd");
        if fallback.is_file() {
            return Ok(fallback);
        }
    }
    Err("Could not find quickfindd next to QuickFind or in ~/.local/bin".into())
}

fn spawn_detached(program: &Path, args: &[&str]) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    command
        .spawn()
        .map(|child| {
            drop(child);
        })
        .map_err(|err| format!("Could not start {}: {err}", program.display()))
}

#[cfg(test)]
mod tests {
    use super::{escape_markup, highlight_needle, highlight_title, type_label};
    use quickfind_core::Hit;

    fn hit(kind: &str, is_dir: bool, mime: &str) -> Hit {
        Hit {
            kind: kind.into(),
            id: "1".into(),
            title: "Notes".into(),
            subtitle: String::new(),
            icon: String::new(),
            path: "/tmp/Notes".into(),
            score: 1,
            is_dir,
            mime_hint: mime.into(),
        }
    }

    #[test]
    fn escapes_markup_characters() {
        assert_eq!(escape_markup("A & B <C>"), "A &amp; B &lt;C&gt;");
    }

    #[test]
    fn highlights_case_insensitive_substring() {
        let marked = highlight_title("Notes", "ot");
        assert_eq!(
            marked,
            "N<span weight=\"bold\" foreground=\"#8CBCFF\">ot</span>es"
        );
    }

    #[test]
    fn skips_highlight_when_lowercase_changes_byte_length() {
        let title = "İstanbul";
        assert_ne!(title.to_lowercase().len(), title.len());
        assert_eq!(highlight_title(title, "i"), escape_markup(title));
    }

    #[test]
    fn folder_query_highlights_the_final_segment() {
        assert_eq!(highlight_needle("/home/jay/Doc"), "Doc");
        assert_eq!(highlight_needle("/home/jay/"), "");
        let marked = highlight_title("Documents", "/tmp/doc");
        assert!(marked.contains("weight=\"bold\""));
        assert!(marked.contains("Doc"));
    }

    #[test]
    fn type_labels_follow_kind_and_mime() {
        assert_eq!(type_label(&hit("app", false, "application")), "Application");
        assert_eq!(type_label(&hit("calc", false, "")), "Calculator");
        assert_eq!(type_label(&hit("file", true, "folder")), "Folder");
        assert_eq!(type_label(&hit("file", false, "document")), "Document");
        assert_eq!(type_label(&hit("file", false, "image/png")), "Image");
        assert_eq!(type_label(&hit("web", false, "")), "Web");
    }
}
