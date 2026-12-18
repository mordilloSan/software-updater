//! PackageKit, the system service that lists and installs Ubuntu package updates. It asks for
//! your password itself when the system's rules want one.

use std::sync::mpsc;

use gio::prelude::*;
use gio::{BusType, DBusCallFlags, DBusProxy, DBusProxyFlags};
use glib::{variant::ToVariant, MainContext, Variant};

const SERVICE: &str = "org.freedesktop.PackageKit";
const TRANSACTION: &str = "org.freedesktop.PackageKit.Transaction";

// PackageKit's numbers (lib/packagekit-glib2/pk-enum.h); a "bitfield" has bit N set for number N.
const FILTER_NONE: u64 = 1 << 1;
const FILTER_INSTALLED: u64 = 1 << 2;
const ONLY_TRUSTED: u64 = 1 << 1;
const EXIT_SUCCESS: u32 = 1;
const EXIT_CANCELLED: u32 = 3;
pub const INFO_SECURITY: u32 = 8;
pub const INFO_BLOCKED: u32 = 9;

/// PackageKit's own words for what it is doing (its "status").
const STATUS: [&str; 37] = [
    "Unknown state", "Waiting in queue", "Starting", "Running", "Querying", "Getting information", "Removing packages",
    "Refreshing software list", "Downloading packages", "Installing packages", "Installing updates", "Cleaning up packages",
    "Obsoleting packages", "Resolving dependencies", "Checking signatures", "Testing changes", "Committing changes",
    "Requesting data", "Finished", "Cancelling", "Downloading repository information", "Downloading list of packages",
    "Downloading file lists", "Downloading lists of changes", "Downloading groups", "Downloading update information",
    "Repackaging files", "Loading cache", "Scanning applications", "Generating package lists",
    "Waiting for package manager lock", "Waiting for authentication", "Updating running applications",
    "Checking applications in use", "Checking libraries in use", "Copying files", "Running hooks",
];

/// A package as PackageKit names it: "name;version;architecture;where-from".
#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    pub info: u32,
    pub id: String,
    pub summary: String,
}

impl Package {
    pub fn name(&self) -> &str {
        self.id.split(';').next().unwrap_or_default()
    }

    pub fn version(&self) -> &str {
        self.id.split(';').nth(1).unwrap_or_default()
    }
}

/// How far a running transaction is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Progress {
    /// 0 to 100; None when it cannot say.
    pub percent: Option<u32>,
    pub text: String,
}

/// What a transaction says while it runs.
enum Said {
    Package(Package),
    ChangeLog(String),
    Progress(Progress),
}

/// Runs one PackageKit transaction to its end. `said` is called for everything it reports.
fn transaction(method: &str, arguments: Variant, mut said: impl FnMut(Said)) -> Result<(), String> {
    let context = MainContext::new();
    let run = || -> Result<(), glib::Error> {
        let none = gio::Cancellable::NONE;
        let service = DBusProxy::for_bus_sync(BusType::System, DBusProxyFlags::NONE, None, SERVICE, "/org/freedesktop/PackageKit", SERVICE, none)?;
        let created = service.call_sync("CreateTransaction", None, DBusCallFlags::NONE, -1, none)?;
        let path = created.child_value(0).str().unwrap_or_default().to_string();
        let tx = DBusProxy::for_bus_sync(BusType::System, DBusProxyFlags::NONE, None, SERVICE, &path, TRANSACTION, none)?;
        let locale = std::env::var("LANG").unwrap_or_else(|_| "C".into());
        let hints = (vec![format!("locale={locale}"), "interactive=true".to_string()],).to_variant();
        tx.call_sync("SetHints", Some(&hints), DBusCallFlags::NONE, -1, none)?;

        let (tell, hear) = mpsc::channel::<(String, Variant)>();
        tx.connect_g_signal(move |_, _, signal, values| {
            let _ = tell.send((signal.to_string(), values.clone()));
        });
        tx.call_sync(method, Some(&arguments), DBusCallFlags::NONE, -1, none)?;

        let mut failure: Option<String> = None;
        let mut shown = Progress::default();
        let mut working_on = String::new();
        loop {
            context.iteration(true);
            while let Ok((signal, values)) = hear.try_recv() {
                match signal.as_str() {
                    "Package" => {
                        if let Some((info, id, summary)) = values.get::<(u32, String, String)>() {
                            let package = Package { info, id, summary };
                            working_on = package.name().to_string();
                            said(Said::Package(package));
                        }
                    }
                    // (package, updates, obsoletes, vendor, bugzilla and CVE addresses, restart, text, changelog, …)
                    "UpdateDetail" if values.n_children() > 8 => {
                        said(Said::ChangeLog(values.child_value(8).str().unwrap_or_default().to_string()));
                    }
                    "ErrorCode" => {
                        if let Some((_code, details)) = values.get::<(u32, String)>() {
                            failure = Some(details);
                        }
                    }
                    "Finished" => {
                        let exit = values.get::<(u32, u32)>().map_or(0, |(exit, _)| exit);
                        return match exit {
                            EXIT_SUCCESS => Ok(()),
                            EXIT_CANCELLED => Err(glib::Error::new(gio::IOErrorEnum::Cancelled, "Cancelled")),
                            _ => Err(glib::Error::new(gio::IOErrorEnum::Failed, failure.as_deref().unwrap_or("PackageKit could not do it"))),
                        };
                    }
                    _ => {}
                }
            }
            let percent = tx.cached_property("Percentage").and_then(|v| v.get::<u32>()).filter(|percent| *percent <= 100);
            let status = tx.cached_property("Status").and_then(|v| v.get::<u32>()).unwrap_or(0);
            let doing = if status == 0 { "" } else { STATUS.get(status as usize).copied().unwrap_or_default() };
            let now = Progress { percent, text: format!("{doing} {working_on}").trim().to_string() };
            if now != shown {
                shown = now.clone();
                said(Said::Progress(now));
            }
        }
    };
    let result = context.with_thread_default(run).map_err(|e| e.to_string())?;
    result.map_err(|e| clean_error(e.message()))
}

