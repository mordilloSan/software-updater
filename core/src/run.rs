//! Running the system's own commands and reading what they print.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub struct Output {
    /// The command's exit code (None: it was stopped, or never started).
    pub code: Option<i32>,
    pub out: String,
    pub err: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }

    /// The last line it complained with, for showing to people.
    pub fn last_error_line(&self) -> Option<String> {
        self.err.trim().lines().last().map(|line| line.trim().to_string()).filter(|line| !line.is_empty())
    }
}

/// Runs a command to its end, or stops it after `seconds`. Answers are in plain English
/// (LC_ALL=C.UTF-8), since they are read by this program.
pub fn command(args: &[&str], seconds: u64) -> Output {
    let failed = |why: String| Output { code: None, out: String::new(), err: why };
    let spawned = Command::new(args[0])
        .args(&args[1..])
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => return failed(format!("{}: {e}", args[0])),
    };
    // Both pipes are emptied as they fill, so a talkative command never waits on us.
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut text);
            }
            String::from_utf8_lossy(&text).into_owned()
        })
    };
    let out = read(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = read(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(15)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    Output { code, out: out.join().unwrap_or_default(), err: err.join().unwrap_or_default() }
}

/// What a command printed; empty when it could not run or took too long.
pub fn text(args: &[&str], seconds: u64) -> String {
    command(args, seconds).out
}

/// True when the program is on this computer (in one of the usual places).
pub fn have(program: &str) -> bool {
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
    path.split(':').any(|dir| std::path::Path::new(dir).join(program).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_and_stops_commands() {
        let said = command(&["sh", "-c", "echo out; echo problem >&2; exit 3"], 10);
        assert_eq!((said.code, said.out.as_str(), said.last_error_line().as_deref()), (Some(3), "out\n", Some("problem")));
        assert!(!said.ok());
        assert_eq!(command(&["sleep", "30"], 0).code, None);
        assert_eq!(command(&["/no/such/program"], 5).code, None);
        assert!(have("sh") && !have("no-such-program-here"));
    }
}
