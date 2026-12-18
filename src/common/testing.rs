//! Test aids both apps have, switched on by variables (each app's own testing.rs lists its pages):
//!
//!   SOFTWARE_DEMO=1            nothing changes: installing and removing are only played, and the
//!                              updates, sources and kernels are made up (same as UPDATES_DEMO=1)
//!   SOFTWARE_PAGE=...          go straight to that page (as --page=..., also the other app's)
//!   SOFTWARE_SIZE=920x1600     the window's size
//!   SOFTWARE_SCROLL=1          show the end of the page
//!   SOFTWARE_SNAPSHOT=x.png    save a picture of the window after SOFTWARE_SNAPSHOT_DELAY ms, then quit
//!   SOFTWARE_SHARED=1          do not stand apart: a second start (also with SOFTWARE_SHARED=1)
//!                              then reaches this window, and never your own open window

use std::time::Duration;

use adw::prelude::*;
use gtk::{glib, graphene};

use crate::common::role::Role;

/// One switch for play mode: SOFTWARE_DEMO=1 and UPDATES_DEMO=1 mean the same.
/// (Called first thing, before any thread is started.)
pub fn one_demo_switch() {
    let on = |name| std::env::var(name).as_deref() == Ok("1");
    if on("SOFTWARE_DEMO") || on("UPDATES_DEMO") {
        std::env::set_var("SOFTWARE_DEMO", "1");
        std::env::set_var("UPDATES_DEMO", "1");
    }
}

/// The app's name on the session bus. Test copies that share a window use one of their own.
pub fn app_id(role: Role) -> &'static str {
    match (std::env::var_os("SOFTWARE_SHARED").is_some(), role) {
        (true, Role::Store) => "local.Software.Test",
        (true, Role::Updater) => "local.SoftwareUpdater.Test",
        (false, _) => role.app_id(),
    }
}

/// True for a test copy: it then stands apart from a window that is already open.
pub fn apart() -> bool {
    let testing = crate::common::demo() || std::env::var_os("SOFTWARE_SNAPSHOT").is_some() || std::env::var_os("SOFTWARE_PAGE").is_some();
    testing && std::env::var_os("SOFTWARE_SHARED").is_none()
}

/// Once the window is ready: its size, then the page asked for (`go_to`), then "show the end"
/// (`scroll_to_end`), then the picture.
pub fn after_loading(window: &adw::ApplicationWindow, go_to: impl FnOnce(&str), scroll_to_end: impl Fn() + 'static) {
    if let Some((width, height)) = std::env::var("SOFTWARE_SIZE").ok().as_deref().and_then(|size| size.split_once('x')) {
        window.set_default_size(width.parse().unwrap_or(920), height.parse().unwrap_or(760));
    }
    let picture = std::env::var("SOFTWARE_SNAPSHOT").ok();
    // (no animations: a picture then never catches a dialog half-way open)
    if let (Some(_), Some(settings)) = (&picture, gtk::Settings::default()) {
        settings.set_gtk_enable_animations(false);
    }
    if let Ok(page) = std::env::var("SOFTWARE_PAGE") {
        go_to(&page);
    }
    if std::env::var_os("SOFTWARE_SCROLL").is_some() {
        glib::timeout_add_local_once(Duration::from_millis(1200), scroll_to_end);
    }
    let Some(path) = picture else { return };
    let delay = std::env::var("SOFTWARE_SNAPSHOT_DELAY").ok().and_then(|ms| ms.parse().ok()).unwrap_or(4000);
    // The picture is taken right after the window has drawn a frame: only then is all of it laid out.
    let window = window.clone();
    glib::timeout_add_local_once(Duration::from_millis(delay), move || {
        let Some(clock) = window.frame_clock() else { return };
        let taken = std::cell::Cell::new(false);
        clock.connect_after_paint(glib::clone!(
            #[strong]
            window,
            #[strong]
            path,
            move |_| {
                if taken.replace(true) {
                    return;
                }
                let (width, height) = (window.width() as f32, window.height() as f32);
                let snapshot = gtk::Snapshot::new();
                let dark = adw::StyleManager::default().is_dark();
                let background = gtk::gdk::RGBA::parse(if dark { "#222226" } else { "#fafafb" }).expect("a colour");
                snapshot.append_color(&background, &graphene::Rect::new(0.0, 0.0, width, height));
                // (the whole window, dialogs included)
                gtk::WidgetPaintable::new(Some(&window)).snapshot(&snapshot, f64::from(width), f64::from(height));
                if let (Some(node), Some(renderer)) = (snapshot.to_node(), window.renderer()) {
                    let texture = renderer.render_texture(&node, Some(&graphene::Rect::new(0.0, 0.0, width, height)));
                    if let Err(e) = texture.save_to_png(&path) {
                        eprintln!("could not save {path}: {e}");
                    }
                }
                // (quit, not close: closing a window with a question open only closes the question)
                if let Some(app) = window.application() {
                    app.quit();
                }
            }
        ));
        window.queue_draw();
        // A window that is not on screen (covered, or on another workspace) draws no frames.
        glib::timeout_add_local_once(Duration::from_secs(3), move || {
            eprintln!("no picture: the window was not drawn (is it hidden?)");
            if let Some(app) = window.application() {
                app.quit();
            }
        });
    });
}

/// The first widget of type `T` in `widget` (itself included).
pub fn find<T: IsA<gtk::Widget>>(widget: &gtk::Widget) -> Option<T> {
    if let Some(found) = widget.downcast_ref::<T>() {
        return Some(found.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = find::<T>(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

pub fn all_buttons(widget: &gtk::Widget, into: &mut Vec<gtk::Button>) {
    into.extend(widget.downcast_ref::<gtk::Button>().cloned());
    let mut child = widget.first_child();
    while let Some(widget) = child {
        all_buttons(&widget, into);
        child = widget.next_sibling();
    }
}

/// The first button labelled one of `labels`.
pub fn find_button(widget: &gtk::Widget, labels: &[&str]) -> Option<gtk::Button> {
    let mut buttons = Vec::new();
    all_buttons(widget, &mut buttons);
    buttons.into_iter().find(|button| button.label().is_some_and(|label| labels.contains(&label.as_str())))
}

/// Presses the main button (`labels`) on the window's page after `wait` ms; `answer`: and says
/// yes to the question it asks.
pub fn press_later(window: &adw::ApplicationWindow, page: impl Fn() -> Option<gtk::Widget> + 'static, labels: &'static [&'static str], answer: bool, wait: u64) {
    let window = window.clone();
    glib::timeout_add_local_once(Duration::from_millis(wait), move || {
        match page().and_then(|w| find_button(&w, labels)) {
            Some(button) => button.emit_clicked(),
            None => eprintln!("test: no {} button on this page", labels.join(" / ")),
        }
        let asked = window.visible_dialog().and_downcast::<adw::AlertDialog>();
        if let Some(dialog) = asked.filter(|_| answer) {
            dialog.emit_by_name_with_details::<()>("response", glib::Quark::from_str("go"), &[&"go"]);
            dialog.force_close();
        }
    });
}
