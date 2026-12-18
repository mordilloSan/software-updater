//! Held-back packages, kernels and maintenance: the commands that call apt, dpkg and flatpak.

use std::collections::BTreeMap;

use crate::files::{backup, problem, remove, write, Paths};
use crate::{apt, check, fail, run, try_run, Done, Stop, APT};

const SKIP_HEADER: &str = "# Versions skipped with the Updates app (a package's menu: Skip This Version).\n# apt will not install these versions; newer ones install normally.\n";

/// Every package dpkg knows: name -> (version, status like "ii " or "rc ").
type Known = BTreeMap<String, (String, String)>;

fn installed_packages() -> Result<Known, Stop> {
    Ok(known_from(&run(&["dpkg-query", "-W", "-f=${db:Status-Abbrev}\\t${Package}\\t${Version}\\n"])?.out))
}

fn known_from(listed: &str) -> Known {
    let mut found = Known::new();
    for line in listed.lines() {
        let mut parts = line.split('\t');
        let mut next = || parts.next().unwrap_or_default().to_string();
        let (status, name, version) = (next(), next(), next());
        found.insert(name, (version, status));
    }
    found
}

/// The name, if it is a package's name.
pub fn package(name: &str) -> Result<&str, Stop> {
    if check::package(name) { Ok(name) } else { fail(format!("not a package name: {name}")) }
}

fn compares(a: &str, how: &str, b: &str) -> bool {
    try_run(&["dpkg", "--compare-versions", a, how, b]).ok
}

// ---------------------------------------------------------------- skipped versions

/// (package, version) pairs of our pin file.
fn skips_in(text: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let word = |text: &str| !text.is_empty() && !text.contains(char::is_whitespace);
    let mut found = Vec::new();
    for at in 0..lines.len().saturating_sub(2) {
        let name = lines[at].strip_prefix("Package: ").filter(|name| word(name));
        let version = lines[at + 1].strip_prefix("Pin: version ").filter(|version| word(version));
        if let (Some(name), Some(version), "Pin-Priority: -1") = (name, version, lines[at + 2]) {
            found.push((name.to_string(), version.to_string()));
        }
    }
    found
}

fn skips_text(skips: &[(String, String)]) -> String {
    let mut skips = skips.to_vec();
    skips.sort();
    let mut text = SKIP_HEADER.to_string();
    for (name, version) in skips {
        text += &format!("\nPackage: {name}\nPin: version {version}\nPin-Priority: -1\n");
    }
    text
}

fn write_skips(paths: &Paths, skips: &[(String, String)]) -> Done {
    let file = &paths.skip_file;
    backup(paths, file)?;
    if skips.is_empty() {
        return if file.exists() { remove(file) } else { Ok(()) };
    }
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).map_err(|e| problem(folder, e))?;
    }
    write(file, skips_text(skips).as_bytes())
}

/// Without the skips of versions that are installed, or older than the installed one, by now.
fn still_needed(skips: Vec<(String, String)>, have: &Known, at_least: impl Fn(&str, &str) -> bool) -> Vec<(String, String)> {
    let behind = |name: &str, version: &str| {
        let current = have.get(name.split(':').next().unwrap_or_default()).map_or("", |(current, _)| current.as_str());
        !current.is_empty() && at_least(current, version)
    };
    skips.into_iter().filter(|(name, version)| !behind(name, version)).collect()
}

fn set_skip(paths: &Paths, name: &str, version: Option<&str>) -> Done {
    package(name)?;
    let mut skips: Vec<(String, String)> = skips_in(&std::fs::read_to_string(&paths.skip_file).unwrap_or_default()).into_iter().filter(|(known, _)| known != name).collect();
    if let Some(version) = version {
        if !check::version(version) {
            return fail(format!("not a version: {version}"));
        }
        skips.push((name.to_string(), version.to_string()));
    }
    write_skips(paths, &still_needed(skips, &installed_packages()?, |current, version| compares(current, "ge", version)))
}

pub fn skip(paths: &Paths, name: &str, version: &str) -> Done {
    set_skip(paths, name, Some(version))
}

