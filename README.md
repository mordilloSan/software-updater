# Software Updater

A Mint-style update manager for a snap-free Ubuntu with GNOME, with the tools around it and a
top-bar icon. A project of its own: everything it needs is in this folder. (The Software Store
is the other app, in `../software-store`; the two share nothing but the folder they are
installed in, and each starts the other when asked for something that belongs there.)
All of it is Rust: four small programs that need nothing beyond Ubuntu's desktop.

**Software Updater** (`software-updater`, icon `software-updater`; the top-bar icon opens it):
- **Updates**: a summary first ("7 updates are ready", the download size, whether it includes
  security fixes and needs a restart) with one Install Updates button; the full list is behind
  Show Details. After installing, it asks "Restart to Finish Installing?" when a restart is needed.
- **History**: what was updated, when, and by what.
- **System**: a new Ubuntu version when there is one (with Upgrade…), then Software
  Repositories, Linux Kernels, Maintenance and Firmware. Each opens as a page in the window
  with a back arrow (Repositories has its five sections as tabs at the top); popups are kept
  for Preferences and short questions.
- **Main menu**: Preferences, Keyboard Shortcuts, About.


## The Updates tab

- **Updates** (behind Show Details, as wide as the window, with the summary shrunk to one line over it): pending
  updates grouped by type (Security, Kernel, Ubuntu, Apps from other sources, Flatpak), each group
  with its download size. One line per update, named in plain words ("Secure Sockets Layer
  toolkit", not `openssl`); packages built from one source are one line that opens to show them
  ("Vi IMproved (2)"). Clicking a line shows its notes under the list: package names, old → new
  version, where from, Skip This Version / Never Update, and what changed, with security fixes
  (CVE-…) and Launchpad bugs as links. Select All / Clear; "N held back" opens Preferences → Held
  Back. The sort button orders them by Type, Name, Size or Source.
  Installs them live through PackageKit (no restart, no password for administrators).
- **History**: every update run from apt's log, by day, with who did it (automatic
  updates, the update button, or you in a terminal) and the exact versions. Flatpak installs,
  updates and removals are included (from the system journal; Flatpak records build ids, not versions).
- **Hold back**: open an update and choose "Skip This Version" (newer ones are offered
  again) or "Never Update". Flatpak apps can be held too ("Never Update", done with
  `flatpak mask`). Held packages and apps are also skipped by automatic updates; release
  them in Preferences → Held Back.
- **Restart reminder**: "Restart to finish installing updates" over the Updates tab while one is needed.

## The System tab, and Preferences

- **Linux Kernels**: the installed kernels with their size; remove an older one (never the
  one in use or the newest); install another version of your kernel that Ubuntu's sources
  still offer (the same set of packages your running kernel has; nothing is removed).
- **Maintenance**: clear downloaded package files, remove packages no longer needed and
  leftover settings, fix broken packages, find sources listed twice, check the sources'
  signing keys (missing, expired, expiring within 30 days), and list installed packages
  that no source offers (with remove).
