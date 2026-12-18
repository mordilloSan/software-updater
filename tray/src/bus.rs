//! Talking to the desktop over D-Bus: notifications with a click action, and the network state.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::mpsc::UnboundedSender;
use zbus::zvariant::{OwnedValue, Value};
use zbus::Connection;

use crate::Event;

const NOTIFY: &str = "org.freedesktop.Notifications";
const NOTIFY_PATH: &str = "/org/freedesktop/Notifications";
const NM: &str = "org.freedesktop.NetworkManager";
const NM_PATH: &str = "/org/freedesktop/NetworkManager";
/// The Software Updater's desktop file: notifications carry its name and icon.
const DESKTOP_ID: &str = "local.SoftwareUpdater";

/// Shows a notification and gives back its number, to tell later which one was clicked.
pub async fn notify(bus: &Connection, title: &str, body: &str, icon: &str) -> zbus::Result<u32> {
    let hints = HashMap::from([("desktop-entry", Value::from(DESKTOP_ID))]);
    let message = ("Software Updater", 0u32, icon, title, body, ["default", "Open"].as_slice(), hints, -1i32);
    let reply = bus.call_method(Some(NOTIFY), NOTIFY_PATH, Some(NOTIFY), "Notify", &message).await?;
    reply.body().deserialize::<u32>()
}

/// Passes on clicks on our notifications (GNOME tells only the program that sent them).
pub async fn watch_notifications(bus: Connection, events: UnboundedSender<Event>) -> zbus::Result<()> {
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(NOTIFY)?
        .path(NOTIFY_PATH)?
        .build();
    let mut signals = zbus::MessageStream::for_match_rule(rule, &bus, Some(16)).await?;
    while let Some(Ok(signal)) = signals.next().await {
        let header = signal.header();
        let body = signal.body();
        let event = match header.member().map(|m| m.as_str()) {
            Some("ActionInvoked") => match body.deserialize::<(u32, &str)>() {
                Ok((id, action)) => Event::Notification { id, clicked: action == "default" },
                Err(_) => continue,
            },
            Some("NotificationClosed") => match body.deserialize::<(u32, u32)>() {
                Ok((id, _reason)) => Event::Notification { id, clicked: false },
                Err(_) => continue,
            },
            _ => continue,
        };
        if events.send(event).is_err() {
            break;
        }
    }
    Ok(())
}

/// True when fresh lists may be downloaded now: online, and not on a metered connection.
/// (If NetworkManager cannot be asked, the download is simply tried.)
pub async fn network_ok() -> bool {
    let ask = async {
        let bus = Connection::system().await.ok()?;
        let state = nm_number(&bus, "State").await?;
        let metered = nm_number(&bus, "Metered").await?;
        // State: 60 and 70 are "connected" beyond this computer. Metered: 1 = yes, 3 = probably.
        Some(state >= 60 && metered != 1 && metered != 3)
    };
    tokio::time::timeout(Duration::from_secs(5), ask).await.ok().flatten().unwrap_or(true)
}

async fn nm_number(bus: &Connection, property: &str) -> Option<u32> {
    let reply = bus
        .call_method(Some(NM), NM_PATH, Some("org.freedesktop.DBus.Properties"), "Get", &(NM, property))
        .await
        .ok()?;
    let value: OwnedValue = reply.body().deserialize().ok()?;
    u32::try_from(value).ok()
}
