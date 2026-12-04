#!/usr/bin/env bash
# Baut Backsync und richtet die Benutzerinstallation mit Tray-Autostart ein.
set -euo pipefail

cd "$(dirname "$0")"

cargo run --release -- install "$@"
