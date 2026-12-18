//! The checks the top-bar icon needs, printed as one line of JSON.
//!
//! The icon runs this for a moment and reads the answer, so none of it stays in memory all day.

use updates_core::check;

const USAGE: &str = "The checks the top-bar icon needs, printed as one line of JSON.

  updates-check pending [--refresh]   how many updates are waiting (--refresh: fetch fresh lists first)
  updates-check installed [SINCE]     newest update run, and what automatic updates installed after SINCE
  updates-check release               a newer Ubuntu release you can upgrade to, if any
  updates-check firmware              firmware updates waiting for this computer's parts
";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let answer = match args.as_slice() {
        ["pending"] => check::pending(false),
        ["pending", "--refresh"] => check::pending(true),
        ["installed"] => check::installed(""),
        ["installed", since] => check::installed(since),
        ["release"] => Ok(check::release()),
        ["firmware"] => check::firmware(),
        _ => {
            eprint!("{USAGE}");
            std::process::exit(2);
        }
    };
    match answer {
        Ok(answer) => println!("{answer}"),
        // (the icon keeps what it knew)
        Err(why) => {
            eprintln!("updates-check {}: {why}", args[0]);
            std::process::exit(1);
        }
    }
}
