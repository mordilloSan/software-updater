//! Prints what the library finds on this computer, for comparing with the earlier Python app.
use serde_json::json;
use updates_core::{backend, care, history, kernels, sources};

fn main() {
    let what = std::env::args().nth(1).unwrap_or_default();
    let out = match what.as_str() {
        "updates" => json!(backend::get_updates(false, |_| {}).unwrap().iter().map(|u| json!([u.name, u.old_version, u.new_version, u.group.title(), u.source, u.summary, u.package_id, u.needs_restart, u.size, u.app_id])).collect::<Vec<_>>()),
        "history" => json!(history::load(400).iter().map(|r| {
            let list = |c: &Vec<history::Change>| c.iter().map(|c| json!([c.name, c.old, c.new, c.runtime])).collect::<Vec<_>>();
            json!([r.when.iso(), r.who, r.command, list(&r.upgraded), list(&r.installed), list(&r.removed), r.requested, r.flatpak])
        }).collect::<Vec<_>>()),
        "held" => json!(backend::get_held().iter().map(|h| json!([h.name, h.version, h.flatpak, h.title])).collect::<Vec<_>>()),
        "auto" => { let a = backend::auto_settings(); json!([a.security, a.deb, a.flatpak, a.battery, a.next_run, a.helper_installed, a.flatpak_installed]) }
        "status" => json!([backend::restart_needed(), backend::ubuntu_support_end().map(|s| [s.0, s.1]), backend::flatpak_masks()]),
        "official" => { let o = sources::official_sources(); json!([o.codename, o.mirror, o.components, o.pockets, o.source_code]) }
        "sources" => json!(sources::get_sources().iter().map(|s| json!([s.file, s.name, s.detail, s.enabled, s.ppa])).collect::<Vec<_>>()),
        "remotes" => json!(sources::get_remotes().iter().map(|r| json!([r.name, r.title, r.url, r.enabled])).collect::<Vec<_>>()),
        "keys" => { let keys = sources::get_keys(); json!([keys.iter().map(|k| json!([k.path, k.owner, k.expires, k.used_by, k.removable, k.problem])).collect::<Vec<_>>(), sources::key_problems(&keys)]) }
        "mirrors" => json!(sources::get_mirrors(&sources::official_sources().mirror).into_iter().map(|mirror| mirror.address).collect::<Vec<_>>()),
        // The speed of the mirrors given, one after the other (bytes a second).
        "speed" => json!(std::env::args().skip(2).map(|mirror| json!([mirror, sources::mirror_speed(&mirror, &sources::official_sources().codename).map(|speed| speed.round())])).collect::<Vec<_>>()),
        // Every mirror with its country and its speed just now (bytes a second), fastest first.
        "speeds" => {
            let official = sources::official_sources();
            let tested = sources::get_mirrors(&official.mirror);
            let mut mirrors = tested.clone();
            let mut speeds = vec![None; mirrors.len()];
            sources::test_mirrors(&tested, &official.codename, &std::sync::atomic::AtomicBool::new(false), &mut |found| {
                match found {
                    sources::Tested::Speed(at, speed) => speeds[at] = speed,
                    sources::Tested::Again(at, speed) => {
                        eprintln!("once more: {} {:?} -> {:?}", mirrors[at].address, speeds[at].map(|s| (s / 1e5).round() / 10.0), speed.map(|s| (s / 1e5).round() / 10.0));
                        speeds[at] = speed;
                    }
                    sources::Tested::Moved(at, address) => {
                        eprintln!("only over https: {} -> {address}", mirrors[at].address);
                        mirrors[at].address = address;
                    }
                    sources::Tested::Answers(..) => {}
                }
            });
            json!(sources::fastest_first(&speeds).into_iter().map(|at| json!([mirrors[at].address, mirrors[at].country, speeds[at].map(|speed| speed.round())])).collect::<Vec<_>>())
        }
        "kernels" => json!(kernels::get_kernels().iter().map(|k| json!([k.release, k.version, k.size, k.running, k.newest])).collect::<Vec<_>>()),
        "offers" => json!(kernels::get_offers().iter().map(|o| json!([o.release, o.version, o.newer])).collect::<Vec<_>>()),
        "plan" => { let p = kernels::plan(&std::env::args().nth(2).unwrap()); json!([p.download, p.install, p.remove]) }
        "checkup" => { let c = care::checkup(); json!([c.cache, c.unneeded, c.leftovers, c.broken, c.duplicates, c.foreign, c.keys]) }
        _ => panic!("what?"),
    };
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
}
