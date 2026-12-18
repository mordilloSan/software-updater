//! Maintenance: what a checkup of the system finds, and removing one package.

use crate::backend::{ask_policies, dpkg_list};
use crate::sources::{duplicate_sources, get_keys, key_problems};
use crate::{demo, pk, run};

const ARCHIVES: &str = "/var/cache/apt/archives";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Checkup {
    /// Bytes of downloaded package files.
    pub cache: u64,
    /// Packages nothing needs any more.
    pub unneeded: Vec<String>,
    /// Removed packages whose settings are still there.
    pub leftovers: Vec<String>,
    /// Empty when nothing is broken.
    pub broken: String,
    /// Sources listed twice, in words.
    pub duplicates: Vec<String>,
    /// (name, version) of what is installed but in none of your sources.
    pub foreign: Vec<(String, String)>,
    /// Signing-key problems, in words.
    pub keys: Vec<String>,
}

/// The lines of `apt list --installed` whose version comes from no source:
/// "zoom/now 6.4.6 amd64 [installed,local]" -> ("zoom", "6.4.6").
fn local_packages(listed: &str) -> Vec<(String, String)> {
    listed
        .lines()
        .filter_map(|line| {
            let (name, rest) = line.split_once('/')?;
            let flags = rest.rsplit_once('[')?.1.trim_end_matches(']');
            let version = rest.split_whitespace().nth(1)?;
            flags.split(',').any(|flag| flag == "local").then(|| (name.to_string(), version.to_string()))
        })
        .collect()
}

/// Installed packages that none of your sources offers (so they get no updates).
pub fn foreign_packages() -> Vec<(String, String)> {
    let local = local_packages(&run::text(&["apt", "list", "--installed"], 120));
    // (a package of which a source has another version is not foreign: it is only ahead or behind)
    let about = ask_policies(&local.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>());
    let mut found: Vec<(String, String)> = local.into_iter().filter(|(name, _)| !about.get(name).is_some_and(|policy| policy.offered())).collect();
    found.sort();
    found
}

/// The packages apt names in a trial run's "Remv" lines.
fn removals(trial: &str) -> Vec<String> {
    let mut names: Vec<String> = trial.lines().filter_map(|line| line.strip_prefix("Remv ")?.split_whitespace().next().map(str::to_string)).collect();
    names.sort();
    names.dedup();
    names
}

pub fn checkup() -> Checkup {
    if demo() {
        let all = |names: &[&str]| names.iter().map(|s| s.to_string()).collect();
        return Checkup {
            cache: 1_400_000_000,
            unneeded: all(&["libllvm20", "linux-tools-7.3.0-5"]),
            leftovers: all(&["grub-pc"]),
            broken: String::new(),
            duplicates: Vec::new(),
            foreign: vec![("zoom".into(), "6.4.6".into()), ("epson-printer-utility".into(), "1.2.2".into())],
            keys: key_problems(&get_keys()),
        };
    }
    let cache = std::fs::read_dir(ARCHIVES).into_iter().flatten().flatten().filter(|entry| entry.file_name().to_string_lossy().ends_with(".deb")).filter_map(|entry| Some(entry.metadata().ok()?.len())).sum();
    let mut leftovers: Vec<String> = dpkg_list(None).into_iter().filter(|row| row.status.starts_with("rc")).map(|row| row.name).collect();
    leftovers.sort();
    let broken = if !run::text(&["dpkg", "--audit"], 120).trim().is_empty() {
        "Some packages are only half installed"
    } else if run::command(&["apt-get", "-s", "check"], 120).code.is_some_and(|code| code != 0) {
        "Some packages have unmet dependencies"
    } else {
        ""
    };
    Checkup {
        cache,
        unneeded: removals(&run::text(&["apt-get", "-s", "autoremove"], 120)),
        leftovers,
        broken: broken.to_string(),
        duplicates: duplicate_sources(),
        foreign: foreign_packages(),
        keys: key_problems(&get_keys()),
    }
}

/// Removes one package through PackageKit (which asks for the password).
pub fn remove_package(name: &str) -> Result<(), String> {
    if demo() {
        return Ok(());
    }
    pk::remove(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_apts_lists() {
        let listed = "Listing...\nlocales/stonking,now 2.44-1 all [installed]\nzoom/now 6.4.6 amd64 [installed,local]\nlibfoo:i386/now 1.0-1 i386 [installed,local]\nfirefox/mozilla 162.0 amd64 [upgradable from: 161.0]\nold/now 1 amd64 [residual-config]\n";
        assert_eq!(local_packages(listed), [("zoom".to_string(), "6.4.6".to_string()), ("libfoo:i386".to_string(), "1.0-1".to_string())]);
        assert_eq!(removals("Reading…\nRemv libllvm20 [1:20.1]\nRemv a-tool [2]\nRemv a-tool [2]\nInst x (1)\n"), ["a-tool", "libllvm20"]);
    }
}
