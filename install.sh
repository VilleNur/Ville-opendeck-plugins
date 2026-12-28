#!/usr/bin/env bash
# Build all plugins and install them into OpenDeck.
# Usage: ./install.sh            build, copy, and hot-load into the running OpenDeck
#        ./install.sh --no-load  build and copy only (OpenDeck picks them up on next start)
set -euo pipefail
cd "$(dirname "$0")"

TARGET=x86_64-unknown-linux-gnu
DEST="${XDG_CONFIG_HOME:-$HOME/.config}/opendeck/plugins"
PLUGINS=(
	"dev.deckplugins.activevolume.sdPlugin:opendeck-activevolume"
	"dev.deckplugins.weather.sdPlugin:opendeck-weather"
	"dev.deckplugins.bosstimer.sdPlugin:opendeck-bosstimer"
	"dev.deckplugins.timer.sdPlugin:opendeck-timer"
	"dev.deckplugins.sysmon.sdPlugin:opendeck-sysmon"
	"dev.deckplugins.dashboard.sdPlugin:opendeck-dashboard"
)

cargo build --release -p activevolume -p weather -p bosstimer -p timer -p sysmon -p dashboard

mkdir -p "$DEST"
for entry in "${PLUGINS[@]}"; do
	id="${entry%%:*}"; bin="${entry##*:}"
	mkdir -p "plugins/$id/$TARGET/bin"
	install -m 755 "target/release/$bin" "plugins/$id/$TARGET/bin/$bin"
	rm -rf "${DEST:?}/$id"
	cp -r "plugins/$id" "$DEST/$id"
	echo "installed $DEST/$id"
done

# Before 2.0 the warnings key was a plugin of its own.
if [[ -d "$DEST/dev.deckplugins.warnings.sdPlugin" ]]; then
	echo "The warnings key is now part of the weather plugin: add it again from there, and remove the old plugin (dev.deckplugins.warnings.sdPlugin)."
fi

# deck-health: restarts a plugin that has stopped (checked every 2 minutes).
install -Dm644 system/deck-health "$HOME/.local/lib/opendeck/deck-health"
for u in service timer; do
	install -Dm644 "system/deck-health.$u" "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/deck-health.$u"
done
systemctl --user daemon-reload
systemctl --user enable --now deck-health.timer

# Also produce .streamDeckPlugin packages (zip files) for OpenDeck's
# Plugin Manager → "Install from file", which refreshes the action list live.
mkdir -p dist
for entry in "${PLUGINS[@]}"; do
	id="${entry%%:*}"
	rm -f "dist/${id%.sdPlugin}.streamDeckPlugin"
	(cd plugins && bsdtar --format zip -cf "../dist/${id%.sdPlugin}.streamDeckPlugin" "$id")
done
echo "packages in $(pwd)/dist"

if [[ "${1:-}" != "--no-load" ]] && pgrep -x opendeck >/dev/null; then
	# Forwarded to the running instance (single-instance): stops the old plugin
	# process if any, starts the new one. OpenDeck itself is not restarted.
	for entry in "${PLUGINS[@]}"; do
		opendeck --reload-plugin "${entry%%:*}" >/dev/null 2>&1 &
		sleep 1
	done
	echo "asked the running OpenDeck to load the plugins"
fi
