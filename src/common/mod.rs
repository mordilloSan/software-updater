//! What the Software Store and the Software Updater both have (each folder keeps its own copy,
//! so either stands on its own; keep the two alike): which app is which and starting the other one (role.rs),
//! the About and Keyboard Shortcuts dialogs (shell.rs), the test aids both have (testing.rs),
//! and the steps of a running install (also of a firmware update).

pub mod role;
pub mod shell;
pub mod testing;

/// Play mode: nothing changes, installing is only played (SOFTWARE_DEMO=1 or UPDATES_DEMO=1).
pub fn demo() -> bool {
    std::env::var("SOFTWARE_DEMO").as_deref() == Ok("1")
}

/// One step of an install, a removal or a firmware update, as it runs.
pub enum Step {
    Doing(String),
    /// 0 to 100.
    Percent(u32),
    Done(Result<(), String>),
}

/// "12.6 MB": sizes as the apps show them (empty for 0).
pub fn nice_size(bytes: u64) -> String {
    match bytes {
        0 => String::new(),
        b if b < 1_000_000 => format!("{} kB", b.div_ceil(1000)),
        b if b < 1_000_000_000 => format!("{:.1} MB", b as f64 / 1e6),
        b => format!("{:.1} GB", b as f64 / 1e9),
    }
}

/// Passes on the steps of a running install, removal or firmware update, until its last one.
pub fn follow(steps: std::sync::mpsc::Receiver<Step>, on: impl Fn(Step) + 'static) {
    use std::sync::mpsc::TryRecvError;
    gtk::glib::timeout_add_local(std::time::Duration::from_millis(80), move || loop {
        match steps.try_recv() {
            Ok(step) => {
                let last = matches!(step, Step::Done(_));
                on(step);
                if last {
                    return gtk::glib::ControlFlow::Break;
                }
            }
            Err(TryRecvError::Empty) => return gtk::glib::ControlFlow::Continue,
            Err(TryRecvError::Disconnected) => return gtk::glib::ControlFlow::Break,
        }
    });
}

/// The person said no to the password question (or closed it): nothing to report.
pub fn gave_up(why: &str) -> bool {
    let why = why.to_lowercase();
    why.contains("cancel") || why.contains("not authorized") || why.contains("authentication") || why.contains("dismissed")
}

/// One line of text, whatever the source wrote.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_texts() {
        assert_eq!(one_line("  two\n lines  here "), "two lines here");
        assert!(gave_up("Failed to obtain authentication.") && gave_up("Cancelled") && !gave_up("No space left on device"));
        assert_eq!((nice_size(0), nice_size(999), nice_size(12_582_912), nice_size(2_500_000_000)), (String::new(), "1 kB".into(), "12.6 MB".into(), "2.5 GB".into()));
    }
}
