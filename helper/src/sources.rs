//! Software sources: Ubuntu's own file, other sources' files and their signing keys.

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use crate::files::{backup, names_in, plain_file, problem, read, remove, write, Paths};
use crate::{check, fail, try_run, Done, Stop};

const SECURITY_MIRROR: &str = "http://security.ubuntu.com/ubuntu/";
const UBUNTU_KEY: &str = "/usr/share/keyrings/ubuntu-archive-keyring.gpg";
const COMPONENTS: [&str; 4] = ["main", "restricted", "universe", "multiverse"];
const POCKETS: [&str; 4] = ["updates", "security", "backports", "proposed"];
/// Where the app's own key files are (as sources name them, whatever folder a test uses).
const KEYRINGS: &str = "/etc/apt/keyrings";

fn codename(paths: &Paths) -> Result<String, Stop> {
    let text = read(&paths.os_release)?;
    let found = text.lines().find_map(|line| line.strip_prefix("VERSION_CODENAME=")).filter(|name| !name.is_empty() && !name.contains(char::is_whitespace));
    match found {
        Some(name) => Ok(name.to_string()),
        None => fail("cannot tell this Ubuntu version's code name"),
    }
}

/// The key file Ubuntu's sources are signed with, as their file names it now.
fn ubuntu_key(text: &str) -> Option<&str> {
    text.lines().find_map(|line| line.strip_prefix("Signed-By:").map(str::trim).filter(|path| path.starts_with('/') && !path.contains(char::is_whitespace)))
}

pub fn official(paths: &Paths, mirror: &str, components: &str, pockets: &str, source: &str) -> Done {
    if !check::url(mirror) {
        return fail(format!("not a mirror address: {mirror}"));
    }
    let mirror = if mirror.ends_with('/') { mirror.to_string() } else { format!("{mirror}/") };
    let parts: Vec<&str> = components.split(',').collect();
    if !parts.contains(&"main") || !parts.iter().all(|part| COMPONENTS.contains(part)) {
        return fail(format!("components must include main and be among {}", COMPONENTS.join(", ")));
    }
    let chosen: Vec<&str> = if pockets == "none" { Vec::new() } else { pockets.split(',').collect() };
    if !chosen.iter().all(|pocket| POCKETS.contains(pocket)) {
        return fail(format!("pockets must be among {}", POCKETS.join(", ")));
    }
    if !matches!(source, "on" | "off") {
        return fail("source must be on or off");
    }
    let name = codename(paths)?;
    let file = paths.ubuntu_sources();
    let before = if file.exists() { read(&file)? } else { String::new() };
    let key = ubuntu_key(&before).unwrap_or(UBUNTU_KEY);
    let types = if source == "on" { "deb deb-src" } else { "deb" };
    let parts = COMPONENTS.iter().filter(|part| parts.contains(part)).copied().collect::<Vec<_>>().join(" ");
    let mut suites = name.clone();
    for pocket in ["updates", "backports", "proposed"].iter().filter(|pocket| chosen.contains(pocket)) {
        suites += &format!(" {name}-{pocket}");
    }
    let off = if chosen.contains(&"security") { "" } else { "Enabled: no\n" };
    let text = format!(
        "# Ubuntu's own software sources. Written by the Updates app (Software Repositories);\n# earlier versions are kept in /var/backups/updates-app.\nTypes: {types}\nURIs: {mirror}\nSuites: {suites}\nComponents: {parts}\nSigned-By: {key}\n\nTypes: {types}\nURIs: {SECURITY_MIRROR}\nSuites: {name}-security\nComponents: {parts}\nSigned-By: {key}\n{off}"
    );
    backup(paths, &file)?;
    write(&file, text.as_bytes())
}

/// The path of another source's file, after checking that the helper may change it.
fn source_file(paths: &Paths, name: &str) -> Result<PathBuf, Stop> {
    if !check::source_file(name) || name == "ubuntu.sources" {
        return fail(format!("not a software source file this helper may change: {name}"));
    }
    let path = paths.sources_dir.join(name);
    if !plain_file(&path) {
        return fail(format!("{} does not exist", path.display()));
    }
    Ok(path)
}