/// "GDBus.Error:…: E: Could not get lock (255)" -> the readable part.
fn clean_error(text: &str) -> String {
    // (D-Bus puts its own label and the error's name in front of the service's words)
    let text = match text.rsplit_once("GDBus.Error:") {
        Some((_, rest)) => rest.split_once(": ").filter(|(name, _)| !name.contains(' ')).map_or(rest, |(_, words)| words).trim(),
        None => text.trim(),
    };
    // (a label like "pk-client-error-quark: " in front, an exit number in brackets behind)
    let text = match text.split_once("-quark:") {
        Some((label, rest)) if label.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') => rest.trim(),
        _ => text,
    };
    match text.rfind(" (") {
        Some(at) if text.ends_with(')') && text[at + 2..text.len() - 1].bytes().all(|b| b.is_ascii_digit()) && at + 3 < text.len() => text[..at].trim_end().to_string(),
        _ => text.to_string(),
    }
}

/// Fetches fresh lists of what the sources offer.
pub fn refresh_lists(mut progress: impl FnMut(Progress)) -> Result<(), String> {
    transaction("RefreshCache", (false,).to_variant(), |said| {
        if let Said::Progress(now) = said {
            progress(now);
        }
    })
}

/// The updates on offer.
pub fn updates(mut progress: impl FnMut(Progress)) -> Result<Vec<Package>, String> {
    let mut found = Vec::new();
    transaction("GetUpdates", (FILTER_NONE,).to_variant(), |said| match said {
        Said::Package(package) => found.push(package),
        Said::Progress(now) => progress(now),
        Said::ChangeLog(_) => {}
    })?;
    Ok(found)
}

/// Installs these updates now, without a restart.
pub fn install_updates(ids: Vec<String>, mut progress: impl FnMut(Progress)) -> Result<(), String> {
    transaction("UpdatePackages", (ONLY_TRUSTED, ids).to_variant(), |said| {
        if let Said::Progress(now) = said {
            progress(now);
        }
    })
}

/// What changed in an update, as its maker wrote it.
pub fn changelog(id: &str) -> Result<String, String> {
    let mut text = String::new();
    transaction("GetUpdateDetail", (vec![id.to_string()],).to_variant(), |said| {
        if let Said::ChangeLog(found) = said {
            if text.is_empty() {
                text = found;
            }
        }
    })?;
    Ok(text.trim().to_string())
}

/// Removes one installed package (and nothing that depends on it: then it fails).
pub fn remove(name: &str) -> Result<(), String> {
    let mut ids = Vec::new();
    transaction("Resolve", (FILTER_INSTALLED, vec![name.to_string()]).to_variant(), |said| {
        if let Said::Package(package) = said {
            ids.push(package.id);
        }
    })?;
    if ids.is_empty() {
        return Err(format!("{name} is not installed"));
    }
    transaction("RemovePackages", (0u64, ids, false, false).to_variant(), |_| {})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_in_plain_words() {
        assert_eq!(clean_error("pk-client-error-quark: E: Could not get lock /var/lib/dpkg/lock (255)"), "E: Could not get lock /var/lib/dpkg/lock");
        assert_eq!(clean_error("GDBus.Error:org.freedesktop.PackageKit.Failed: Not authorized"), "Not authorized");
        assert_eq!(clean_error("No space left (on device)"), "No space left (on device)");
        let package = Package { info: INFO_SECURITY, id: "openssl;3.5.3-1ubuntu1.1;amd64;ubuntu-stonking-security-main".into(), summary: String::new() };
        assert_eq!((package.name(), package.version()), ("openssl", "3.5.3-1ubuntu1.1"));
        assert_eq!((STATUS[8], STATUS[10], STATUS[31]), ("Downloading packages", "Installing updates", "Waiting for authentication"));
    }
}
