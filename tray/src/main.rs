//! Top-bar icon of the Updates app: shows the update status and sends the notifications.
//!
//! Runs for the whole session (started at login), so it is kept small: it draws nothing itself
//! (the top bar does, over D-Bus) and holds no update logic. For anything that needs the logic
//! it runs `updates-check` (../../core) for a moment and reads its answer.
//!
//!   - "N packages updated" after automatic updates
//!   - "Restart when convenient" when an update needs a restart (once per boot)
//!   - "Ubuntu X is available" (checked daily, reminded weekly)
//!   - "Firmware update available" (looked for every 8 hours, told once for each update)
//!
//! Clicking a notification or the menu opens the Software Updater on the right page.

mod bus;
mod files;
mod icon;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use futures_util::StreamExt;
use inotify::{Inotify, WatchMask};
use ksni::TrayMethods;
use serde_json::Value;
use tokio::process::Command;
use tokio::signal::unix::{signal, SignalKind};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio::time::{interval_at, sleep_until, Instant, MissedTickBehavior};

use files::{Prefs, State};
use icon::{Icon, Look};

const TICK: Duration = Duration::from_secs(15 * 60); // how often to ask "is it time to look for new updates?"
const REFRESH_RETRY: Duration = Duration::from_secs(30 * 60); // after trying to fetch fresh lists, wait before trying again
const RESTART_EVERY: Duration = Duration::from_secs(60); // look for "restart needed"
const RELEASE_EVERY: Duration = Duration::from_secs(24 * 3600); // check for a new Ubuntu version
const RELEASE_REMIND: u64 = 7 * 86400; // remind about it at most weekly
const FIRMWARE_EVERY: Duration = Duration::from_secs(8 * 3600); // look for firmware updates
const FIRMWARE_KEPT: usize = 40; // how many firmware updates to remember having told about
const NAME_TRIES: u32 = 20; // times a quarter of a second: how long to wait for an icon that is leaving
const CHECK_LIMIT: Duration = Duration::from_secs(15 * 60); // give up on a check that hangs

/// Everything that can happen to the icon. One loop handles them in turn, so nothing needs a lock.
pub enum Event {
    /// Menu: open the window on this page (with the desktop's permission to come to the front).
    Open(&'static str, Option<String>),
    /// Menu: Restart…
    Restart,
    /// A notification of ours was clicked or went away.
    Notification { id: u32, clicked: bool },
    /// apt or Flatpak wrote down an update run (wait this long for it to finish).
    Installed(Duration),
    /// Your preferences were saved.
    PrefsSaved,
    /// Answers from `updates-check` (None: it failed).
    Pending(Option<Value>),
    History(Option<Value>),
    Release(Option<Value>),
    Firmware(Option<Value>),
}

struct App {
    events: UnboundedSender<Event>,
    bus: zbus::Connection,
    tray: ksni::Handle<Icon>,
    state: State,
    look: Look,
    window: PathBuf,
    check: PathBuf,

    pending: u64,
    restart: Option<Vec<String>>,
    release: Option<String>,
    /// A count is running / the history is being read.
    counting: bool,
    reading_history: bool,
    /// When the pending updates were last counted, and fresh lists last asked for.
    counted: Option<Instant>,
    refresh_tried: Option<Instant>,
    /// Notification number -> page to open when it is clicked.
    clicks: HashMap<u32, &'static str>,
}

impl App {
    // ---------------------------------------------------------------- the icon

    async fn refresh_icon(&mut self) {
        let look = Look::of(&self.restart, self.pending, &self.release, Prefs::load().icon_only_when_needed);
        if look != self.look {
            self.look = look.clone();
            self.tray.update(|icon| icon.look = look).await;
        }
    }

    fn open_window(&self, page: &str, token: Option<String>) {
        let mut window = Command::new(&self.window);
        window.arg(format!("--page={page}")).stdin(Stdio::null()).process_group(0);
        if let Some(token) = token {
            window.env("XDG_ACTIVATION_TOKEN", token);
        }
        run_apart(window);
    }