/// "Types: deb" -> true for "types:" (whatever its capitals).
fn field(line: &str, name: &str) -> bool {
    line.get(..name.len()).is_some_and(|start| start.eq_ignore_ascii_case(name))
}

/// "deb …" or "deb-src …": what follows the word, if the line is such an entry.
fn after_deb(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("deb")?;
    let rest = rest.strip_prefix("-src").unwrap_or(rest);
    rest.starts_with(char::is_whitespace).then_some(rest)
}

fn switched(name: &str, text: &str, on: bool) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        if name.ends_with(".sources") {
            if field(line, "Enabled:") {
                continue; // (set again below)
            }
            out.push(line.to_string());
            if !on && field(line, "Types:") {
                out.push("Enabled: no".to_string());
            }
        } else if on {
            let entry = line.strip_prefix('#').map(str::trim_start).filter(|rest| after_deb(rest).is_some());
            out.push(entry.unwrap_or(line).to_string());
        } else if after_deb(line).is_some() {
            out.push(format!("# {line}"));
        } else {
            out.push(line.to_string());
        }
    }
    out.join("\n") + "\n"
}

pub fn repo_enable(paths: &Paths, name: &str, on: bool) -> Done {
    let path = source_file(paths, name)?;
    let text = switched(name, &read(&path)?, on);
    backup(paths, &path)?;
    write(&path, text.as_bytes())
}

/// The key files in /etc/apt/keyrings that a source's text names ("Signed-By: …", "signed-by=…").
fn keys_named(text: &str) -> Vec<String> {
    let start = format!("{KEYRINGS}/");
    let mut found = Vec::new();
    for (at, _) in text.match_indices(&start) {
        let before = text[..at].trim_end().to_ascii_lowercase();
        let named = text[..at].to_ascii_lowercase().ends_with("signed-by=") || before.ends_with("signed-by:");
        let name: String = text[at + start.len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || "._-".contains(*c)).collect();
        if named && !name.is_empty() {
            found.push(format!("{start}{name}"));
        }
    }
    found
}

pub fn repo_remove(paths: &Paths, name: &str) -> Done {
    let path = source_file(paths, name)?;
    let text = read(&path)?;
    backup(paths, &path)?;
    remove(&path)?;
    // Its key file too, if it is ours to remove (in /etc/apt/keyrings) and nothing else uses it.
    for key in keys_named(&text) {
        let used = names_in(&paths.sources_dir).iter().filter(|file| check::source_file(file)).any(|file| std::fs::read_to_string(paths.sources_dir.join(file)).is_ok_and(|other| other.contains(&key)));
        let file = paths.keyrings.join(key.rsplit('/').next().unwrap_or_default());
        if !used && file.is_file() {
            backup(paths, &file)?;
            remove(&file)?;
        }
    }
    Ok(())
}

pub fn ppa_add(ppa: &str) -> Done {
    if !check::ppa(ppa) {
        return fail(format!("not a PPA name (ppa:user/name): {ppa}"));
    }
    let ran = try_run(&["add-apt-repository", "--yes", "--no-update", ppa]);
    if ran.ok {
        return Ok(());
    }
    let said = if ran.err.trim().is_empty() { ran.out.trim() } else { ran.err.trim() };
    fail(said.lines().last().unwrap_or("add-apt-repository failed"))
}

/// True when gpg reads these bytes as an OpenPGP public key. gpg works in a folder made for
/// this, where only root can write, and which is removed again.
fn is_public_key(key: &[u8], armored: bool) -> bool {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let folder = Path::new("/run").join(format!("updates-helper-{}-{nanos}", std::process::id()));
    if std::fs::DirBuilder::new().mode(0o700).create(&folder).is_err() {
        return false;
    }
    let file = folder.join(if armored { "key.asc" } else { "key.gpg" });
    let good = std::fs::write(&file, key).is_ok() && {
        let ran = try_run(&["gpg", "--batch", "--no-options", "--homedir", &folder.to_string_lossy(), "--show-keys", &file.to_string_lossy()]);
        ran.ok && ran.out.contains("pub")
    };
    let _ = std::fs::remove_dir_all(&folder);
    good
}

