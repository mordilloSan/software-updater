//! The Linux kernels on this computer, and other versions your sources offer.

use std::collections::HashMap;

use crate::backend::{ask_policies, dpkg_list, run_helper, Row};
use crate::{debver, demo, run};

#[derive(Clone, Debug, PartialEq)]
pub struct Kernel {
    /// "7.3.0-15-generic"
    pub release: String,
    /// Its package's version.
    pub version: String,
    /// Bytes on disk, all its packages together.
    pub size: u64,
    pub running: bool,
    pub newest: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    /// "7.3.0-11-generic"
    pub release: String,
    pub version: String,
    /// Newer than every installed kernel: it would start at the next restart.
    pub newer: bool,
}

/// What installing a kernel would do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// Bytes to download.
    pub download: u64,
    pub install: Vec<String>,
    /// Packages apt would remove for it.
    pub remove: Vec<String>,
}

/// The kernel in use right now ("7.3.0-15-generic").
pub fn running() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_string()
}

/// "7.3.0-15-generic" -> ("7.3.0-15", "generic"); None when it is not a kernel's release.
fn split_release(release: &str) -> Option<(&str, &str)> {
    let mut dashes = release.match_indices('-').map(|(at, _)| at);
    let (first, second) = (dashes.next()?, dashes.next()?);
    let numbers = |text: &str, count: usize| text.split('.').count() == count && text.split('.').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let flavour = &release[second + 1..];
    (numbers(&release[..first], 3) && numbers(&release[first + 1..second], 1) && !flavour.is_empty()).then_some((&release[..second], flavour))
}

fn flavour(release: &str) -> &str {
    split_release(release).map_or("generic", |(_, flavour)| flavour)
}

/// "linux-image-7.3.0-15-generic" (or "linux-image-unsigned-…") -> its release.
fn image_release(package: &str) -> Option<&str> {
    let rest = package.strip_prefix("linux-image-")?;
    let release = rest.strip_prefix("unsigned-").unwrap_or(rest);
    split_release(release).map(|_| release)
}

fn kernels_from(rows: &[Row], running: &str) -> Vec<Kernel> {
    let rows: Vec<&Row> = rows.iter().filter(|row| row.installed()).collect();
    let mut found: Vec<(&str, &str)> = Vec::new();
    for row in &rows {
        if let Some(release) = image_release(&row.name) {
            found.retain(|(known, _)| *known != release);
            found.push((release, &row.version));
        }
    }
    found.sort_by(|a, b| debver::compare(b.1, a.1));
    let newest = found.first().map(|(release, _)| *release);
    found
        .iter()
        .map(|(release, version)| {
            // Packages without the flavour ("linux-headers-7.3.0-15") count for it if no other flavour shares them.
            let abi = split_release(release).map_or(*release, |(abi, _)| abi);
            let shared = !found.iter().any(|(other, _)| other != release && other.starts_with(&format!("{abi}-")));
            let own = |name: &str| name.ends_with(&format!("-{release}")) || (shared && name.ends_with(&format!("-{abi}")));
            Kernel {
                release: release.to_string(),
                version: version.to_string(),
                size: rows.iter().filter(|row| own(&row.name)).map(|row| row.size).sum(),
                running: *release == running,
                newest: Some(*release) == newest,
            }
        })
        .collect()
}

/// Installed kernels, newest first.
pub fn get_kernels() -> Vec<Kernel> {
    if demo() {
        let make = |release: &str, version: &str, size, first| Kernel { release: release.into(), version: version.into(), size, running: first, newest: first };
        return vec![make("7.3.0-15-generic", "7.3.0-15.15", 337_000_000, true), make("7.3.0-9-generic", "7.3.0-9.9", 336_000_000, false), make("7.3.0-5-generic", "7.3.0-5.5", 335_000_000, false)];
    }
    kernels_from(&dpkg_list(Some("linux-*")), &running())
}

pub fn remove_kernel(release: &str) -> Result<(), String> {
    run_helper(&["kernel-remove", release])
}