pub fn unskip(paths: &Paths, name: &str) -> Done {
    set_skip(paths, name, None)
}

// ---------------------------------------------------------------- kernels

fn running_kernel() -> String {
    std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default().trim().to_string()
}

/// "linux-image-7.3.0-15-generic" (or "linux-image-unsigned-…") -> its release.
fn image_release(package: &str) -> Option<&str> {
    let rest = package.strip_prefix("linux-image-")?;
    let release = rest.strip_prefix("unsigned-").unwrap_or(rest);
    // (any flavour, as long as the numbers have a kernel's shape)
    let mut dashes = release.match_indices('-').map(|(at, _)| at);
    let (first, second) = (dashes.next()?, dashes.next()?);
    let number = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let version = &release[..first];
    (version.split('.').count() == 3 && version.split('.').all(number) && number(&release[first + 1..second]) && second + 1 < release.len()).then_some(release)
}

/// The installed packages of one kernel, after checking that it may be removed.
fn kernel_packages(release: &str, have: &Known, running: &str, newer: impl Fn(&str, &str) -> bool) -> Result<Vec<String>, Stop> {
    let Some((abi, _)) = check::kernel(release) else { return fail(format!("not a kernel release: {release}")) };
    // release -> package version, of the installed kernels
    let kernels: BTreeMap<&str, &str> = have.iter().filter(|(_, (_, status))| status.starts_with("ii")).filter_map(|(name, (version, _))| Some((image_release(name)?, version.as_str()))).collect();
    if !kernels.contains_key(release) {
        return fail(format!("kernel {release} is not installed"));
    }
    if release == running {
        return fail(format!("kernel {release} is the one in use: restart into another kernel first"));
    }
    let mut newest = release;
    for (other, version) in &kernels {
        if newer(version, kernels[newest]) {
            newest = other;
        }
    }
    if newest == release {
        return fail(format!("kernel {release} is the newest one: it stays"));
    }
    // Packages without the flavour ("linux-headers-7.3.0-9") go too, if no other flavour shares them.
    let shared = !kernels.keys().any(|other| *other != release && other.starts_with(&format!("{abi}-")));
    let own = |name: &str| name.ends_with(&format!("-{release}")) || (shared && name.ends_with(&format!("-{abi}")));
    Ok(have.iter().filter(|(name, (_, status))| name.starts_with("linux-") && status.chars().nth(1) != Some('n') && own(name)).map(|(name, _)| name.clone()).collect())
}

/// The packages a trial run of apt names on lines that start with one of these words.
fn named_in(plan: &str, words: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = plan.lines().filter_map(|line| line.split_once(' ')).filter(|(word, _)| words.contains(word)).filter_map(|(_, rest)| rest.split_whitespace().next().map(str::to_string)).collect();
    names.sort();
    names.dedup();
    names
}

fn listed(names: &[String]) -> String {
    names.iter().take(6).map(String::as_str).collect::<Vec<_>>().join(", ")
}

/// Stops if apt's trial run would change anything but these packages.
fn check_purge_plan(plan: &str, names: &[String]) -> Done {
    let extra: Vec<String> = named_in(plan, &["Remv", "Purg", "Inst"]).into_iter().filter(|name| !names.contains(name)).collect();
    if extra.is_empty() { Ok(()) } else { fail(format!("not removed: apt would also change {}", listed(&extra))) }
}

fn apt_with(action: &[&str], names: &[String]) -> Result<crate::Ran, Stop> {
    let mut command: Vec<&str> = APT.to_vec();
    command.extend(action);
    command.extend(names.iter().map(String::as_str));
    run(&command)
}

pub fn kernel_remove(release: &str) -> Done {
    let names = kernel_packages(release, &installed_packages()?, &running_kernel(), |a, b| compares(a, "gt", b))?;
    if names.is_empty() {
        return fail(format!("found no packages of kernel {release}"));
    }
    // Purge exactly these packages: stop if apt would remove anything else with them.
    check_purge_plan(&apt_with(&["-s", "purge"], &names)?.out, &names)?;
    apt_with(&["-y", "purge"], &names).map(|_| ())
}