    async fn notify(&mut self, title: &str, body: &str, icon: &str, page: &'static str) {
        match bus::notify(&self.bus, title, body, icon).await {
            Ok(id) => {
                self.clicks.insert(id, page);
            }
            Err(e) => eprintln!("notification failed: {e}"),
        }
    }

    // ---------------------------------------------------------------- checks

    /// Runs `updates-check ARGS` apart and sends its answer back as an event.
    fn ask(&self, args: &[&str], answer: fn(Option<Value>) -> Event) {
        let mut check = Command::new(&self.check);
        check.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).kill_on_drop(true);
        let events = self.events.clone();
        tokio::spawn(async move {
            let output = tokio::time::timeout(CHECK_LIMIT, check.output()).await;
            let value = match output {
                Ok(Ok(out)) if out.status.success() => serde_json::from_slice(&out.stdout).ok(),
                Ok(Ok(_)) => None, // it said why on stderr
                Ok(Err(e)) => {
                    eprintln!("could not run updates-check: {e}");
                    None
                }
                Err(_) => {
                    eprintln!("updates-check took too long, stopped");
                    None
                }
            };
            let _ = events.send(answer(value));
        });
    }

    /// True when the lists of available packages are older than Preferences allows and can be
    /// fetched now (apt's own daily download counts as fresh too; never on a metered connection).
    async fn lists_are_due(&self) -> bool {
        files::lists_age() >= (Prefs::load().check_every * 3600) as f64
            && self.refresh_tried.is_none_or(|t| t.elapsed() >= REFRESH_RETRY)
            && !files::apt_busy()
            && bus::network_ok().await
    }

    /// Counts the pending updates; `fresh`: download fresh lists first.
    fn count_pending(&mut self, fresh: bool) {
        if self.counting {
            return;
        }
        self.counting = true;
        if fresh {
            self.refresh_tried = Some(Instant::now());
            self.ask(&["pending", "--refresh"], Event::Pending);
        } else {
            self.ask(&["pending"], Event::Pending);
        }
    }

    /// Every quarter of an hour: is it time to look for new updates?
    async fn tick(&mut self) {
        let every = Duration::from_secs(Prefs::load().check_every * 3600);
        let due = self.lists_are_due().await;
        if due || self.counted.is_none_or(|t| t.elapsed() >= every) {
            self.count_pending(due);
        }
    }

    async fn check_restart(&mut self) {
        let packages = files::restart_needed();
        if packages != self.restart {
            self.restart = packages.clone();
            self.refresh_icon().await;
        }
        let Some(packages) = packages else { return };
        let boot = files::boot_id();
        if self.state.get("restart_notified_boot") != boot {
            self.state.set("restart_notified_boot", &boot);
            self.notify("Restart when convenient", &restart_text(&packages), "system-reboot-symbolic", "updates").await;
        }
    }

    /// Returns false while an update run is still going (try again shortly).
    fn check_history(&mut self) -> bool {
        if files::apt_busy() {
            return false;
        }
        if !self.reading_history {
            self.reading_history = true;
            let since = self.state.get("last_seen_run").to_string();
            self.ask(&["installed", &since], Event::History);
        }
        true
    }

