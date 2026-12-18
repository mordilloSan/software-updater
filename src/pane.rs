//! A tool's page inside the Software Updater's window: Software Repositories, Linux Kernels and
//! Maintenance open like Firmware does, as a page with a back arrow (they used to be dialogs of
//! their own). It offers the tools what a dialog did: sections (tabs at the top when there are
//! several), toasts, pages of their own pushed on top, and word when the page is left.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

#[derive(Clone)]
pub struct Pane {
    /// The page itself, pushed onto the window's pages; questions are shown over it.
    pub page: adw::NavigationPage,
    pages: adw::NavigationView,
    sections: adw::ViewStack,
    header: adw::HeaderBar,
    switcher: adw::ViewSwitcher,
    title: adw::WindowTitle,
    toasts: adw::ToastOverlay,
}

impl Pane {
    pub fn new(pages: &adw::NavigationView, title: &str) -> Pane {
        let sections = adw::ViewStack::builder().vexpand(true).build();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&sections));
        let title_widget = adw::WindowTitle::new(title, "");
        let header = adw::HeaderBar::builder().title_widget(&title_widget).build();
        let switcher = adw::ViewSwitcher::builder().stack(&sections).policy(adw::ViewSwitcherPolicy::Wide).build();
        let view = adw::ToolbarView::builder().content(&toasts).build();
        view.add_top_bar(&header);
        let page = adw::NavigationPage::new(&view, title);
        Pane { page, pages: pages.clone(), sections, header, switcher, title: title_widget, toasts }
    }

    /// Shows the page (over the window's tabs, with a way back).
    pub fn present(&self) {
        self.pages.push(&self.page);
    }

    /// Adds a section; with more than one, their titles are tabs at the top.
    pub fn add(&self, section: &adw::PreferencesPage) {
        let name = section.name();
        let title = section.title();
        match section.icon_name() {
            Some(icon) => self.sections.add_titled_with_icon(section, name.as_deref(), &title, &icon),
            None => self.sections.add_titled(section, name.as_deref(), &title),
        };
        self.header_for_sections();
    }

    pub fn remove(&self, section: &adw::PreferencesPage) {
        self.sections.remove(section);
        self.header_for_sections();
    }

    fn header_for_sections(&self) {
        let several = self.sections.pages().n_items() > 1;
        if several {
            self.header.set_title_widget(Some(&self.switcher));
        } else {
            self.header.set_title_widget(Some(&self.title));
        }
    }

    pub fn visible_page_name(&self) -> Option<glib::GString> {
        self.sections.visible_child_name()
    }

    pub fn set_visible_page_name(&self, name: &str) {
        self.sections.set_visible_child_name(name);
    }

    pub fn add_toast(&self, toast: adw::Toast) {
        self.toasts.add_toast(toast);
    }

    /// A page of the tool's own on top (with a way back to this one).
    pub fn push_subpage(&self, page: &adw::NavigationPage) {
        self.pages.push(page);
    }

    pub fn pop_subpage(&self) {
        self.pages.pop();
    }

    /// Calls `left` once, when this page is left (back arrow, Escape, or another tab).
    pub fn connect_closed(&self, left: impl Fn() + 'static) {
        let handler: Rc<RefCell<Option<glib::SignalHandlerId>>> = Rc::default();
        let mine = self.page.clone();
        let id = self.pages.connect_popped(glib::clone!(
            #[strong]
            handler,
            move |pages, popped| {
                if popped == &mine {
                    if let Some(id) = handler.take() {
                        pages.disconnect(id);
                    }
                    left();
                }
            }
        ));
        handler.replace(Some(id));
    }
}