/// The packages to ask apt for: the same set the running kernel has, for another version.
fn kernel_install_names(release: &str, have: &Known, running: &str, available: impl Fn(&str) -> bool) -> Result<Vec<String>, Stop> {
    let Some((_, flavour)) = check::kernel(release) else { return fail(format!("not a kernel release: {release}")) };
    let image = format!("linux-image-{release}");
    if have.get(&image).is_some_and(|(_, status)| status.starts_with("ii")) {
        return fail(format!("kernel {release} is already installed"));
    }
    if !available(&image) {
        return fail(format!("kernel {release} is not offered by your software sources"));
    }
    let mut names = vec![image, format!("linux-headers-{release}")];
    if check::kernel(running).is_some_and(|(_, running_flavour)| running_flavour == flavour) {
        for (name, (_, status)) in have {
            if let Some(start) = name.strip_suffix(running).filter(|start| status.starts_with("ii") && name.starts_with("linux-") && start.ends_with('-')) {
                let twin = format!("{start}{release}");
                if !names.contains(&twin) {
                    names.push(twin);
                }
            }
        }
    }
    Ok(names.into_iter().filter(|name| available(name)).collect())
}

/// True when the sources offer a version of this package.
fn available(name: &str) -> bool {
    let said = try_run(&["apt-cache", "policy", name]).out;
    said.lines().find_map(|line| line.strip_prefix("  Candidate: ")).and_then(|rest| rest.split_whitespace().next()).is_some_and(|version| version != "(none)")
}

/// Stops unless apt's trial run only adds new packages.
fn check_install_plan(plan: &str) -> Done {
    let removed = named_in(plan, &["Remv"]);
    if !removed.is_empty() {
        return fail(format!("not installed: apt would remove {}", listed(&removed)));
    }
    // ("Inst name [installed version] (new version …)" is an update of something installed)
    let mut upgraded: Vec<String> = plan.lines().filter_map(|line| line.strip_prefix("Inst ")).filter_map(|rest| rest.split_once(' ')).filter(|(_, after)| after.starts_with('[')).map(|(name, _)| name.to_string()).collect();
    upgraded.sort();
    upgraded.dedup();
    if !upgraded.is_empty() {
        return fail(format!("not installed: install the pending updates first ({})", listed(&upgraded)));
    }
    if !named_in(plan, &["Inst"]).iter().any(|name| name.contains("linux-image-")) {
        return fail("not installed: apt's plan has no kernel in it");
    }
    Ok(())
}

pub fn kernel_install(release: &str) -> Done {
    let names = kernel_install_names(release, &installed_packages()?, &running_kernel(), available)?;
    check_install_plan(&apt_with(&["-s", "install"], &names)?.out)?;
    apt_with(&["-y", "install"], &names).map(|_| ())
}

// ---------------------------------------------------------------- flatpak

/// The patterns Flatpak lists as held back.
fn flatpak_masks() -> Result<Vec<String>, Stop> {
    Ok(run(&["flatpak", "mask", "--system"])?.out.lines().map(str::trim).filter(|line| !line.is_empty() && !line.contains(' ')).map(str::to_string).collect())
}

pub fn flatpak_hold(app: &str) -> Done {
    if !check::flatpak_id(app) {
        return fail(format!("not a Flatpak app id: {app}"));
    }
    if !flatpak_masks()?.iter().any(|mask| mask == app) {
        run(&["flatpak", "mask", "--system", app])?;
    }
    Ok(())
}

pub fn flatpak_release(pattern: &str) -> Done {
    // (only what Flatpak itself lists as held)
    if !flatpak_masks()?.iter().any(|mask| mask == pattern) {
        return fail(format!("{pattern} is not held back"));
    }
    run(&["flatpak", "mask", "--system", "--remove", pattern]).map(|_| ())
}

// ---------------------------------------------------------------- maintenance

pub fn purge_leftovers() -> Done {
    let have = installed_packages()?;
    let names: Vec<&str> = have.iter().filter(|(_, (_, status))| status.starts_with("rc")).map(|(name, _)| name.as_str()).collect();
    if names.is_empty() {
        return Ok(());
    }
    run(&[&["dpkg", "--purge"][..], &names].concat()).map(|_| ())
}

