//! What both windows have around them: one window per app (a second start reaches it, with the
//! page or files it was asked for), Quit, the keyboard shortcuts, About and Keyboard Shortcuts.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gio, glib};

use crate::common::role::{hand_over, Role};

/// Keyboard shortcuts: (section, title, action, keys), shown by the Keyboard Shortcuts dialog.
pub type Shortcut = (&'static str, &'static str, &'static str, &'static [&'static str]);

/// An app's window, as `run` needs it.
pub trait Window: 'static {
    fn new(app: &adw::Application) -> Rc<Self>;
    fn present(&self);
    /// Goes to a page given with `--page` (one this app owns).
    fn go_to(self: &Rc<Self>, page: &str);
    /// Opens a file it was started with (only the store opens files; the updater passes them on).
    fn open_file(self: &Rc<Self>, path: PathBuf) {
        let _ = self;
        hand_over(Role::Store, None, &[path]);
    }
}

/// Runs the app `role` with its window `W`: one window, which a second start reaches.
pub fn run<W: Window>(role: Role, pages: &str, shortcuts: &'static [Shortcut]) -> glib::ExitCode {
    crate::common::testing::one_demo_switch();
    // (Test copies stand apart, so they never land in a window that is already open.)
    let alone = if crate::common::testing::apart() { gio::ApplicationFlags::NON_UNIQUE } else { gio::ApplicationFlags::empty() };
    let app = adw::Application::builder().application_id(crate::common::testing::app_id(role)).flags(alone | gio::ApplicationFlags::HANDLES_COMMAND_LINE).build();
    app.add_main_option("page", glib::Char::from(0), glib::OptionFlags::NONE, glib::OptionArg::String, pages, Some("PAGE"));
    app.connect_startup(move |app| {
        // (Quit closes the window, so that it can refuse in the middle of an install.)
        let quit = gio::SimpleAction::new("quit", None);
        quit.connect_activate(glib::clone!(
            #[weak]
            app,
            move |_, _| match app.active_window() {
                Some(window) => window.close(),
                None => app.quit(),
            }
        ));
        app.add_action(&quit);
        for &(_, _, action, keys) in shortcuts {
            app.set_accels_for_action(action, keys);
        }
    });
    // The one window, made when first wanted (it keeps itself alive until it is closed).
    let window: Rc<RefCell<Weak<W>>> = Rc::default();
    let the_window = move |app: &adw::Application| -> Rc<W> {
        let known = window.borrow().upgrade();
        known.unwrap_or_else(|| {
            let made = W::new(app);
            window.replace(Rc::downgrade(&made));
            made
        })
    };
    let for_commands = the_window.clone();
    app.connect_activate(move |app| the_window(app).present());
    app.connect_command_line(move |app, command| {
        // Files opens a .deb, a .flatpakref, a .flatpak or a .flatpakrepo with the store.
        let mut files = Vec::new();
        for argument in command.arguments().iter().skip(1) {
            match command.create_file_for_arg(argument).path() {
                Some(path) => files.push(path),
                None => eprintln!("not a file on this computer: {}", argument.to_string_lossy()),
            }
        }
        let mut passed_on = false;
        if role == Role::Updater && !files.is_empty() {
            hand_over(Role::Store, None, &files);
            files.clear();
            passed_on = true;
        }
        // A page of the other app goes there (an older top-bar icon, say, asks the store for updates).
        let page = match command.options_dict().lookup::<String>("page").ok().flatten() {
            Some(page) if !role.owns(&page) => {
                hand_over(role.other(), Some(&page), &[]);
                passed_on = true;
                None
            }
            page => page,
        };
        if passed_on && page.is_none() && files.is_empty() {
            return glib::ExitCode::SUCCESS; // (all of it went to the other app: no window here)
        }
        let window = for_commands(app);
        window.present();
        for path in files {
            window.open_file(path);
        }
        if let Some(page) = page {
            window.go_to(&page);
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
}

/// The About dialog.
pub fn about(role: Role, version: &str, window: &adw::ApplicationWindow) {
    adw::AboutDialog::builder()
        .application_name(role.title())
        .application_icon(role.icon())
        .version(version)
        .comments(role.about())
        .build()
        .present(Some(window));
}

/// The Keyboard Shortcuts dialog.
pub fn shortcuts(list: &[Shortcut], window: &adw::ApplicationWindow) {
    let dialog = adw::ShortcutsDialog::new();
    let mut section: Option<(&str, adw::ShortcutsSection)> = None;
    for &(group, title, _, keys) in list {
        if section.as_ref().is_none_or(|(name, _)| *name != group) {
            if let Some((_, done)) = section.take() {
                dialog.add(done);
            }
            section = Some((group, adw::ShortcutsSection::new(Some(group))));
        }
        if let Some((_, section)) = &section {
            section.add(adw::ShortcutsItem::new(title, &keys.join(" ")));
        }
    }
    if let Some((_, done)) = section {
        dialog.add(done);
    }
    dialog.present(Some(window));
}
