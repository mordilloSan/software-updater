//! The helper as a service on the system bus: local.Updates.Helper, with one method,
//! Run(command: as), that takes one command of USAGE.
//!
//! The bus starts it when the app first calls it (local.Updates.Helper.service), and it ends
//! by itself a minute after its last call. Before a command runs, polkit is asked whether the
//! caller may (it shows the password dialog): one rule per kind of command, in
//! local.Updates.policy.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gio::{BusNameOwnerFlags, BusType, DBusCallFlags, DBusConnection, DBusNodeInfo};
use glib::variant::ToVariant;
use glib::VariantTy;

use crate::Stop;

pub const NAME: &str = "local.Updates.Helper";
const PATH: &str = "/local/Updates/Helper";
const INTERFACE: &str = r#"<node>
  <interface name="local.Updates.Helper">
    <method name="Run">
      <arg name="command" type="as" direction="in"/>
    </method>
  </interface>
</node>"#;

/// The errors a caller gets (the app tells them apart by these names).
const NOT_AUTHORIZED: &str = "local.Updates.Helper.Error.NotAuthorized";
const NOT_A_COMMAND: &str = "local.Updates.Helper.Error.NotACommand";
const FAILED: &str = "local.Updates.Helper.Error.Failed";

/// It ends this long after its last call.
const IDLE: Duration = Duration::from_secs(60);

/// One command at a time (two callers, or two windows, never change the system at once).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The polkit rule (local.Updates.policy) a command needs; None: not a command.
pub fn rule(command: &str) -> Option<&'static str> {
    match command {
        "security" | "deb" | "flatpak" | "battery" => Some("local.Updates.change-settings"),
        "official" | "repo-enable" | "repo-remove" | "ppa-add" | "repo-add" | "key-remove" => Some("local.Updates.change-sources"),
        "hold" | "unhold" | "skip" | "unskip" | "flatpak-hold" | "flatpak-release" => Some("local.Updates.hold-back"),
        "kernel-remove" | "kernel-install" | "clean-cache" | "autoremove" | "purge-leftovers" | "fix-broken" => Some("local.Updates.change-packages"),
        _ => None,
    }
}

/// Asks polkit whether the caller (its name on the bus) may; polkit shows the password dialog
/// to the caller's session and answers when that is done, however long it takes.
fn allowed(bus: &DBusConnection, caller: &str, rule: &str) -> Result<bool, glib::Error> {
    const ALLOW_THE_DIALOG: u32 = 1;
    let subject = ("system-bus-name", HashMap::from([("name", caller.to_variant())]));
    let question = (subject, rule, HashMap::<&str, &str>::new(), ALLOW_THE_DIALOG, "").to_variant();
    let answer = bus.call_sync(
        Some("org.freedesktop.PolicyKit1"),
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
        "CheckAuthorization",
        Some(&question),
        Some(VariantTy::new("((bba{ss}))").expect("a valid type")),
        DBusCallFlags::NONE,
        i32::MAX,
        gio::Cancellable::NONE,
    )?;
    Ok(answer.child_value(0).child_value(0).get::<bool>() == Some(true))
}

/// One call from start to end: is it a command, may the caller, then the command itself.
/// An error is (its name on the bus, what to tell the person).
fn serve(bus: &DBusConnection, caller: Option<String>, command: Option<Vec<String>>) -> Result<(), (&'static str, String)> {
    let not_a_command = || (NOT_A_COMMAND, "The updates helper does not know this command.".to_string());
    let command = command.ok_or_else(not_a_command)?;
    let args: Vec<&str> = command.iter().map(String::as_str).collect();
    let rule = args.first().and_then(|name| rule(name)).ok_or_else(not_a_command)?;
    let caller = caller.ok_or((NOT_AUTHORIZED, "The caller has no name on the bus.".to_string()))?;
    match allowed(bus, &caller, rule) {
        Ok(true) => {}
        Ok(false) => return Err((NOT_AUTHORIZED, "Not changed: authentication was cancelled.".to_string())),
        Err(e) => return Err((NOT_AUTHORIZED, format!("Could not ask for permission: {}", e.message()))),
    }
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    match crate::act(&args) {
        Ok(()) => Ok(()),
        Err(Stop::Because(why)) => Err((FAILED, why)),
        Err(Stop::Usage) => Err(not_a_command()),
    }
}