    async fn on_history(&mut self, answer: Option<Value>) {
        self.reading_history = false;
        let Some(answer) = answer else { return };
        let Some(newest) = answer["newest"].as_str() else { return }; // nothing was ever installed
        let first_time = self.state.get("last_seen_run").is_empty(); // then: only remember where we are
        self.state.set("last_seen_run", newest);
        let names: Vec<&str> = answer["names"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        if !first_time && !names.is_empty() && Prefs::load().notify_installed {
            let (title, body) = installed_text(&names);
            self.notify(&title, &body, "software-update-available-symbolic", "history").await;
        }
        self.count_pending(false);
    }

    async fn on_pending(&mut self, answer: Option<Value>) {
        self.counting = false;
        self.counted = Some(Instant::now());
        if let Some(count) = answer.as_ref().and_then(|a| a["pending"].as_u64()) {
            self.pending = count;
            self.refresh_icon().await;
        }
    }

    async fn on_release(&mut self, answer: Option<Value>) {
        let answer = answer.unwrap_or_default();
        self.release = answer["release"].as_str().map(str::to_string);
        self.refresh_icon().await;
        let Some(version) = self.release.clone() else { return };
        let last_time: u64 = self.state.get("release_notified_time").parse().unwrap_or(0);
        if version == self.state.get("release_notified_version") && files::now().saturating_sub(last_time) < RELEASE_REMIND {
            return;
        }
        self.state.set("release_notified_version", &version);
        self.state.set("release_notified_time", &files::now().to_string());
        let body = release_text(answer["current"].as_str(), answer["supported_until"].as_str());
        self.notify(&format!("Ubuntu {version} is available"), &body, "software-update-urgent-symbolic", "updates").await;
    }

    async fn on_firmware(&mut self, answer: Option<Value>) {
        let Some(answer) = answer else { return };
        let Some((fresh, told)) = new_firmware(&answer, self.state.get("firmware_notified")) else { return };
        self.state.set("firmware_notified", &told);
        let (title, body, icon) = firmware_text(&fresh);
        self.notify(&title, &body, icon, "firmware").await;
    }
}

/// A firmware update to tell about.
#[derive(Debug, PartialEq)]
struct Firmware {
    name: String,
    version: String,
    urgent: bool,
}

/// The updates not told about yet, and what to remember from now on (None: nothing new).
/// Those told about stay remembered while they are away, so a dock that is plugged in again
/// does not bring its old news with it.
fn new_firmware(answer: &Value, told: &str) -> Option<(Vec<Firmware>, String)> {
    let mut told: Vec<&str> = told.split_whitespace().collect();
    let mut fresh = Vec::new();
    for update in answer["updates"].as_array()? {
        let Some(key) = update["key"].as_str().filter(|key| !key.is_empty() && !told.contains(key)) else { continue };
        told.push(key);
        let text = |field: &str| update[field].as_str().unwrap_or_default().to_string();
        fresh.push(Firmware { name: text("name"), version: text("version"), urgent: update["urgent"] == true });
    }
    let kept = &told[told.len().saturating_sub(FIRMWARE_KEPT)..];
    (!fresh.is_empty()).then(|| (fresh, kept.join(" ")))
}

/// Title, text and icon of the notification.
fn firmware_text(fresh: &[Firmware]) -> (String, String, &'static str) {
    let urgent = fresh.iter().any(|update| update.urgent);
    let kind = if urgent { "Important firmware" } else { "Firmware" };
    let (title, what) = match fresh {
        [one] => (format!("{kind} update available"), format!("{} {}", one.name, one.version)),
        many => (format!("{kind} updates available"), many.iter().map(|update| update.name.as_str()).collect::<Vec<_>>().join(", ")),
    };
    let icon = if urgent { "software-update-urgent-symbolic" } else { "software-update-available-symbolic" };
    let it = if fresh.len() == 1 { "it" } else { "them" };
    (title, format!("{what}. Click to see {it}; nothing is installed until you choose to."), icon)
}

fn restart_text(packages: &[String]) -> String {
    let what = if packages.is_empty() { String::new() } else { format!(" {}", packages.join(", ")) };
    format!("To finish updating{what}. Everything keeps working until then; your next shutdown or restart is enough.")
}

fn installed_text(names: &[&str]) -> (String, String) {
    let title = if names.len() == 1 { "1 package updated".to_string() } else { format!("{} packages updated", names.len()) };
    let mut shown = names[..names.len().min(5)].join(", ");
    if names.len() > 5 {
        shown += &format!(" and {} more", names.len() - 5);
    }
    (title, shown)
}

fn release_text(current: Option<&str>, supported_until: Option<&str>) -> String {
    match (current, supported_until) {
        (Some(current), Some(until)) => format!("You have Ubuntu {current}, supported until {until}. Click to upgrade."),
        _ => "Click to upgrade.".to_string(),
    }
}

/// Starts a program of its own and forgets it (but collects it when it ends, to leave no zombie).
fn run_apart(mut command: Command) {
    match command.spawn() {
        Ok(mut child) => {
            tokio::spawn(async move {
                let _ = child.wait().await;
            });
        }
        Err(e) => eprintln!("could not start {:?}: {e}", command.as_std().get_program()),
    }
}

/// A program installed next to this one (or named by a variable, for tests).
fn beside(name: &str, variable: &str) -> PathBuf {
    if let Some(path) = std::env::var_os(variable) {
        return PathBuf::from(path);
    }
    let here = std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from));
    here.unwrap_or_else(|| PathBuf::from("/usr/local/lib/updates-app/bin")).join(name)
}

