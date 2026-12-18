//! Comparing package versions the way dpkg does ("1:2.0~rc1-3ubuntu2").

use std::cmp::Ordering;

/// (epoch, upstream version, revision)
fn parts(version: &str) -> (u64, &str, &str) {
    let (epoch, rest) = match version.split_once(':') {
        Some((epoch, rest)) if !epoch.is_empty() && epoch.bytes().all(|b| b.is_ascii_digit()) => (epoch.parse().unwrap_or(0), rest),
        _ => (0, version),
    };
    match rest.rsplit_once('-') {
        Some((upstream, revision)) => (epoch, upstream, revision),
        None => (epoch, rest, ""),
    }
}

/// How a character that is not a digit sorts: "~" before everything, then the end, then
/// letters, then the rest.
fn rank(c: Option<u8>) -> i32 {
    match c {
        None => 0,
        Some(c) if c.is_ascii_digit() => 0,
        Some(b'~') => -1,
        Some(c) if c.is_ascii_alphabetic() => i32::from(c),
        Some(c) => i32::from(c) + 256,
    }
}

fn compare_part(a: &str, b: &str) -> Ordering {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        // The stretch that is not digits, character by character.
        while (i < a.len() && !a[i].is_ascii_digit()) || (j < b.len() && !b[j].is_ascii_digit()) {
            let (x, y) = (rank(a.get(i).copied()), rank(b.get(j).copied()));
            if x != y {
                return x.cmp(&y);
            }
            i += 1;
            j += 1;
        }
        // Then the number: without leading zeros, the longer is larger; else digit by digit.
        while a.get(i) == Some(&b'0') {
            i += 1;
        }
        while b.get(j) == Some(&b'0') {
            j += 1;
        }
        let (from_a, from_b) = (i, j);
        while a.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        while b.get(j).is_some_and(u8::is_ascii_digit) {
            j += 1;
        }
        let (x, y) = (&a[from_a..i], &b[from_b..j]);
        let order = x.len().cmp(&y.len()).then_with(|| x.cmp(y));
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}

pub fn compare(a: &str, b: &str) -> Ordering {
    let (a, b) = (parts(a.trim()), parts(b.trim()));
    a.0.cmp(&b.0).then_with(|| compare_part(a.1, b.1)).then_with(|| compare_part(a.2, b.2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering::*;

    #[test]
    fn orders_like_dpkg() {
        for (a, b, wanted) in [
            ("1.0", "1.0", Equal),
            ("1.0", "1.0-0", Equal),
            ("1.0-1", "1.0-2", Less),
            ("1.10", "1.9", Greater),
            ("1:1.0", "2.0", Greater),
            ("1.0~rc1", "1.0", Less),
            ("1.0~rc1", "1.0~rc2", Less),
            ("1.0+b1", "1.0", Greater),
            ("7.3.0-15.15", "7.3.0-9.9", Greater),
            ("162.0~build1", "162.0.1~build1", Less),
            ("2.44-1ubuntu2.2", "2.44-1ubuntu2", Greater),
            ("1.0a", "1.0", Greater),
            ("1.0-1ubuntu1", "1.0-1", Greater),
            ("1:50.0-1ubuntu1", "99.0-1", Greater),
            ("007", "7", Equal),
            ("1.0.", "1.0a", Greater),
        ] {
            assert_eq!(compare(a, b), wanted, "{a} against {b}");
            assert_eq!(compare(b, a), wanted.reverse(), "{b} against {a}");
        }
    }
}
