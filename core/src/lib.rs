//! What the Updates app knows about this computer and does to it, without any window.
//!
//! The window (window/), the checks the top-bar icon asks for (src/bin/updates-check.rs) and
//! nothing else use it. Pending updates and installing go through PackageKit (pk.rs); the
//! rest is read from the system's own files and commands (apt-cache, dpkg-query, flatpak,
//! systemctl, gpg), so no package beyond Ubuntu's desktop is needed.
//!
//! Everything here waits for its answer: the window calls it from worker threads.

pub mod backend;
pub mod care;
pub mod check;
pub mod dates;
pub mod debver;
pub mod history;
pub mod kernels;
pub mod pk;
pub mod prefs;
pub mod run;
pub mod sources;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Test mode: made-up updates, sources and kernels; nothing on the system is asked or changed.
pub fn demo() -> bool {
    std::env::var("UPDATES_DEMO").as_deref() == Ok("1")
}