/// Tells the loop when apt, Flatpak or your preferences wrote something.
async fn watch_files(events: UnboundedSender<Event>) -> std::io::Result<()> {
    let mask = WatchMask::MODIFY | WatchMask::CLOSE_WRITE | WatchMask::CREATE | WatchMask::MOVED_TO | WatchMask::ATTRIB;
    let prefs = files::prefs_path();
    let prefs_dir = prefs.parent().unwrap_or(&prefs).to_path_buf();
    std::fs::create_dir_all(&prefs_dir)?;
    let log_dir = std::env::var("UPDATES_APT_LOG_DIR").unwrap_or_else(|_| "/var/log/apt".into());

    let watcher = Inotify::init()?;
    // apt writes its history log after every update run.
    let apt = watcher.watches().add(&log_dir, mask).ok();
    // Flatpak touches a file here after every install, update or removal.
    let flatpak = watcher.watches().add("/var/lib/flatpak", mask).ok();
    // The window saves your preferences here.
    let saved = watcher.watches().add(&prefs_dir, mask).ok();

    let mut changes = watcher.into_event_stream([0u8; 2048])?;
    while let Some(change) = changes.next().await {
        let change = change?;
        let name = change.name.as_deref().and_then(|n| n.to_str()).unwrap_or_default();
        let here = Some(&change.wd);
        let event = if here == apt.as_ref() && name == "history.log" {
            Event::Installed(Duration::from_secs(15))
        } else if here == flatpak.as_ref() && name == ".changed" {
            // Flatpak updates its apps one by one: wait until it has been quiet for a minute.
            Event::Installed(Duration::from_secs(60))
        } else if here == saved.as_ref() && prefs.file_name().and_then(|n| n.to_str()) == Some(name) {
            Event::PrefsSaved
        } else {
            continue;
        };
        if events.send(event).is_err() {
            break;
        }
    }
    Ok(())
}

/// Waits for a moment that may not be set (then: forever).
async fn until(moment: Option<Instant>) {
    match moment {
        Some(moment) => sleep_until(moment).await,
        None => std::future::pending().await,
    }
}