- **Software Repositories** (like Linux Mint's Software Sources), five pages:
  Ubuntu (download mirror with a speed test of up to 50 mirrors, those of your country and of
  the countries around it, with "Test Again" at the top; since 0.15.0. The test first looks
  which mirrors answer apt itself (asked with apt's own downloader, since some mirrors turn
  apt away on plain http while answering a browser; a http mirror that
  does is tried over https and offered at that address when it answers there; those that do
  not carry this Ubuntu version are left out), then
  downloads a big file from each of those for about two seconds, one at a time, with the
  fastest so far always on top, as Mint does; those far slower than the rest are measured once
  more. About a minute and a quarter in all, and up to 20 MB from each mirror; it ends when you
  leave the page. The speeds are what this connection really gets (they match curl's);
  components,
  which updates to offer, source code), PPAs (add, remove, switch), Additional
  repositories (add with a signing key, remove, switch), Flatpak remotes (add, remove,
  switch) and Keys (each source's signing key: whose it is, when it expires; remove a key
  in `/etc/apt/keyrings` that no source uses). Every changed file is first copied to
  `/var/backups/updates-app`.
- **Preferences**: automatic updates for security updates, all other .deb updates and
  Flatpak apps (three switches), minimum battery charge (asks for your password), plus your
  own choices: how often to look for new updates (every hour to once a day), the top-bar
  icon and notifications.
- **Firmware**: see below.

## The top-bar icon

- **Top-bar icon** (`updates-tray`, starts at login): shows the status (up to date,
  updates available, restart needed, new Ubuntu version) with a menu, and sends the
  notifications: packages updated, restart when convenient, new Ubuntu version, firmware
  update available (since 0.18.0).
  For firmware it asks the system's firmware service three minutes after login and every 8
  hours (the service fetches the makers' lists by its own timer, `fwupd-refresh.timer`). Each
  update is told about once; nothing is installed until you press Update on the Firmware page.
  It looks for new updates as often as Preferences says: when the package lists are older
  than that, it downloads fresh ones first (never on a metered connection; apt's own daily
  download counts as fresh). The window does the same when it opens.
  Its menu and its notifications open the window on the right tab.
  GNOME's top bar shows no hover tooltips for these icons; the status is the menu's first line.
  It is the one part that runs all day, so since 0.6.0 it is a small Rust program (`software-updater/tray/`,
  about 5 MB of memory instead of 65 MB) that draws nothing itself and holds no update logic:
  for a count of updates, the history, firmware or a new Ubuntu version it runs `updates-check`
  for a moment and reads its answer.

## Install and run

```bash
make                       # lists these commands (run them as yourself, not with sudo)
make dev                   # builds a debug copy and opens its window, apart from the installed one
make build                 # builds the four programs for release into .build/dist/
make install               # builds, then installs or updates it for every user (asks for your
                           #   password, keeps your settings)
software-updater           # the window (also: --page=updates, history, system, settings,
                           #   repositories, kernels, maintenance, firmware); --firmware, --version
updates                    # an older name of software-updater
updates-tray               # the top-bar icon (starts by itself at login); --status says what it sees
```

`make build` runs `tools/build.sh` and `make install` then runs `sudo sh tools/install.sh`.
`tools/install.sh` puts the programs in `/usr/local/lib/updates-app`, the commands in
`/usr/local/bin`, the menu entry and the login start-up entry of the icon, the settings helper
(a service on the system bus) with its password rules, the battery check, and the daily
Flatpak update timer (switched on the first time only). It removes what earlier versions left: the "Updates" menu entry and the
`software-manager` command.

Building needs, on the computer that builds only: `sudo apt install cargo pkg-config
libgtk-4-dev libadwaita-1-dev`. The built programs use only libraries the desktop already has.

While developing, `make dev` opens the window straight from this folder, showing your real
updates (Install Updates really installs them). `make dev DEMO=1` is play mode: made-up updates,
nothing changes. `make dev PAGE=history` starts on another page (the pages are listed under
Testing aids). The release build runs from this folder too, `.build/target/release/software-updater`,
and so does the icon, which looks for `software-updater` and `updates-check` beside itself:
`.build/target/release/updates-tray`.

The top-bar icon replaces the earlier notifier scripts (`update-notify`, `release-notify`,
`reboot-required-notify`). Their systemd user units are disabled, not deleted; to bring them back:
`systemctl --user enable --now update-notify.path update-notify.service reboot-required-notify.path release-notify.timer`

Needs, when running: GTK 4, libadwaita, PackageKit, apt, dpkg, gpg and flatpak: all part of
Ubuntu 26.10's desktop

## Testing aids

- `SOFTWARE_DEMO=1` (or `UPDATES_DEMO=1`): play mode. Updating is only played; the updates,
  sources, kernels and firmware devices are made up; settings are never saved. Nothing changes.
- `SOFTWARE_PAGE=` goes straight to a page: `updates`, `updates:details`, `updates:sort=size`,
  `updates:install` (play mode only), `history`, `system`, `settings[:held]`, `kernels`,
  `maintenance`, `repositories[:ppas|additional|flatpak|keys|mirrors|mirrors-again]`, `firmware`,
  `firmware:click`, `firmware:run`. A page of the store is passed on to it.
- `SOFTWARE_SNAPSHOT=/path/shot.png` saves a picture and quits (`SOFTWARE_SNAPSHOT_DELAY=ms`,
  `SOFTWARE_SIZE=920x1600`, `SOFTWARE_SCROLL=1` for the end of the page, `SOFTWARE_EXPAND=1`
  opens the first update's row; the window must be visible on screen).
- A copy started with any of these stands apart from your own open window. With
  `SOFTWARE_SHARED=1` test copies share one window instead (to try a second start).
- `UPDATES_APT_LOG_DIR=`, `UPDATES_FLATPAK_JOURNAL=`: read the history from copies instead.
- `cargo run -p updates-core --example dump -- WHAT`: prints what the update logic sees, as JSON.
- `UPDATES_TRAY_TEST=1`: a second copy of the icon can run next to the real one;
  `UPDATES_TRAY_DELAY=seconds` before its first checks.
- `cargo test --workspace` runs the unit tests of all four programs.

## Layout

- `src/`: the window (GTK 4 + libadwaita), program `software-updater`: `ui.rs` the window, its
  tabs and the Firmware page; `host.rs` the Updates tab, with `updates.rs` and `history.rs`;
  `settings.rs` Preferences; `repos.rs` Software Repositories; `tools.rs` Kernels and
  Maintenance; `pane.rs` the page each tool opens as; `kit.rs` their shared pieces;
  `firmware.rs` firmware through `fwupdmgr`; `testing.rs` its test aids
  - `common/`: the pieces the Software Store has too (it keeps its own copy: keep the two alike):
    which app is which and starting the other (`role.rs`), one window per app, Quit, About and
    Keyboard Shortcuts (`shell.rs`), the test aids both have (`testing.rs`), play mode, sizes in
    words and the steps of an install (`mod.rs`)
- `core/`: the update logic, used by the window and the checks (a library):
  `src/backend.rs` pending updates, changelogs, installing, restart / new-release status,
  automatic-update settings, held-back packages; `src/sources.rs` sources, mirrors, signing keys;
  `src/kernels.rs` kernels; `src/care.rs` maintenance checks; `src/history.rs` apt and Flatpak
  history; `src/pk.rs` PackageKit over D-Bus; `src/prefs.rs` your own preferences
  (`~/.config/updates-app/settings.ini`); `src/debver.rs` version ordering; `src/dates.rs` dates
  in words; `src/bin/updates-check.rs` the checks the icon asks for, answered as JSON
- `helper/`: root helper `updates-helper` for the automatic-update settings, the software
  sources and keys, held-back packages and Flatpak apps, kernel removal and installation, and
  maintenance. It is a service on the system bus, `local.Updates.Helper`, with one method,
  `Run(command)`: the bus starts it when the window calls it, and it ends by itself a minute
  after its last call. It accepts only a fixed set of commands, asks polkit before each one
  whether the caller may, and checks every value; beyond the system's C library it uses only
  GLib's D-Bus (`gio`). `src/service.rs` the service, `src/check.rs` the value checks,
  `src/files.rs` safe file writing and backups, `src/sources.rs`, `src/packages.rs`;
  `local.Updates.policy` its password rules (polkit), one for each kind of change: update
  settings, software sources, held-back updates, packages and kernels;
  `local.Updates.Helper.conf` who may own and call its name on the bus;
  `local.Updates.Helper.service` and `updates-helper.service` how the bus starts it (through
  systemd); `apt-power-ok` the battery check for
  automatic updates, minimum in `/etc/default/apt-power-ok`
- `tray/`: the top-bar icon and notifications, program `updates-tray`: `src/main.rs` the loop
  and its timers, `src/icon.rs` the icon and menu, `src/bus.rs` notifications and network
  state, `src/files.rs` preferences, remembered state and the system's marks
- `data/local.SoftwareUpdater.desktop.in`: its menu entry; `data/local.Updates.Tray.desktop.in`:
  the icon's start at login; `data/systemd/flatpak-update.{service,timer}`: daily Flatpak updates
  and a fresh Flathub app list (system installation)
- `Cargo.toml`, `Cargo.lock`: the four programs as one project; `.cargo/config.toml` puts the
  build output in the hidden `.build/` folder (`.build/target/` Rust's own, `.build/dist/` the
  finished programs)
- `Makefile`: the everyday commands (`make help`, `dev`, `build`, `install`), which run the
  scripts in `tools/`
- `tools/build.sh` builds the programs into `.build/dist/`; `tools/install.sh` installs them;

## Not done yet

Compared with Linux Mint's Update Manager and Software Sources:

- Other kinds of kernel (low latency, real time) and kernels from outside Ubuntu's sources.
- Fetching a missing signing key from a key server (remove the source and add it again instead).
- System snapshots before updating (Timeshift): left out on purpose.
- A .deb package.