/// Other versions of the kernel you use that your sources offer, newest first.
pub fn get_offers() -> Vec<Offer> {
    if demo() {
        return vec![
            Offer { release: "7.3.0-11-generic".into(), version: "7.3.0-11.12".into(), newer: false },
            Offer { release: "7.3.0-10-generic".into(), version: "7.3.0-10.10".into(), newer: false },
        ];
    }
    let names: Vec<String> = run::text(&["apt-cache", "pkgnames", "linux-image-"], 60).lines().map(|line| line.trim().to_string()).filter(|name| !name.is_empty()).collect();
    offers_from(&ask_policies(&names), &running())
}

fn offers_from(about: &HashMap<String, crate::backend::Policy>, running: &str) -> Vec<Offer> {
    let wanted = flavour(running);
    let installed: Vec<&str> = about.values().filter(|policy| !policy.installed.is_empty()).map(|policy| policy.installed.as_str()).collect();
    let mut found: Vec<(&str, &str)> = about
        .iter()
        .filter(|(_, policy)| policy.installed.is_empty() && !policy.candidate.is_empty() && !policy.sources_of(&policy.candidate).is_empty())
        .filter_map(|(name, policy)| {
            let release = name.strip_prefix("linux-image-")?;
            (split_release(release)?.1 == wanted).then_some((release, policy.candidate.as_str()))
        })
        .collect();
    found.sort_by(|a, b| debver::compare(b.1, a.1).then_with(|| b.0.cmp(a.0)));
    found.truncate(8);
    found.iter().map(|(release, version)| Offer { release: release.to_string(), version: version.to_string(), newer: installed.iter().all(|have| debver::compare(version, have).is_gt()) }).collect()
}

/// The packages to ask for: the same set your running kernel has, for another version.
pub fn package_names(release: &str) -> Vec<String> {
    let mut names = vec![format!("linux-image-{release}"), format!("linux-headers-{release}")];
    let running = running();
    if flavour(&running) == flavour(release) {
        let twins: Vec<String> = dpkg_list(Some(&format!("linux-*-{running}")))
            .into_iter()
            .filter(|row| row.status.starts_with("ii"))
            .filter_map(|row| Some(format!("{}{release}", row.name.strip_suffix(running.as_str())?)))
            .filter(|twin| !names.contains(twin))
            .collect();
        let about = ask_policies(&twins);
        names.extend(twins.into_iter().filter(|twin| about.get(twin).is_some_and(|policy| !policy.candidate.is_empty())));
    }
    names
}

/// What apt says it would do ("Inst name (version …)", "Remv name [version]"), in a trial run.
fn plan_from(trial: &str, uris: &str) -> Plan {
    let mut plan = Plan::default();
    for line in trial.lines() {
        let mut words = line.split_whitespace();
        match (words.next(), words.next(), words.next()) {
            // ("Inst name [old] (new …)" is an update of something installed, not a new package)
            (Some("Inst"), Some(name), Some(next)) if !next.starts_with('[') => plan.install.push(name.to_string()),
            (Some("Remv"), Some(name), _) => plan.remove.push(name.to_string()),
            _ => {}
        }
    }
    plan.install.sort();
    plan.remove.sort();
    // 'http://…/x.deb' x.deb 1234 SHA256:…
    plan.download = uris.lines().filter(|line| line.starts_with('\'')).filter_map(|line| line.split_whitespace().nth(2)?.parse::<u64>().ok()).sum();
    plan
}

/// The download, what gets installed and what apt would remove for one kernel on offer.
pub fn plan(release: &str) -> Plan {
    if demo() {
        return Plan { download: 214_000_000, install: ["image", "modules", "headers", "tools"].iter().map(|part| format!("linux-{part}-{release}")).collect(), remove: Vec::new() };
    }
    let names = package_names(release);
    let with = |start: &[&'static str]| {
        let mut command: Vec<&str> = start.to_vec();
        command.extend(names.iter().map(String::as_str));
        run::text(&command, 120)
    };
    plan_from(&with(&["apt-get", "-s", "install", "--"]), &with(&["apt-get", "--print-uris", "-y", "install", "--"]))
}