/// `updates-tray --status`: what the icon sees right now, for checking an installation.
async fn print_status() {
    let prefs = Prefs::load();
    let state = State::load();
    let window = beside("software-updater", "UPDATES_APP");
    let check = beside("updates-check", "UPDATES_CHECK");
    let found = |path: &PathBuf| if path.exists() { "" } else { "  (MISSING)" };
    println!("updates-tray {}", env!("CARGO_PKG_VERSION"));
    println!("window:            {}{}", window.display(), found(&window));
    println!("checks:            {}{}", check.display(), found(&check));
    println!("preferences:       {}", files::prefs_path().display());
    println!("  icon only when needed: {}", prefs.icon_only_when_needed);
    println!("  notify when installed: {}", prefs.notify_installed);
    println!("  look for updates every {} h", prefs.check_every);
    println!("lists fetched:     {:.1} h ago", files::lists_age() / 3600.0);
    println!("apt at work:       {}", files::apt_busy());
    println!("network for lists: {}", if bus::network_ok().await { "yes" } else { "no (offline or metered)" });
    println!("restart needed:    {}", files::restart_needed().map_or("no".to_string(), |p| format!("yes {p:?}")));
    println!("last update run seen: {}", state.get("last_seen_run"));
    println!("firmware updates told about: {}", Some(state.get("firmware_notified")).filter(|told| !told.is_empty()).unwrap_or("none yet"));
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--status") => return Ok(print_status().await),
        Some("--version") => return Ok(println!("updates-tray {}", env!("CARGO_PKG_VERSION"))),
        Some(other) => return Err(format!("unknown option {other} (there are: --status, --version)").into()),
    }
    // A test copy can run next to the real icon.
    let test = std::env::var_os("UPDATES_TRAY_TEST").is_some();
    let bus = zbus::Connection::session().await?;
    let name = if test { "local.Updates.TrayTest" } else { "local.Updates.Tray" };
    // One icon only. When the icon is restarted, the old one may still be on its way out:
    // give it a few seconds to let go of the name before deciding this is a second copy.
    let mut tries = 0;
    loop {
        let mine = bus.request_name_with_flags(name, zbus::fdo::RequestNameFlags::DoNotQueue.into()).await;
        if matches!(mine, Ok(zbus::fdo::RequestNameReply::PrimaryOwner)) {
            break;
        }
        tries += 1;
        if tries > NAME_TRIES {
            return Ok(()); // started twice: nothing to do
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let (events, mut inbox) = unbounded_channel();
    let icon = Icon {
        id: if test { "local-updates-test" } else { "local-updates" }.into(),
        look: Look::checking(),
        events: events.clone(),
    };
    // (At login this may start before the top bar is ready for icons: wait for it, don't give up.)
    let tray = icon.assume_sni_available(true).spawn().await?;

    let mut app = App {
        events: events.clone(),
        bus: bus.clone(),
        tray,
        state: State::load(),
        look: Look::checking(),
        window: beside("software-updater", "UPDATES_APP"),
        check: beside("updates-check", "UPDATES_CHECK"),
        pending: 0,
        restart: None,
        release: None,
        counting: false,
        reading_history: false,
        counted: None,
        refresh_tried: None,
        clicks: HashMap::new(),
    };
    app.refresh_icon().await;

    let notifications = events.clone();
    tokio::spawn(async move {
        if let Err(e) = bus::watch_notifications(bus, notifications).await {
            eprintln!("cannot hear clicks on notifications: {e}");
        }
    });
    tokio::spawn(async move {
        if let Err(e) = watch_files(events).await {
            eprintln!("cannot watch for finished updates: {e}");
        }
    });

    let delay = std::env::var("UPDATES_TRAY_DELAY").ok().and_then(|s| s.parse().ok()).unwrap_or(20);
    let start = Instant::now();
    let mut first_checks = Some(start + Duration::from_secs(delay));
    let mut first_release = None;
    let mut first_firmware = None;
    let mut history_due = None;
    let mut prefs_due = None;
    let mut ticks = interval_at(start + TICK, TICK);
    let mut restart_checks = interval_at(start + RESTART_EVERY, RESTART_EVERY);
    let mut release_checks = interval_at(start + RELEASE_EVERY, RELEASE_EVERY);
    let mut firmware_checks = interval_at(start + FIRMWARE_EVERY, FIRMWARE_EVERY);
    for timer in [&mut ticks, &mut restart_checks, &mut release_checks, &mut firmware_checks] {
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    }
    let mut asked_to_stop = signal(SignalKind::terminate())?;
    let mut interrupted = signal(SignalKind::interrupt())?;

    loop {
        tokio::select! {
            Some(event) = inbox.recv() => match event {
                Event::Open(page, token) => app.open_window(page, token),
                Event::Restart => {
                    let mut ask = Command::new("gnome-session-quit");
                    ask.arg("--reboot").stdin(Stdio::null());
                    run_apart(ask);
                }
                Event::Notification { id, clicked } => {
                    if let (Some(page), true) = (app.clicks.remove(&id), clicked) {
                        app.open_window(page, None);
                    }
                }
                Event::Installed(wait) => history_due = Some(Instant::now() + wait),
                Event::PrefsSaved => prefs_due = Some(Instant::now() + Duration::from_millis(300)),
                Event::Pending(answer) => app.on_pending(answer).await,
                Event::History(answer) => app.on_history(answer).await,
                Event::Release(answer) => app.on_release(answer).await,
                Event::Firmware(answer) => app.on_firmware(answer).await,
            },
            _ = until(first_checks) => {
                first_checks = None;
                first_release = Some(Instant::now() + Duration::from_secs(120));
                first_firmware = Some(Instant::now() + Duration::from_secs(if files::demo() { 2 } else { 180 }));
                app.check_restart().await;
                let fresh = app.lists_are_due().await;
                app.count_pending(fresh);
                history_due = Some(Instant::now());
            }
            _ = until(first_release) => {
                first_release = None;
                app.ask(&["release"], Event::Release);
            }
            _ = until(first_firmware) => {
                first_firmware = None;
                app.ask(&["firmware"], Event::Firmware);
            }
            _ = until(history_due) => {
                // (An update run is still going: look again when it has had time to end.)
                history_due = if app.check_history() { None } else { Some(Instant::now() + Duration::from_secs(15)) };
            }
            _ = until(prefs_due) => {
                prefs_due = None;
                app.refresh_icon().await;
            }
            _ = ticks.tick() => app.tick().await,
            _ = restart_checks.tick() => app.check_restart().await,
            _ = release_checks.tick() => app.ask(&["release"], Event::Release),
            _ = firmware_checks.tick() => app.ask(&["firmware"], Event::Firmware),
            _ = asked_to_stop.recv() => break,
            _ = interrupted.recv() => break,
        }
    }
    app.tray.shutdown().await; // take the icon away before leaving
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_was_installed() {
        assert_eq!(installed_text(&["firefox"]), ("1 package updated".into(), "firefox".into()));
        let seven = ["a", "b", "c", "d", "e", "f", "g"];
        assert_eq!(installed_text(&seven), ("7 packages updated".into(), "a, b, c, d, e and 2 more".into()));
        assert_eq!(installed_text(&seven[..5]).1, "a, b, c, d, e");
    }

    #[test]
    fn tells_about_each_firmware_update_once() {
        let update = |key: &str, name: &str, urgent: bool| serde_json::json!({"key": key, "name": name, "version": key.split('/').nth(1), "urgent": urgent});
        let both = serde_json::json!({"updates": [update("a/F.26", "System Firmware", true), update("d/1.5", "USB-C Dock", false)]});
        let (fresh, told) = new_firmware(&both, "").unwrap();
        assert_eq!((fresh.len(), told.as_str()), (2, "a/F.26 d/1.5"));
        assert_eq!(firmware_text(&fresh), ("Important firmware updates available".into(), "System Firmware, USB-C Dock. Click to see them; nothing is installed until you choose to.".into(), "software-update-urgent-symbolic"));
        // Not again, nor when the dock was away in between; but a newer version is news.
        assert_eq!(new_firmware(&both, &told), None);
        assert_eq!(new_firmware(&serde_json::json!({"updates": []}), &told), None);
        let (fresh, told) = new_firmware(&serde_json::json!({"updates": [update("d/1.6", "USB-C Dock", false)]}), &told).unwrap();
        assert_eq!(told, "a/F.26 d/1.5 d/1.6");
        assert_eq!(firmware_text(&fresh), ("Firmware update available".into(), "USB-C Dock 1.6. Click to see it; nothing is installed until you choose to.".into(), "software-update-available-symbolic"));
        // An answer that is none; and the memory does not grow for ever.
        assert_eq!(new_firmware(&Value::Null, ""), None);
        let long: Vec<String> = (0..60).map(|n| format!("x/{n}")).collect();
        let (_, told) = new_firmware(&both, &long.join(" ")).unwrap();
        assert!(told.split(' ').count() == FIRMWARE_KEPT && told.ends_with("a/F.26 d/1.5"));
    }

    #[test]
    fn restart_and_release_texts() {
        assert_eq!(restart_text(&[]), "To finish updating. Everything keeps working until then; your next shutdown or restart is enough.");
        assert!(restart_text(&["dbus-broker".into(), "linux-image".into()]).starts_with("To finish updating dbus-broker, linux-image. "));
        assert_eq!(release_text(Some("26.10"), Some("15 July 2027")), "You have Ubuntu 26.10, supported until 15 July 2027. Click to upgrade.");
        assert_eq!(release_text(None, None), "Click to upgrade.");
    }
}
