//! Firmware: the programs inside the computer's own parts (the system firmware some call the
//! BIOS, a drive, a dock). The system's firmware service (fwupd) knows the parts and fetches
//! the makers' updates; it is asked through its own command, `fwupdmgr`, which every Ubuntu
//! desktop has. Nothing here runs unless the Firmware page is opened; that a new update has
//! appeared is noticed by the top-bar icon (../core/src/check.rs, ../tray).

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::Value;

use crate::common::{demo, Step};

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub version: String,
    /// An update is finished at the next restart.
    pub restart: bool,
    /// Its maker publishes updates through the service.
    pub covered: bool,
    pub update: Option<Update>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub version: String,
    /// One line on what it brings.
    pub summary: String,
    pub size: u64,
    /// Its maker marks it as important for safety.
    pub urgent: bool,
}

/// False when this computer has no firmware service to ask.
pub fn available() -> bool {
    demo() || std::path::Path::new("/usr/bin/fwupdmgr").exists()
}

/// The parts whose firmware can be updated here, those with an update first.
/// Waits for the answer (well under a second): call it from a worker thread.
pub fn read() -> Result<Vec<Device>, String> {
    if demo() {
        std::thread::sleep(Duration::from_millis(300));
        return Ok(devices_from(DEMO_DEVICES, DEMO_UPDATES));
    }
    let devices = ask(&["get-devices", "--json"])?;
    // (With nothing to update the command may end "unsuccessfully": that is not a failure.)
    let updates = ask(&["get-updates", "--json"]).unwrap_or_default();
    Ok(devices_from(&devices, &updates))
}

/// Fetches the makers' current list of updates (a small download), then reads again.
pub fn check_again() -> Result<Vec<Device>, String> {
    if !demo() {
        // (Refusing because the list is fresh enough is fine too.)
        let _ = ask(&["refresh", "--json"]);
    }
    read()
}

fn ask(arguments: &[&str]) -> Result<String, String> {
    let out = Command::new("fwupdmgr")
        .args(arguments)
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("fwupdmgr: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() || text.trim_start().starts_with('{') {
        Ok(text)
    } else {
        Err(reason(&String::from_utf8_lossy(&out.stderr)))
    }
}

fn reason(complaint: &str) -> String {
    complaint.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or("The firmware service did not answer.").trim().to_string()
}

/// From the service's two answers (its devices, and the devices that have updates).
fn devices_from(devices: &str, updates: &str) -> Vec<Device> {
    let list = |text: &str| -> Vec<Value> {
        let parsed: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        parsed["Devices"].as_array().cloned().unwrap_or_default()
    };
    let with_updates = list(updates);
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_string();
    let mut found: Vec<Device> = Vec::new();
    for device in list(devices) {
        let flags: Vec<&str> = device["Flags"].as_array().map(|flags| flags.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
        let (id, name) = (text(&device["DeviceId"]), text(&device["Name"]));
        if id.is_empty() || name.is_empty() || !flags.contains(&"updatable") {
            continue;
        }
        // The first release listed is the newest: the one an update goes to.
        let newest = with_updates.iter().find(|other| other["DeviceId"].as_str() == Some(&id)).and_then(|other| other["Releases"].get(0).cloned());
        let update = newest.map(|release| {
            let summary = match text(&release["Summary"]) {
                summary if summary.is_empty() => first_sentence(&text(&release["Description"])),
                summary => summary,
            };
            Update {
                version: text(&release["Version"]),
                summary,
                size: release["Size"].as_u64().unwrap_or(0),
                urgent: matches!(release["Urgency"].as_str(), Some("high" | "critical")),
            }
        });
        found.push(Device {
            id,
            name,
            vendor: text(&device["Vendor"]),
            version: text(&device["Version"]),
            restart: flags.contains(&"needs-reboot"),
            covered: flags.contains(&"supported") || update.is_some(),
            update,
        });
    }
    found.sort_by(|a, b| (a.update.is_none(), !a.covered, a.name.to_lowercase()).cmp(&(b.update.is_none(), !b.covered, b.name.to_lowercase())));
    found
}

/// The makers write a few paragraphs (with <p> and <li> marks): their first sentence, plain.
fn first_sentence(description: &str) -> String {
    let mut plain = String::new();
    let mut in_mark = false;
    for letter in description.chars() {
        match letter {
            '<' => in_mark = true,
            '>' => {
                in_mark = false;
                plain.push(' ');
            }
            _ if !in_mark => plain.push(letter),
            _ => {}
        }
    }
    let plain = plain.split_whitespace().collect::<Vec<_>>().join(" ");
    match plain.find(". ") {
        Some(end) => plain[..=end].to_string(),
        None => plain,
    }
}

/// Starts updating one device on its own thread. The last step is always `Done`.
pub fn start(device: &Device) -> Receiver<Step> {
    let (tell, steps) = mpsc::channel();
    let id = device.id.clone();
    std::thread::spawn(move || {
        let result = if demo() {
            for (percent, doing) in (0..=100).step_by(4).map(|p| (p, if p < 40 { "Downloading" } else { "Writing" })) {
                let _ = tell.send(Step::Doing(doing.to_string()));
                let _ = tell.send(Step::Percent(percent));
                std::thread::sleep(Duration::from_millis(60));
            }
            Ok(())
        } else {
            update(&id, &tell)
        };
        let _ = tell.send(Step::Done(result));
    });
    steps
}

fn update(id: &str, tell: &mpsc::Sender<Step>) -> Result<(), String> {
    let mut child = Command::new("fwupdmgr")
        .args(["update", id, "--assume-yes", "--no-reboot-check"])
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("fwupdmgr: {e}"))?;
    if let Some(out) = child.stdout.take() {
        // (It redraws one line as it goes: the pieces between line ends and carriage returns.)
        for piece in BufReader::new(out).split(b'\r').map_while(Result::ok) {
            for line in String::from_utf8_lossy(&piece).lines() {
                if let Some((doing, percent)) = progress(line) {
                    let _ = tell.send(Step::Doing(doing));
                    if let Some(percent) = percent {
                        let _ = tell.send(Step::Percent(percent));
                    }
                }
            }
        }
    }
    let mut complaint = String::new();
    if let Some(mut err) = child.stderr.take() {
        let _ = std::io::Read::read_to_string(&mut err, &mut complaint);
    }
    match child.wait() {
        Ok(status) if status.success() => Ok(()),
        Ok(_) => Err(reason(&complaint)),
        Err(e) => Err(format!("fwupdmgr: {e}")),
    }
}

