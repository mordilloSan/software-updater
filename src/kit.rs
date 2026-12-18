//! Small helpers every page uses.

use std::sync::mpsc::{self, TryRecvError};
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;

/// Runs `work` on its own thread and hands its result to `done` back here, in the window's thread.
pub fn apart<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    apart_reporting(move |_: &mut dyn FnMut(())| work(), |()| {}, done);
}

enum Said<P, T> {
    Step(P),
    Done(T),
}

/// Like `apart`, for work that says how far it is: `on` gets every step, here in the window's thread.
pub fn apart_reporting<P: Send + 'static, T: Send + 'static>(work: impl FnOnce(&mut dyn FnMut(P)) -> T + Send + 'static, on: impl Fn(P) + 'static, done: impl FnOnce(T) + 'static) {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let steps = send.clone();
        let result = work(&mut |step| {
            let _ = steps.send(Said::Step(step));
        });
        let _ = send.send(Said::Done(result));
    });
    let mut done = Some(done);
    glib::timeout_add_local(Duration::from_millis(30), move || loop {
        match receive.try_recv() {
            Ok(Said::Step(step)) => on(step),
            Ok(Said::Done(result)) => {
                if let Some(done) = done.take() {
                    done(result);
                }
                return glib::ControlFlow::Break;
            }
            Err(TryRecvError::Empty) => return glib::ControlFlow::Continue,
            Err(TryRecvError::Disconnected) => return glib::ControlFlow::Break,
        }
    });
}

/// Text that is safe in a row's title or subtitle (they read "<" and "&" as markup).
pub fn plain(text: &str) -> String {
    glib::markup_escape_text(text).to_string()
}

/// "1.4 MB"
pub fn size(bytes: u64) -> String {
    glib::format_size(bytes).to_string()
}

/// "a, b, c and 4 more"
pub fn listed(names: &[String], limit: usize) -> String {
    let shown = names.iter().take(limit).map(String::as_str).collect::<Vec<_>>().join(", ");
    if names.len() > limit { format!("{shown} and {} more", names.len() - limit) } else { shown }
}

/// "1 package", "3 packages"
pub fn count(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Rows in a rounded box, for inside a question.
pub fn boxed(rows: &[adw::EntryRow]) -> gtk::ListBox {
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    for row in rows {
        list.append(row);
    }
    list
}

/// A greyed row that says there is nothing ("None yet").
pub fn nothing(title: &str) -> adw::ActionRow {
    adw::ActionRow::builder().title(title).css_classes(["dim-label"]).build()
}

/// A row with a one-line subtitle (already safe text is expected for the title).
pub fn row(title: &str, subtitle: &str) -> adw::ActionRow {
    adw::ActionRow::builder().title(title).subtitle(plain(subtitle)).subtitle_lines(1).title_lines(1).build()
}

pub fn trash_button() -> gtk::Button {
    gtk::Button::builder().icon_name("user-trash-symbolic").valign(gtk::Align::Center).css_classes(["flat"]).tooltip_text("Remove").build()
}

pub fn add_button(tooltip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name("list-add-symbolic").css_classes(["flat"]).tooltip_text(tooltip).build()
}

/// A question with Cancel and one other answer; `action` runs on that answer.
pub fn confirm(parent: &impl IsA<gtk::Widget>, heading: &str, body: &str, label: &str, destructive: bool, action: impl Fn() + 'static) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("go", label);
    dialog.set_response_appearance("go", if destructive { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    dialog.connect_response(Some("go"), move |_, _| action());
    dialog.present(Some(parent));
}

/// Shows one group as a page of its own on top of a tool's page, with a way back.
pub fn push_page(pane: &crate::pane::Pane, title: &str, group: &adw::PreferencesGroup) -> adw::HeaderBar {
    let content = adw::PreferencesPage::new();
    content.add(group);
    let view = adw::ToolbarView::builder().content(&content).build();
    let bar = adw::HeaderBar::new();
    view.add_top_bar(&bar);
    pane.push_subpage(&adw::NavigationPage::new(&view, title));
    bar
}

/// Starts a program and lets it be (it is waited for apart, so nothing is left behind when it ends).
pub fn start(program: &str, args: &[&str]) {
    match std::process::Command::new(program).args(args).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => eprintln!("could not start {program}: {e}"),
    }
}
