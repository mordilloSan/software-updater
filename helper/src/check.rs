//! Checks of what the helper is given. Nothing reaches a file or a command before it passed one.

fn letter_or_digit(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

fn small_or_digit(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// A first character of one kind, then at most `most` more of another kind.
fn shaped(text: &str, first: impl Fn(char) -> bool, rest: impl Fn(char) -> bool, most: usize) -> bool {
    let mut letters = text.chars();
    letters.next().is_some_and(first) && letters.clone().count() <= most && letters.all(rest)
}

/// "https://host[:port][/path]" with nothing odd in it.
pub fn url(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")) else { return false };
    let (place, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    let (host, port) = match place.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (place, None),
    };
    !host.is_empty()
        && host.chars().all(|c| letter_or_digit(c) || c == '.' || c == '-')
        && port.is_none_or(|port| (1..=5).contains(&port.len()) && port.chars().all(|c| c.is_ascii_digit()))
        && path.chars().all(|c| letter_or_digit(c) || "._~%+-/".contains(c))
}

fn file_with(name: &str, endings: [&str; 2]) -> bool {
    endings.iter().any(|ending| name.strip_suffix(ending).is_some_and(|stem| shaped(stem, letter_or_digit, |c| letter_or_digit(c) || "._-".contains(c), 80)))
}

/// A file of /etc/apt/sources.list.d: "name.sources" or "name.list".
pub fn source_file(name: &str) -> bool {
    file_with(name, [".sources", ".list"])
}

/// A key file of /etc/apt/keyrings: "name.gpg" or "name.asc".
pub fn key_file(name: &str) -> bool {
    file_with(name, [".gpg", ".asc"])
}

/// The name of a new source: small letters, digits and dashes.
pub fn name(text: &str) -> bool {
    shaped(text, small_or_digit, |c| small_or_digit(c) || c == '-', 40)
}

/// A suite or component.
pub fn word(text: &str) -> bool {
    shaped(text, letter_or_digit, |c| letter_or_digit(c) || "._/+-".contains(c), 60)
}

/// "ppa:user/name"
pub fn ppa(text: &str) -> bool {
    let part = |text: &str| shaped(text, small_or_digit, |c| small_or_digit(c) || "+.-".contains(c), 40);
    text.strip_prefix("ppa:").and_then(|rest| rest.split_once('/')).is_some_and(|(user, name)| part(user) && part(name))
}

/// A package's name, with ":architecture" if it has one.
pub fn package(text: &str) -> bool {
    let (name, arch) = match text.split_once(':') {
        Some((name, arch)) => (name, Some(arch)),
        None => (text, None),
    };
    shaped(name, small_or_digit, |c| small_or_digit(c) || "+.-".contains(c), 100) && arch.is_none_or(|arch| (1..=20).contains(&arch.len()) && arch.chars().all(small_or_digit))
}

pub fn version(text: &str) -> bool {
    shaped(text, letter_or_digit, |c| letter_or_digit(c) || ".+~:-".contains(c), 100)
}

/// "org.gnome.Boxes"
pub fn flatpak_id(text: &str) -> bool {
    let piece = |c: char| letter_or_digit(c) || c == '_' || c == '-';
    let mut parts = text.split('.');
    let first = parts.next().unwrap_or_default();
    let rest: Vec<&str> = parts.collect();
    shaped(first, |c| c.is_ascii_alphabetic() || c == '_', piece, 80) && (1..=12).contains(&rest.len()) && rest.iter().all(|part| (1..=80).contains(&part.len()) && part.chars().all(piece))
}

/// "7.3.0-15-generic" -> ("7.3.0-15", "generic"); None when it is not a kernel's release.
pub fn kernel(release: &str) -> Option<(&str, &str)> {
    let mut dashes = release.match_indices('-').map(|(at, _)| at);
    let (first, second) = (dashes.next()?, dashes.next()?);
    let number = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    let (version, build, flavour) = (&release[..first], &release[first + 1..second], &release[second + 1..]);
    let ok = version.split('.').count() == 3 && version.split('.').all(number) && number(build) && shaped(flavour, small_or_digit, |c| small_or_digit(c) || c == '-', 30);
    ok.then_some((&release[..second], flavour))
}

/// Text made of letters, digits, "+" and "/" (base64, with its "=" at the end) -> the bytes.
pub fn base64(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let padding = bytes.iter().rev().take_while(|b| **b == b'=').count();
    if padding > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    let (mut bits, mut have) = (0u32, 0);
    for byte in &bytes[..bytes.len() - padding] {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(value);
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
            bits &= (1 << have) - 1;
        }
    }
    // (what is left over must be nothing but zeros)
    (bits == 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        for good in ["http://archive.ubuntu.com/ubuntu/", "https://mirrors.up.pt/ubuntu", "https://a.b:8080/x/y_z~1/%20+-.", "http://x", "http://x/"] {
            assert!(url(good), "{good}");
        }
        for bad in ["ftp://x/", "http://", "http:///x", "https://x y/", "https://x/a b", "https://x/a\n", "https://x:/a", "https://x:123456/", "https://x:8a/", "https://x/?q=1", "https://x/a;b", "https://user@x/", "file:///etc", "https://x/a$(id)", "https://x/a'b", ""] {
            assert!(!url(bad), "{bad}");
        }
    }

    #[test]
    fn names_of_files() {
        for good in ["mozilla.sources", "claude.list", "a.b-c_d.list", "x.list.sources", "1.sources"] {
            assert!(source_file(good), "{good}");
        }
        for bad in ["", ".sources", "../x.sources", "a/b.list", "x.list.disabled", "-x.list", ".hidden.list", "x.sources ", "x y.list", "x.conf", "sources", &format!("{}.list", "a".repeat(82))] {
            assert!(!source_file(bad), "{bad}");
        }
        assert!(source_file(&format!("{}.list", "a".repeat(81))));
        assert!(key_file("packages.mozilla.org.asc") && key_file("x.gpg") && !key_file("x.sources") && !key_file("../x.gpg") && !key_file(".gpg"));
    }

    #[test]
    fn words() {
        assert!(name("my-repo2") && !name("My-repo") && !name("-x") && !name("") && !name("a.b") && !name(&"a".repeat(42)) && name(&"a".repeat(41)));
        assert!(word("stable") && word("./") == false && word("stonking-updates") && word("a/b+c_d.e") && !word("a b") && !word("") && !word("a\nb"));
        assert!(ppa("ppa:git-core/ppa") && ppa("ppa:a.b+c/d-e") && !ppa("ppa:git-core") && !ppa("git-core/ppa") && !ppa("ppa:/x") && !ppa("ppa:a/b/c") && !ppa("ppa:A/b") && !ppa("ppa:a/b c"));
        assert!(package("libc6") && package("libstdc++6") && package("libc6:i386") && package("0ad") && !package("Libc6") && !package("-x") && !package("a:") && !package("a:b:c") && !package("a b") && !package("") && !package("a;b") && !package("a_b"));
        assert!(version("1:2.44-1ubuntu2~rc1+b1") && !version("") && !version("-1") && !version("1 2") && !version("1;2") && !version(&"1".repeat(102)));
        assert!(flatpak_id("org.gnome.Boxes") && flatpak_id("_a.b-c.D_e") && !flatpak_id("org") && !flatpak_id("org.") && !flatpak_id(".org.x") && !flatpak_id("1org.x") && !flatpak_id("org.gnome.Boxes/x86_64") && !flatpak_id("org.*") && !flatpak_id("a..b"));
        assert!(!flatpak_id(&format!("a{}", ".b".repeat(13))) && flatpak_id(&format!("a{}", ".b".repeat(12))));
    }

    #[test]
    fn kernel_releases() {
        assert_eq!(kernel("7.3.0-15-generic"), Some(("7.3.0-15", "generic")));
        assert_eq!(kernel("7.3.0-15-generic-64k"), Some(("7.3.0-15", "generic-64k")));
        for bad in ["", "generic", "7.3.0-15", "7.3.0-15-", "7.3-15-generic", "7.3.0.1-15-generic", "7.3.0-15-Generic", "7.3.0-15--x", "7.3.0-a-generic", "7.3.0-15-generic; id", "7.3.0-15-gen eric", "linux-image-7.3.0-15-generic", &format!("7.3.0-15-g{}", "a".repeat(31))] {
            assert_eq!(kernel(bad), None, "{bad}");
        }
    }

    #[test]
    fn keys_as_text() {
        assert_eq!(base64("Zm9vYmFy").as_deref(), Some(&b"foobar"[..]));
        assert_eq!(base64("Zm9vYg==").as_deref(), Some(&b"foob"[..]));
        assert_eq!(base64("Zm8=").as_deref(), Some(&b"fo"[..]));
        assert_eq!(base64("").as_deref(), Some(&b""[..]));
        assert_eq!(base64("/+8=").as_deref(), Some(&[0xff, 0xef][..]));
        for bad in ["Zm9", "Zm9v\n", "Zm 9", "Zm9=Yg==", "Z===", "Zm9vYh==", "Zm9-", "===="] {
            assert_eq!(base64(bad), None, "{bad}");
        }
    }
}
