#!/bin/sh
# Builds the Software Updater's programs and puts them in .build/dist/, where tools/install.sh
# and tools/embed-in-yaml.py pick them up (Rust's own build files are in .build/target/).
# Run as yourself, not with sudo.
#   .build/dist/software-updater   the Software Updater                    (src/)
#   .build/dist/updates-tray       its top-bar icon                        (tray/)
#   .build/dist/updates-check      the checks the top-bar icon asks for    (core/)
#   .build/dist/updates-helper     the root helper behind the settings     (helper/)
# Needs, only for building (the built programs use what Ubuntu's desktop already has):
#   sudo apt install cargo pkg-config libgtk-4-dev libadwaita-1-dev
# The Rust libraries they use are fetched from crates.io, at the versions in Cargo.lock.
set -e
cd "$(dirname "$(readlink -f "$0")")/.."
cargo build --release --locked -p software-updater -p updates-core -p updates-helper -p updates-tray
mkdir -p .build/dist
for program in software-updater updates-check updates-helper updates-tray; do
  rm -f ".build/dist/$program"
  install -m 755 ".build/target/release/$program" .build/dist/
done
ls -l .build/dist/