/// Runs the service until it has been idle for a while. Err: it could not take its name.
pub fn run() -> Result<(), String> {
    let interface = DBusNodeInfo::for_xml(INTERFACE).ok().and_then(|node| node.lookup_interface(NAME)).ok_or("the interface could not be read")?;
    let main_loop = glib::MainLoop::new(None, false);
    // (calls being served now, and when the last one ended)
    let busy = Rc::new(Cell::new(0u32));
    let last = Rc::new(Cell::new(Instant::now()));
    let lost = Rc::new(Cell::new(false));

    let on_bus = {
        let (busy, last, lost, main_loop) = (busy.clone(), last.clone(), lost.clone(), main_loop.clone());
        move |bus: DBusConnection, _: &str| {
            let (busy, last) = (busy.clone(), last.clone());
            let registered = bus
                .register_object(PATH, &interface)
                .method_call(move |bus, caller, _path, _interface, _method, values, invocation| {
                    let caller = caller.map(str::to_string);
                    let command = values.get::<(Vec<String>,)>().map(|(command,)| command);
                    busy.set(busy.get() + 1);
                    let (busy, last) = (busy.clone(), last.clone());
                    // The command runs on another thread: the password dialog and apt take their time.
                    glib::spawn_future_local(async move {
                        let served = gio::spawn_blocking(move || serve(&bus, caller, command)).await;
                        match served {
                            Ok(Ok(())) => invocation.return_value(None),
                            Ok(Err((name, why))) => invocation.return_dbus_error(name, &why),
                            Err(_) => invocation.return_dbus_error(FAILED, "The updates helper stopped unexpectedly."),
                        }
                        busy.set(busy.get() - 1);
                        last.set(Instant::now());
                    });
                })
                .build();
            if registered.is_err() {
                lost.set(true);
                main_loop.quit();
            }
        }
    };
    let on_lost = {
        let (lost, main_loop) = (lost.clone(), main_loop.clone());
        move |_: Option<DBusConnection>, _: &str| {
            lost.set(true);
            main_loop.quit();
        }
    };
    let owner = gio::bus_own_name(BusType::System, NAME, BusNameOwnerFlags::NONE, on_bus, |_, _| {}, on_lost);

    {
        let main_loop = main_loop.clone();
        glib::timeout_add_seconds_local(10, move || {
            if busy.get() == 0 && last.get().elapsed() >= IDLE {
                main_loop.quit();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }
    main_loop.run();
    gio::bus_unown_name(owner);
    if lost.get() { Err(format!("could not take the name {NAME} on the system bus")) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interface_reads() {
        let node = DBusNodeInfo::for_xml(INTERFACE).unwrap();
        assert!(node.lookup_interface(NAME).is_some());
    }

    #[test]
    fn every_command_has_a_rule() {
        let commands = ["security", "deb", "flatpak", "battery", "official", "repo-enable", "repo-remove", "ppa-add", "repo-add", "key-remove", "hold", "unhold", "skip", "unskip", "flatpak-hold", "flatpak-release", "kernel-remove", "kernel-install", "clean-cache", "autoremove", "purge-leftovers", "fix-broken"];
        for command in commands {
            assert!(rule(command).is_some(), "{command}");
            // (and the helper lists it)
            assert!(crate::USAGE.contains(command), "{command}");
        }
        assert_eq!(rule("rm"), None);
        assert_eq!(rule(""), None);
    }

    /// The rules the helper asks for are the ones the policy file has, no more and no fewer.
    #[test]
    fn the_policy_file_has_the_rules() {
        let policy = include_str!("../local.Updates.policy");
        let named: Vec<&str> = policy.split("<action id=\"").skip(1).filter_map(|rest| rest.split('"').next()).collect();
        let mut asked = vec![rule("battery").unwrap(), rule("ppa-add").unwrap(), rule("hold").unwrap(), rule("autoremove").unwrap()];
        asked.sort();
        let mut named_sorted = named.clone();
        named_sorted.sort();
        assert_eq!(asked, named_sorted);
    }
}
