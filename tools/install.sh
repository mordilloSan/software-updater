#!/bin/sh
# Installs the Software Updater (updates, history, sources, kernels, maintenance, firmware), its
# top-bar icon and its helpers for every user of this computer. (The Software Store installs
# itself the same way from its own folder, ../software-store; the two share nothing but the
# folder they are installed in.)
#   On this laptop:              sudo sh tools/install.sh
# Everything is a Rust program: build them first with tools/build.sh (they land in .build/dist/).
# They need no package beyond Ubuntu's desktop (GTK 4, libadwaita, PackageKit, Flatpak).
# Running it again updates the app and keeps your settings.
set -e
# (SRC: this app's folder, above tools/)
SRC=$(cd "$(dirname "$0")/.." && pwd)
R=${1:-}
LIB=/usr/local/lib/updates-app
for program in software-updater updates-check updates-helper updates-tray; do
  [ -f "$SRC/.build/dist/$program" ] || { echo ".build/dist/$program is missing: run tools/build.sh first (as yourself, not with sudo)" >&2; exit 1; }
done

# The app, its top-bar icon (updates-tray) and the checks the icon asks for, in the folder both
# apps are installed in. (What earlier versions left goes first: two other windows, "updates" and
# "software-manager", and until 0.23.0 "software-updater" was a link to the store's program.)
rm -f "$R/usr/local/bin/software-manager" "$R/usr/local/share/applications/local.Updates.desktop"
install -d "$R$LIB/bin" "$R/usr/local/bin"
rm -f "$R$LIB/bin/software-updater" "$R$LIB/bin/updates" "$R$LIB/bin/updates-check" "$R$LIB/bin/updates-tray"
install -m 755 "$SRC/.build/dist/software-updater" "$SRC/.build/dist/updates-check" "$SRC/.build/dist/updates-tray" "$R$LIB/bin/"
# ("updates" is an older name of the Software Updater, which an icon started before this install
#  may call until the next login.)
ln -sfn software-updater "$R$LIB/bin/updates"
ln -sfn "$LIB/bin/software-updater" "$R/usr/local/bin/software-updater"
ln -sfn "$LIB/bin/updates" "$R/usr/local/bin/updates"
ln -sfn "$LIB/bin/updates-tray" "$R/usr/local/bin/updates-tray"

# Its menu entry, and the top-bar icon starts at every login.
install -d "$R/usr/local/share/applications" "$R/etc/xdg/autostart"
sed "s|@BIN@|/usr/local/bin|" "$SRC/data/local.SoftwareUpdater.desktop.in" > "$R/usr/local/share/applications/local.SoftwareUpdater.desktop"
chmod 644 "$R/usr/local/share/applications/local.SoftwareUpdater.desktop"
sed "s|@BIN@|/usr/local/bin|" "$SRC/data/local.Updates.Tray.desktop.in" > "$R/etc/xdg/autostart/local.Updates.Tray.desktop"
chmod 644 "$R/etc/xdg/autostart/local.Updates.Tray.desktop"

# Settings: the root helper, a service on the system bus (local.Updates.Helper) that the bus
# starts when the app calls it: the program, its password rules (polkit), who may own and call
# its name on the bus, and how the bus starts it (through systemd). Then the battery check
# used by automatic updates.
install -D -m 755 "$SRC/.build/dist/updates-helper" "$R/usr/local/libexec/updates-app/updates-helper"
install -D -m 644 "$SRC/helper/local.Updates.policy" "$R/usr/share/polkit-1/actions/local.Updates.policy"
install -D -m 644 "$SRC/helper/local.Updates.Helper.conf" "$R/etc/dbus-1/system.d/local.Updates.Helper.conf"
install -D -m 644 "$SRC/helper/local.Updates.Helper.service" "$R/usr/share/dbus-1/system-services/local.Updates.Helper.service"
install -D -m 644 "$SRC/helper/updates-helper.service" "$R/etc/systemd/system/updates-helper.service"
install -m 755 "$SRC/helper/apt-power-ok" "$R/usr/local/bin/apt-power-ok"
install -d "$R/etc/default"
[ -e "$R/etc/default/apt-power-ok" ] || printf '%s\n' \
  '# Minimum battery charge (%) for automatic updates on battery; 101 = only when plugged in.' \
  'MIN=50' > "$R/etc/default/apt-power-ok"

# Daily Flatpak updates: on by default the first time, after that the app's setting decides.
new_timer=no
[ -e "$R/etc/systemd/system/flatpak-update.timer" ] || new_timer=yes
install -d "$R/etc/systemd/system"
install -m 644 "$SRC/data/systemd/flatpak-update.service" "$SRC/data/systemd/flatpak-update.timer" \
  "$R/etc/systemd/system/"
if [ -n "$R" ]; then
  [ $new_timer = yes ] && systemctl --root="$R" enable flatpak-update.timer
else
  systemctl daemon-reload
  # (the bus learns the helper's name, and a helper of the version before this one ends)
  systemctl reload dbus.service 2>/dev/null || true
  systemctl stop updates-helper.service 2>/dev/null || true
  [ $new_timer = yes ] && systemctl enable --now flatpak-update.timer
fi
echo "Software Updater installed."