/// "Downloading…             [*********     ] 45%" or "Writing…: 45%" -> ("Downloading", 45).
fn progress(line: &str) -> Option<(String, Option<u32>)> {
    let line = line.trim();
    let doing: String = line.chars().take_while(|c| c.is_alphabetic() || *c == ' ').collect();
    let doing = doing.trim();
    if doing.is_empty() || doing.len() > 40 {
        return None;
    }
    let percent = line.strip_suffix('%').and_then(|rest| rest.rsplit(|c: char| !c.is_ascii_digit()).next()).and_then(|digits| digits.parse().ok());
    Some((doing.to_string(), percent.filter(|p| *p <= 100)))
}

const DEMO_DEVICES: &str = r#"{"Devices": [
 {"Name": "System Firmware", "DeviceId": "aaa1", "Vendor": "HP", "Version": "F.24", "Flags": ["internal", "updatable", "supported", "needs-reboot"]},
 {"Name": "Example SSD 1TB", "DeviceId": "aaa2", "Vendor": "Example Storage", "Version": "W0824A0", "Flags": ["internal", "updatable", "needs-reboot"]},
 {"Name": "UEFI dbx", "DeviceId": "aaa3", "Vendor": "Microsoft", "Version": "20260402", "Flags": ["internal", "updatable", "supported", "needs-reboot"]},
 {"Name": "USB-C Dock", "DeviceId": "aaa4", "Vendor": "Example", "Version": "1.0.3", "Flags": ["updatable", "supported"]},
 {"Name": "Radeon Graphics", "DeviceId": "aaa5", "Vendor": "AMD", "Version": "19", "Flags": ["internal"]},
 {"DeviceId": "aaa6", "Flags": ["updatable"]}
]}"#;

const DEMO_UPDATES: &str = r#"{"Devices": [
 {"Name": "System Firmware", "DeviceId": "aaa1", "Releases": [
   {"Version": "F.26", "Summary": "", "Description": "<p>Fixes a security issue in the keyboard controller. Also improves charging.</p>", "Size": 12582912, "Urgency": "high"},
   {"Version": "F.25", "Summary": "Older", "Size": 1, "Urgency": "low"}]},
 {"Name": "USB-C Dock", "DeviceId": "aaa4", "Releases": [
   {"Version": "1.0.5", "Summary": "Better display detection", "Size": 734003, "Urgency": "low"}]}
]}"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_devices_and_their_updates() {
        let devices = devices_from(DEMO_DEVICES, DEMO_UPDATES);
        let names: Vec<&str> = devices.iter().map(|d| d.name.as_str()).collect();
        // with an update first, then up to date, then the ones no maker covers; nameless and fixed ones left out
        assert_eq!(names, ["System Firmware", "USB-C Dock", "UEFI dbx", "Example SSD 1TB"]);
        let system = &devices[0];
        assert_eq!((system.vendor.as_str(), system.version.as_str(), system.restart, system.covered), ("HP", "F.24", true, true));
        let update = system.update.as_ref().unwrap();
        assert_eq!((update.version.as_str(), update.size, update.urgent), ("F.26", 12_582_912, true));
        assert_eq!(update.summary, "Fixes a security issue in the keyboard controller.");
        let dock = &devices[1];
        assert_eq!((dock.restart, dock.update.as_ref().unwrap().summary.as_str(), dock.update.as_ref().unwrap().urgent), (false, "Better display detection", false));
        assert!(devices[2].update.is_none() && devices[2].covered);
        assert!(!devices[3].covered);
    }

    #[test]
    fn no_updates_or_no_answer() {
        assert_eq!(devices_from(DEMO_DEVICES, r#"{"Devices": []}"#).iter().filter(|d| d.update.is_some()).count(), 0);
        assert_eq!(devices_from(DEMO_DEVICES, "").len(), 4);
        assert!(devices_from("", "").is_empty());
        assert!(devices_from("not json", r#"{"Error": {"Message": "x"}}"#).is_empty());
    }

    #[test]
    fn progress_lines() {
        assert_eq!(progress("Downloading…             [*********     ] 45%"), Some(("Downloading".to_string(), Some(45))));
        assert_eq!(progress("Writing…: 100%"), Some(("Writing".to_string(), Some(100))));
        assert_eq!(progress("Waiting…"), Some(("Waiting".to_string(), None)));
        assert_eq!(progress("Successfully installed firmware"), Some(("Successfully installed firmware".to_string(), None)));
        assert_eq!(progress("   "), None);
        assert_eq!(progress("[****]"), None);
    }

    #[test]
    fn plain_first_sentence() {
        assert_eq!(first_sentence("<p>One thing. Another.</p><ul><li>x</li></ul>"), "One thing.");
        assert_eq!(first_sentence("<p>Only this</p>"), "Only this");
        assert_eq!(first_sentence(""), "");
        assert_eq!(reason("warning\nfailed: no such device\n\n"), "failed: no such device");
    }
}