pub fn install_kernel(release: &str) -> Result<(), String> {
    run_helper(&["kernel-install", release])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Policy;

    fn row(status: &str, name: &str, version: &str, size: u64) -> Row {
        Row { status: status.into(), name: name.into(), version: version.into(), size }
    }

    #[test]
    fn installed_kernels() {
        let rows = [
            row("ii ", "linux-image-7.3.0-9-generic", "7.3.0-9.9", 10),
            row("ii ", "linux-modules-7.3.0-9-generic", "7.3.0-9.9", 100),
            row("ii ", "linux-image-7.3.0-15-generic", "7.3.0-15.15", 20),
            row("ii ", "linux-headers-7.3.0-15-generic", "7.3.0-15.15", 5),
            row("ii ", "linux-headers-7.3.0-15", "7.3.0-15.15", 50),
            row("rc ", "linux-image-7.3.0-5-generic", "7.3.0-5.5", 0),
            row("ii ", "linux-image-generic", "7.3.0-15.15", 1),
            row("ii ", "linux-firmware", "1", 999),
        ];
        let kernels = kernels_from(&rows, "7.3.0-15-generic");
        assert_eq!(kernels.len(), 2);
        assert_eq!(kernels[0], Kernel { release: "7.3.0-15-generic".into(), version: "7.3.0-15.15".into(), size: 75, running: true, newest: true });
        assert_eq!(kernels[1], Kernel { release: "7.3.0-9-generic".into(), version: "7.3.0-9.9".into(), size: 110, running: false, newest: false });
        assert_eq!(split_release("7.3.0-15-generic"), Some(("7.3.0-15", "generic")));
        assert_eq!(split_release("7.3.0-15-generic-64k"), Some(("7.3.0-15", "generic-64k")));
        assert_eq!((split_release("generic"), split_release("7.3-15-generic"), flavour("odd")), (None, None, "generic"));
        assert_eq!(image_release("linux-image-unsigned-7.3.0-15-lowlatency"), Some("7.3.0-15-lowlatency"));
    }

    #[test]
    fn kernels_on_offer() {
        let policy = |installed: &str, candidate: &str, offered: bool| Policy { installed: installed.into(), candidate: candidate.into(), versions: vec![(candidate.to_string(), if offered { vec!["http://x s/main amd64 Packages".to_string()] } else { vec![] })] };
        let about: HashMap<String, Policy> = [
            ("linux-image-7.3.0-15-generic", policy("7.3.0-15.15", "7.3.0-15.15", true)),
            ("linux-image-7.3.0-16-generic", policy("", "7.3.0-16.16", true)),
            ("linux-image-7.3.0-11-generic", policy("", "7.3.0-11.12", true)),
            ("linux-image-7.3.0-11-lowlatency", policy("", "7.3.0-11.12", true)),
            ("linux-image-7.3.0-4-generic", policy("", "7.3.0-4.4", false)),
            ("linux-image-generic", policy("7.3.0-15.15", "7.3.0-16.16", true)),
            ("linux-image-virtual", policy("", "7.3.0-16.16", true)),
        ]
        .into_iter()
        .map(|(name, policy)| (name.to_string(), policy))
        .collect();
        let offers = offers_from(&about, "7.3.0-15-generic");
        assert_eq!(offers, [
            Offer { release: "7.3.0-16-generic".into(), version: "7.3.0-16.16".into(), newer: true },
            Offer { release: "7.3.0-11-generic".into(), version: "7.3.0-11.12".into(), newer: false },
        ]);
    }

    #[test]
    fn what_installing_would_do() {
        let trial = "NOTE: This is only a simulation!\nInst linux-modules-7.3.0-11-generic (7.3.0-11.12 Ubuntu:26.10/stonking [amd64])\nInst linux-image-7.3.0-11-generic (7.3.0-11.12 Ubuntu:26.10/stonking [amd64])\nInst libc6 [2.44-1] (2.44-2 Ubuntu:26.10/stonking-updates [amd64])\nRemv old-dkms [1.0]\nConf linux-image-7.3.0-11-generic (7.3.0-11.12 Ubuntu:26.10/stonking [amd64])\n";
        let uris = "Reading package lists...\n'http://x/a.deb' a.deb 1000 SHA256:aa\n'http://x/b.deb' b.deb 234 SHA256:bb\n";
        assert_eq!(plan_from(trial, uris), Plan { download: 1234, install: vec!["linux-image-7.3.0-11-generic".into(), "linux-modules-7.3.0-11-generic".into()], remove: vec!["old-dkms".into()] });
    }
}
