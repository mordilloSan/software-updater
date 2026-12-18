//! The checks the top-bar icon needs, each answered as one line of JSON.

use serde_json::{json, Value};

use crate::dates::{nice_day, Moment};
use crate::{backend, demo, history, run};

/// How many updates are waiting. `refresh`: fetch fresh lists first (if that fails, say
/// offline, count what is known).
pub fn pending(refresh: bool) -> Result<Value, String> {
    match backend::get_updates(refresh, |_| {}) {
        Ok(updates) => Ok(json!({"pending": updates.len(), "refreshed": refresh})),
        Err(why) if !refresh => Err(why),
        Err(_) => Ok(json!({"pending": backend::get_updates(false, |_| {})?.len(), "refreshed": false})),
    }
}

/// The newest update run, and what automatic updates installed after `since` (an empty
/// `since`, at the icon's first start, only says where we are).
pub fn installed(since: &str) -> Result<Value, String> {
    let since = if since.is_empty() { None } else { Some(Moment::parse(since).ok_or_else(|| format!("Invalid time: {since}"))?) };
    Ok(installed_from(&history::load(50), since))
}

fn installed_from(runs: &[history::Run], since: Option<Moment>) -> Value {
    let Some(newest) = runs.iter().map(|run| run.when).max() else { return json!({"newest": null, "names": []}) };
    let mut names: Vec<&str> = Vec::new();
    if let Some(since) = since {
        // (an update PackageKit ran with nobody asking is this app's own doing, too)
        let mut fresh: Vec<&history::Run> = runs.iter().filter(|run| run.when > since && (run.who == history::AUTOMATIC || (run.who == history::BUTTON && !run.requested))).collect();
        fresh.sort_by_key(|run| run.when);
        for run in fresh {
            // Flatpak: the apps, if any; else whatever was updated.
            let apps_only = run.upgraded.iter().any(|change| !change.runtime);
            for change in run.upgraded.iter().filter(|change| !apps_only || !change.runtime) {
                if !names.contains(&change.name.as_str()) {
                    names.push(&change.name);
                }
            }
        }
    }
    json!({"newest": newest.iso(), "names": names})
}

/// A newer Ubuntu release you can upgrade to, if any, and how long this one is supported.
pub fn release() -> Value {
    let version = backend::new_ubuntu_release();
    let support = backend::ubuntu_support_end();
    json!({"release": version, "current": support.as_ref().map(|s| &s.0), "supported_until": support.as_ref().map(|s| nice_day(&s.1))})
}

/// Firmware updates waiting for the parts of this computer. Asks the firmware service, which
/// fetches the makers' lists by its own timer: nothing is fetched or installed here.
pub fn firmware() -> Result<Value, String> {
    if demo() {
        return firmware_from(DEMO_FIRMWARE);
    }
    if !run::have("fwupdmgr") {
        return Ok(json!({"updates": []}));
    }
    let said = run::command(&["fwupdmgr", "get-updates", "--json"], 120);
    // (With nothing to update some versions end "unsuccessfully", but still answer.)
    firmware_from(&said.out).map_err(|why| said.last_error_line().unwrap_or(why))
}

/// From the service's answer: each part with an update, its newest version, and whether the
/// maker marks it as important. `key` names that update, to tell about it only once.
fn firmware_from(answer: &str) -> Result<Value, String> {
    let answer: Value = serde_json::from_str(answer).map_err(|_| "The firmware service did not answer.".to_string())?;
    let devices = answer["Devices"].as_array().ok_or("The firmware service could not say.")?;
    let updates: Vec<Value> = devices
        .iter()
        .filter_map(|device| {
            // (The first release listed is the newest: the one an update goes to.)
            let release = device["Releases"].get(0)?;
            let (id, name, version) = (device["DeviceId"].as_str()?, device["Name"].as_str()?.trim(), release["Version"].as_str()?.trim());
            let key: String = format!("{id}/{version}").chars().filter(|c| c.is_ascii_graphic()).collect();
            let urgent = matches!(release["Urgency"].as_str(), Some("high" | "critical"));
            (!name.is_empty()).then(|| json!({"key": key, "name": name, "version": version, "urgent": urgent}))
        })
        .collect();
    Ok(json!({"updates": updates}))
}

const DEMO_FIRMWARE: &str = r#"{"Devices": [
 {"Name": "System Firmware", "DeviceId": "aaa1", "Releases": [{"Version": "F.26", "Urgency": "high"}, {"Version": "F.25", "Urgency": "low"}]},
 {"Name": "USB-C Dock", "DeviceId": "aaa4", "Releases": [{"Version": "1.0.5", "Urgency": "low"}]}
]}"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Change, Run, AUTOMATIC, BUTTON, TERMINAL};

    #[test]
    fn firmware_updates() {
        assert_eq!(
            firmware_from(DEMO_FIRMWARE).unwrap(),
            json!({"updates": [
                {"key": "aaa1/F.26", "name": "System Firmware", "version": "F.26", "urgent": true},
                {"key": "aaa4/1.0.5", "name": "USB-C Dock", "version": "1.0.5", "urgent": false},
            ]})
        );
        // Nothing to update; a part without a release; a version with odd characters.
        assert_eq!(firmware_from("{\n  \"Devices\": [\n  ]\n}").unwrap(), json!({"updates": []}));
        assert_eq!(firmware_from(r#"{"Devices": [{"Name": "X", "DeviceId": "b", "Releases": []}, {"DeviceId": "c"}]}"#).unwrap(), json!({"updates": []}));
        assert_eq!(firmware_from(r#"{"Devices": [{"Name": "X", "DeviceId": "b", "Releases": [{"Version": "1 beta"}]}]}"#).unwrap()["updates"][0]["key"], "b/1beta");
        // No answer is not "no updates".
        assert!(firmware_from("").is_err() && firmware_from(r#"{"Error": {"Message": "x"}}"#).is_err());
    }

    fn run(when: &str, who: &'static str, requested: bool, upgraded: &[(&str, bool)]) -> Run {
        let upgraded = upgraded.iter().map(|(name, runtime)| Change { name: name.to_string(), old: "1".into(), new: "2".into(), runtime: *runtime }).collect();
        Run { when: Moment::parse(when).unwrap(), who, command: String::new(), upgraded, installed: vec![], removed: vec![], requested, flatpak: false }
    }

    #[test]
    fn what_was_installed_since() {
        let runs = [
            run("2026-12-14 16:00:00", TERMINAL, true, &[("vim", false)]),
            run("2026-12-14 12:00:00", BUTTON, true, &[("gimp", false)]),
            run("2026-12-14 11:00:00", BUTTON, false, &[("curl", false), ("libc6", false)]),
            run("2026-12-14 06:00:00", AUTOMATIC, false, &[("org.gnome.Platform", true), ("org.gnome.Boxes", false)]),
            run("2026-12-14 05:00:00", AUTOMATIC, false, &[("org.x.Platform", true)]),
            run("2026-12-13 06:00:00", AUTOMATIC, false, &[("old", false)]),
            run("2026-12-14 07:00:00", AUTOMATIC, false, &[("libc6", false)]),
        ];
        let since = Moment::parse("2026-12-14T00:00:00");
        assert_eq!(installed_from(&runs, since).to_string(), r#"{"names":["org.x.Platform","org.gnome.Boxes","libc6","curl"],"newest":"2026-12-14T16:00:00"}"#);
        assert_eq!(installed_from(&runs, None).to_string(), r#"{"names":[],"newest":"2026-12-14T16:00:00"}"#);
        assert_eq!(installed_from(&[], since).to_string(), r#"{"names":[],"newest":null}"#);
    }
}