pub fn fix_broken() -> Done {
    run(&["dpkg", "--configure", "-a", "--force-confdef", "--force-confold"])?;
    apt(&["-y", "-f", "install"])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why<T>(done: Result<T, Stop>) -> String {
        match done {
            Err(Stop::Because(why)) => why,
            _ => String::new(),
        }
    }

    const LISTED: &str = "ii \tlinux-image-7.3.0-15-generic\t7.3.0-15.15\nii \tlinux-modules-7.3.0-15-generic\t7.3.0-15.15\nii \tlinux-headers-7.3.0-15-generic\t7.3.0-15.15\nii \tlinux-headers-7.3.0-15\t7.3.0-15.15\nii \tlinux-tools-7.3.0-15-generic\t7.3.0-15.15\nii \tlinux-image-7.3.0-9-generic\t7.3.0-9.9\nii \tlinux-modules-7.3.0-9-generic\t7.3.0-9.9\nrc \tlinux-modules-extra-7.3.0-9-generic\t7.3.0-9.9\nun \tlinux-tools-7.3.0-9-generic\t\nii \tlinux-headers-7.3.0-9\t7.3.0-9.9\nii \tlinux-image-7.3.0-5-generic\t7.3.0-5.5\nii \tlinux-image-7.3.0-5-lowlatency\t7.3.0-5.5\nii \tlinux-headers-7.3.0-5\t7.3.0-5.5\nii \tlinux-image-generic\t7.3.0-15.15\nii \tnot-linux-7.3.0-9-generic\t1\nii \tfirefox\t162.0\nii \tvlc\t3.1\n";

    /// (enough of dpkg's comparing for these tests: the build number decides)
    fn newer(a: &str, b: &str) -> bool {
        let build = |v: &str| v.split(['-', '.']).nth(3).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
        build(a) > build(b)
    }

    #[test]
    fn removing_a_kernel() {
        let have = known_from(LISTED);
        let names = kernel_packages("7.3.0-9-generic", &have, "7.3.0-15-generic", newer).ok().unwrap();
        // (also its leftover settings and the headers no other flavour shares; not what merely looks alike)
        assert_eq!(names, ["linux-headers-7.3.0-9", "linux-image-7.3.0-9-generic", "linux-modules-7.3.0-9-generic", "linux-modules-extra-7.3.0-9-generic"]);
        // (two flavours share linux-headers-7.3.0-5: it stays)
        assert_eq!(kernel_packages("7.3.0-5-generic", &have, "7.3.0-15-generic", newer).ok().unwrap(), ["linux-image-7.3.0-5-generic"]);
        assert_eq!(why(kernel_packages("7.3.0-15-generic", &have, "7.3.0-15-generic", newer)), "kernel 7.3.0-15-generic is the one in use: restart into another kernel first");
        assert_eq!(why(kernel_packages("7.3.0-15-generic", &have, "7.3.0-9-generic", newer)), "kernel 7.3.0-15-generic is the newest one: it stays");
        assert_eq!(why(kernel_packages("7.3.0-11-generic", &have, "7.3.0-15-generic", newer)), "kernel 7.3.0-11-generic is not installed");
        assert_eq!(why(kernel_packages("generic", &have, "7.3.0-15-generic", newer)), "not a kernel release: generic");
        assert_eq!(why(kernel_packages("7.3.0-9-generic --purge firefox", &have, "7.3.0-15-generic", newer)), "not a kernel release: 7.3.0-9-generic --purge firefox");

        let names: Vec<String> = ["linux-image-7.3.0-9-generic", "linux-modules-7.3.0-9-generic"].iter().map(|s| s.to_string()).collect();
        assert!(check_purge_plan("Purg linux-image-7.3.0-9-generic [7.3.0-9.9]\nPurg linux-modules-7.3.0-9-generic [7.3.0-9.9]\n", &names).is_ok());
        assert_eq!(why(check_purge_plan("Purg linux-image-7.3.0-9-generic [7.3.0-9.9]\nRemv some-dkms [1]\nInst other (2)\n", &names)), "not removed: apt would also change other, some-dkms");
    }

    #[test]
    fn installing_a_kernel() {
        let have = known_from(LISTED);
        let offered = |name: &str| !name.contains("tools");
        let names = kernel_install_names("7.3.0-11-generic", &have, "7.3.0-15-generic", offered).ok().unwrap();
        assert_eq!(names, ["linux-image-7.3.0-11-generic", "linux-headers-7.3.0-11-generic", "linux-modules-7.3.0-11-generic"]);
        // (another flavour: only its image and headers)
        assert_eq!(kernel_install_names("7.3.0-11-lowlatency", &have, "7.3.0-15-generic", |_| true).ok().unwrap(), ["linux-image-7.3.0-11-lowlatency", "linux-headers-7.3.0-11-lowlatency"]);
        assert_eq!(why(kernel_install_names("7.3.0-9-generic", &have, "7.3.0-15-generic", offered)), "kernel 7.3.0-9-generic is already installed");
        assert_eq!(why(kernel_install_names("7.3.0-11-generic", &have, "7.3.0-15-generic", |_| false)), "kernel 7.3.0-11-generic is not offered by your software sources");
        assert_eq!(why(kernel_install_names("x; reboot", &have, "7.3.0-15-generic", offered)), "not a kernel release: x; reboot");

        let good = "Inst linux-modules-7.3.0-11-generic (7.3.0-11.12 Ubuntu:26.10/stonking [amd64])\nInst linux-image-7.3.0-11-generic (7.3.0-11.12 Ubuntu:26.10/stonking [amd64])\nConf linux-image-7.3.0-11-generic (7.3.0-11.12 Ubuntu:26.10/stonking [amd64])\n";
        assert!(check_install_plan(good).is_ok());
        assert_eq!(why(check_install_plan(&format!("{good}Remv old-dkms [1]\n"))), "not installed: apt would remove old-dkms");
        assert_eq!(why(check_install_plan(&format!("{good}Inst libc6 [2.44-1] (2.44-2 Ubuntu:26.10/stonking-updates [amd64])\n"))), "not installed: install the pending updates first (libc6)");
        assert_eq!(why(check_install_plan("Inst hello (2.12 Ubuntu:26.10/stonking [amd64])\n")), "not installed: apt's plan has no kernel in it");
        assert_eq!(why(check_install_plan("")), "not installed: apt's plan has no kernel in it");
    }

    #[test]
    fn skipped_versions() {
        let skips = vec![("vlc".to_string(), "3.2".to_string()), ("firefox".to_string(), "163.0".to_string()), ("gone:i386".to_string(), "1".to_string())];
        let text = skips_text(&skips);
        assert_eq!(text, format!("{SKIP_HEADER}\nPackage: firefox\nPin: version 163.0\nPin-Priority: -1\n\nPackage: gone:i386\nPin: version 1\nPin-Priority: -1\n\nPackage: vlc\nPin: version 3.2\nPin-Priority: -1\n"));
        assert_eq!(skips_in(&text), [skips[1].clone(), skips[2].clone(), skips[0].clone()]);
        assert!(skips_in("Package: a b\nPin: version 1\nPin-Priority: -1\nPackage: x\nPin: version 1\nPin-Priority: 500\n").is_empty());
        // firefox 162.0 is installed: a skip of 162.0 or older is behind us; a package that is not installed keeps its skip.
        let have = known_from(LISTED);
        let at_least = |current: &str, version: &str| current >= version;
        let kept = still_needed(vec![("firefox".into(), "162.0".into()), ("firefox".into(), "163.0".into()), ("vlc".into(), "3.0".into()), ("gone:i386".into(), "1".into())], &have, at_least);
        assert_eq!(kept, [("firefox".to_string(), "163.0".to_string()), ("gone:i386".to_string(), "1".to_string())]);
        assert_eq!(why(package("Bad Name")), "not a package name: Bad Name");
        assert_eq!(why(package("--force-yes")), "not a package name: --force-yes");
    }
}