pub fn repo_add(paths: &Paths, name: &str, uri: &str, suite: &str, components: &str, key_text: &str) -> Done {
    add_repository(paths, name, uri, suite, components, key_text, is_public_key)
}

fn add_repository(paths: &Paths, name: &str, uri: &str, suite: &str, components: &str, key_text: &str, is_key: impl Fn(&[u8], bool) -> bool) -> Done {
    if !check::name(name) {
        return fail("the name may only use lowercase letters, digits and dashes");
    }
    if !check::url(uri) {
        return fail(format!("not a repository address: {uri}"));
    }
    let parts: Vec<&str> = if components == "-" { Vec::new() } else { components.split(',').collect() };
    if !check::word(suite) || !parts.iter().all(|part| check::word(part)) {
        return fail("suite and components may only use letters, digits and . _ / + -");
    }
    let path = paths.sources_dir.join(format!("{name}.sources"));
    if std::fs::symlink_metadata(&path).is_ok() {
        return fail(format!("a source called {name} already exists"));
    }
    let Some(key) = check::base64(key_text) else { return fail("the signing key is not valid") };
    if key.is_empty() || key.len() > 1_000_000 {
        return fail("the signing key is missing or too big");
    }
    let armored = key.trim_ascii_start().starts_with(b"-----BEGIN PGP PUBLIC KEY BLOCK-----");
    if !is_key(&key, armored) {
        return fail("that is not an OpenPGP public key");
    }
    std::fs::create_dir_all(&paths.keyrings).map_err(|e| problem(&paths.keyrings, e))?;
    let key_name = format!("{name}.{}", if armored { "asc" } else { "gpg" });
    write(&paths.keyrings.join(&key_name), &key)?;
    // (a flat repository, "stable/", has no components)
    let body = if suite.ends_with('/') && parts.is_empty() { format!("Suites: {suite}\n") } else { format!("Suites: {suite}\nComponents: {}\n", parts.join(" ")) };
    let text = format!("# Added with the Updates app (Software Repositories).\nTypes: deb\nURIs: {uri}\n{body}Signed-By: {KEYRINGS}/{key_name}\n");
    write(&path, text.as_bytes())
}

pub fn key_remove(paths: &Paths, name: &str) -> Done {
    if !check::key_file(name) {
        return fail(format!("not a key file this helper may remove: {name}"));
    }
    let path = paths.keyrings.join(name);
    if !plain_file(&path) {
        return fail(format!("{KEYRINGS}/{name} does not exist"));
    }
    let named = format!("{KEYRINGS}/{name}");
    let mut files = vec![(paths.sources_list.clone(), "sources.list".to_string())];
    files.extend(names_in(&paths.sources_dir).into_iter().filter(|file| check::source_file(file)).map(|file| (paths.sources_dir.join(&file), file)));
    for (file, file_name) in files {
        if std::fs::read_to_string(&file).is_ok_and(|text| text.contains(&named)) {
            return fail(format!("{name} is still used by {file_name}"));
        }
    }
    backup(paths, &path)?;
    remove(&path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::scratch;

    fn why(done: Done) -> String {
        match done {
            Err(Stop::Because(why)) => why,
            _ => String::new(),
        }
    }

    #[test]
    fn ubuntus_own_file() {
        let (root, paths) = scratch("official");
        let file = paths.ubuntu_sources();
        official(&paths, "https://mirrors.up.pt/ubuntu", "universe,main", "updates,security", "off").ok().unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "# Ubuntu's own software sources. Written by the Updates app (Software Repositories);\n# earlier versions are kept in /var/backups/updates-app.\nTypes: deb\nURIs: https://mirrors.up.pt/ubuntu/\nSuites: stonking stonking-updates\nComponents: main universe\nSigned-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n\nTypes: deb\nURIs: http://security.ubuntu.com/ubuntu/\nSuites: stonking-security\nComponents: main universe\nSigned-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n"
        );
        assert!(!paths.backups.exists());
        // The key the file names is kept; the earlier file is copied first.
        std::fs::write(&file, "Types: deb\nSigned-By:\n -----BEGIN\nSigned-By: /etc/other.gpg  \n").unwrap();
        official(&paths, "http://archive.ubuntu.com/ubuntu/", "main,restricted,universe,multiverse", "none", "on").ok().unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("Types: deb deb-src\nURIs: http://archive.ubuntu.com/ubuntu/\nSuites: stonking\nComponents: main restricted universe multiverse\nSigned-By: /etc/other.gpg\n"));
        assert!(text.ends_with("Suites: stonking-security\nComponents: main restricted universe multiverse\nSigned-By: /etc/other.gpg\nEnabled: no\n"));
        assert_eq!(names_in(&paths.backups).len(), 1);
        let before = text;
        for (mirror, parts, pockets, source, said) in [
            ("ftp://x/", "main", "none", "off", "not a mirror address"),
            ("http://x/\nTypes: deb", "main", "none", "off", "not a mirror address"),
            ("http://x/", "universe", "none", "off", "components must include main"),
            ("http://x/", "main,extra", "none", "off", "components must include main"),
            ("http://x/", "main", "updates,odd", "off", "pockets must be among"),
            ("http://x/", "main", "", "off", "pockets must be among"),
            ("http://x/", "main", "none", "yes", "source must be on or off"),
        ] {
            assert!(why(official(&paths, mirror, parts, pockets, source)).starts_with(said), "{mirror} {parts} {pockets} {source}");
        }
        assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn switching_sources() {
        let deb822 = "# Mozilla\nTypes: deb\nURIs: https://packages.mozilla.org/apt\nSuites: mozilla\nSigned-By: /etc/apt/keyrings/m.asc\n\nTypes: deb-src\nenabled: yes\nURIs: https://x/\n";
        let off = switched("m.sources", deb822, false);
        assert_eq!(off, "# Mozilla\nTypes: deb\nEnabled: no\nURIs: https://packages.mozilla.org/apt\nSuites: mozilla\nSigned-By: /etc/apt/keyrings/m.asc\n\nTypes: deb-src\nEnabled: no\nURIs: https://x/\n");
        assert_eq!(switched("m.sources", &off, true), deb822.replace("enabled: yes\n", ""));
        let list = "# A note about deb lines\ndeb [arch=amd64] https://x/ stable main\ndeb-src https://x/ stable main\n#deb https://y/ s main\ndebian\n";
        let off = switched("x.list", list, false);
        assert_eq!(off, "# A note about deb lines\n# deb [arch=amd64] https://x/ stable main\n# deb-src https://x/ stable main\n#deb https://y/ s main\ndebian\n");
        assert_eq!(switched("x.list", &off, true), "# A note about deb lines\ndeb [arch=amd64] https://x/ stable main\ndeb-src https://x/ stable main\ndeb https://y/ s main\ndebian\n");
    }

    #[test]
    fn other_sources_files() {
        let (root, paths) = scratch("repos");
        let dir = &paths.sources_dir;
        std::fs::write(dir.join("ubuntu.sources"), "Types: deb\n").unwrap();
        std::fs::write(dir.join("a.sources"), "Types: deb\nURIs: https://a/\nSuites: s\nSigned-By: /etc/apt/keyrings/a.gpg\n").unwrap();
        std::fs::write(dir.join("b.list"), "deb [signed-by=/etc/apt/keyrings/shared.asc] https://b/ s main\n").unwrap();
        std::fs::write(dir.join("c.list"), "deb [arch=amd64 SIGNED-BY=/etc/apt/keyrings/shared.asc] https://c/ s main\n").unwrap();
        std::os::unix::fs::symlink(dir.join("a.sources"), dir.join("link.sources")).unwrap();
        for key in ["a.gpg", "shared.asc", "spare.gpg"] {
            std::fs::write(paths.keyrings.join(key), "key").unwrap();
        }
        for bad in ["ubuntu.sources", "../../passwd.list", "missing.list", "link.sources", "a.sources.bak"] {
            assert!(!why(repo_enable(&paths, bad, false)).is_empty(), "{bad}");
            assert!(!why(repo_remove(&paths, bad)).is_empty(), "{bad}");
        }
        repo_enable(&paths, "a.sources", false).ok().unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("a.sources")).unwrap(), "Types: deb\nEnabled: no\nURIs: https://a/\nSuites: s\nSigned-By: /etc/apt/keyrings/a.gpg\n");

        assert_eq!(why(key_remove(&paths, "a.gpg")), "a.gpg is still used by a.sources");
        assert!(why(key_remove(&paths, "../a.gpg")).starts_with("not a key file"));
        assert!(why(key_remove(&paths, "none.gpg")).ends_with("does not exist"));
        key_remove(&paths, "spare.gpg").ok().unwrap();

        // Removing a source takes its own key along, but not one another source still uses.
        repo_remove(&paths, "a.sources").ok().unwrap();
        repo_remove(&paths, "b.list").ok().unwrap();
        assert_eq!(names_in(&paths.keyrings), ["shared.asc"]);
        assert_eq!(names_in(dir), ["c.list", "link.sources", "ubuntu.sources"]);
        repo_remove(&paths, "c.list").ok().unwrap();
        assert!(names_in(&paths.keyrings).is_empty());
        // (a.sources twice: once switched off, once removed)
        let kept: Vec<String> = names_in(&paths.backups).iter().map(|name| name.rsplit_once('.').unwrap().0.to_string()).collect();
        assert_eq!(kept, ["a.gpg", "a.sources", "b.list", "c.list", "shared.asc", "spare.gpg"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn adding_a_source() {
        let (root, paths) = scratch("add");
        let armored = "LS0tLS1CRUdJTiBQR1AgUFVCTElDIEtFWSBCTE9DSy0tLS0tCmFiYwo="; // "-----BEGIN PGP PUBLIC KEY BLOCK-----\nabc\n"
        let yes = |_: &[u8], _: bool| true;
        add_repository(&paths, "my-repo", "https://x.org/apt", "stable", "main,extra", armored, yes).ok().unwrap();
        assert_eq!(std::fs::read_to_string(paths.sources_dir.join("my-repo.sources")).unwrap(), "# Added with the Updates app (Software Repositories).\nTypes: deb\nURIs: https://x.org/apt\nSuites: stable\nComponents: main extra\nSigned-By: /etc/apt/keyrings/my-repo.asc\n");
        assert_eq!(std::fs::read_to_string(paths.keyrings.join("my-repo.asc")).unwrap(), "-----BEGIN PGP PUBLIC KEY BLOCK-----\nabc\n");
        add_repository(&paths, "flat", "https://x.org/apt", "stable/", "-", "AAEC", yes).ok().unwrap();
        assert_eq!(std::fs::read_to_string(paths.sources_dir.join("flat.sources")).unwrap(), "# Added with the Updates app (Software Repositories).\nTypes: deb\nURIs: https://x.org/apt\nSuites: stable/\nSigned-By: /etc/apt/keyrings/flat.gpg\n");
        assert_eq!(std::fs::read(paths.keyrings.join("flat.gpg")).unwrap(), [0, 1, 2]);
        for (name, uri, suite, parts, key, said) in [
            ("My Repo", "https://x/", "s", "main", armored, "the name may only use"),
            ("../x", "https://x/", "s", "main", armored, "the name may only use"),
            ("x", "x.org", "s", "main", armored, "not a repository address"),
            ("x", "https://x/", "s s", "main", armored, "suite and components"),
            ("x", "https://x/", "s", "main,a b", armored, "suite and components"),
            ("x", "https://x/", "s", "", armored, "suite and components"),
            ("my-repo", "https://x/", "s", "main", armored, "a source called my-repo already exists"),
            ("x", "https://x/", "s", "main", "not base64!", "the signing key is not valid"),
            ("x", "https://x/", "s", "main", "", "the signing key is missing"),
        ] {
            assert!(why(add_repository(&paths, name, uri, suite, parts, key, yes)).starts_with(said), "{name} {uri} {suite} {parts}");
        }
        assert_eq!(why(add_repository(&paths, "x", "https://x/", "s", "main", armored, |_, _| false)), "that is not an OpenPGP public key");
        assert_eq!(names_in(&paths.sources_dir), ["flat.sources", "my-repo.sources"]);
        assert_eq!(names_in(&paths.keyrings), ["flat.gpg", "my-repo.asc"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn keys_a_source_names() {
        assert_eq!(keys_named("Signed-By:   /etc/apt/keyrings/a.gpg\ndeb [signed-by=/etc/apt/keyrings/b-c_d.asc] x\n# see /etc/apt/keyrings/not.gpg\nSigned-By: /usr/share/keyrings/u.gpg\nSIGNED-BY: /etc/apt/keyrings/e.gpg,/etc/apt/keyrings/f.gpg"), ["/etc/apt/keyrings/a.gpg", "/etc/apt/keyrings/b-c_d.asc", "/etc/apt/keyrings/e.gpg"]);
        assert_eq!(ubuntu_key("Signed-By: /a b\nSigned-By: /k.gpg\n"), Some("/k.gpg"));
        assert_eq!(ubuntu_key("Types: deb\n"), None);
    }

    /// Not a test of its own: does a fixed list of changes in the folder HELPER_COMPARE_ROOT
    /// names, so the result can be compared with what the earlier Python helper wrote.
    #[test]
    #[ignore]
    fn compare_with_python() {
        let root = PathBuf::from(std::env::var("HELPER_COMPARE_ROOT").expect("HELPER_COMPARE_ROOT"));
        let paths = Paths::under(&root);
        let key = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();
        let said = |done: Done| println!("{}", match done { Ok(()) => "ok".to_string(), Err(Stop::Because(why)) => why.replace(&root.to_string_lossy().into_owned(), ""), Err(_) => "usage".to_string() });
        said(crate::files::unattended(&paths, true));
        said(crate::files::other_sources(&paths, false));
        said(crate::files::other_sources(&paths, true));
        said(crate::files::battery(&paths, "101"));
        said(official(&paths, "https://mirrors.up.pt/ubuntu", "main,universe,restricted,multiverse", "updates,security,backports", "off"));
        said(official(&paths, "http://archive.ubuntu.com/ubuntu/", "main", "proposed", "on"));
        said(official(&paths, "http://archive.ubuntu.com/ubuntu/", "universe", "none", "on"));
        said(repo_enable(&paths, "tricky.list", false));
        said(repo_enable(&paths, "tricky.sources", false));
        said(repo_enable(&paths, "off.list", true));
        said(repo_enable(&paths, "off.sources", true));
        said(repo_enable(&paths, "ubuntu.sources", false));
        said(repo_enable(&paths, "nothere.list", false));
        said(add_repository(&paths, "my-repo", "https://example.org/apt/", "stable", "main,contrib", &key("binary.b64"), |_, _| true));
        said(add_repository(&paths, "flat", "https://example.org/flat", "stable/", "-", &key("armored.b64"), |_, _| true));
        said(add_repository(&paths, "flat", "https://example.org/flat", "stable/", "-", &key("armored.b64"), |_, _| true));
        said(add_repository(&paths, "Bad", "https://example.org/flat", "stable/", "-", &key("armored.b64"), |_, _| true));
        said(crate::packages::skip(&paths, "firefox", "999.0"));
        said(crate::packages::skip(&paths, "hello", "2.0"));
        said(crate::packages::skip(&paths, "bash", "1.0"));
        said(crate::packages::skip(&paths, "zzz-not-installed", "1.0~rc1"));
        said(crate::packages::unskip(&paths, "firefox"));
        said(crate::packages::skip(&paths, "hello", "no good"));
        said(key_remove(&paths, "spare.gpg"));
        said(key_remove(&paths, "spare.gpg"));
        said(repo_remove(&paths, "tricky.list"));
    }
}
