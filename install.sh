#!/usr/bin/env bash
# Build all plugins and install them into OpenDeck for the current user.
set -euo pipefail

usage() {
	cat <<'X'
Usage: ./install.sh [options]
  (none)       build, install, and load into the running OpenDeck
  --no-load    build and install, but leave the running OpenDeck alone:
               it uses the new versions from its next start
  --no-health  don't install or change the health check (deck-health)
  --dry-run    build and check everything, then say what would be installed
  --help       this text
X
}

load=1 health=1 dry=0
for a in "$@"; do
	case "$a" in
		--no-load) load=0 ;;
		--no-health) health=0 ;;
		--dry-run) dry=1 ;;
		--help | -h) usage; exit ;;
		*) echo "Unknown option: $a" >&2; usage >&2; exit 2 ;;
	esac
done

fail() { echo "install.sh: $*" >&2; exit 1; }

cd "$(dirname "$(readlink -f "$0")")"
[[ ${HOME:-} == /* ]] || fail "HOME isn't set"
CONFIG="${XDG_CONFIG_HOME:-$HOME/.config}"
[[ $CONFIG == /* ]] || fail "XDG_CONFIG_HOME must be a full path, not '$CONFIG'"

TARGET=x86_64-unknown-linux-gnu
DEST="$CONFIG/opendeck/plugins"
NAMES=(activevolume weather bosstimer timer sysmon dashboard)
# Everything of a plugin's folder that is installed, besides the program.
PARTS=(manifest.json icons layouts pi)

for c in cargo bsdtar python3 install; do
	command -v "$c" >/dev/null || fail "$c is missing"
done

packages=()
for n in "${NAMES[@]}"; do packages+=(-p "$n"); done
cargo build --release --locked "${packages[@]}"

# --- Put everything together and check it before touching what is installed ---

work="" replacing=0 done_with=()
finish() {
	local status=$?
	trap - EXIT
	if ((replacing)); then
		echo "install.sh: failed, putting the old versions back" >&2
		for id in "${done_with[@]}"; do
			# Still in new/: this one wasn't replaced yet.
			if [[ ! -e $work/new/$id ]]; then rm -rf "${DEST:?}/$id"; fi
			if [[ -e $work/old/$id || -L $work/old/$id ]]; then
				mv -T "$work/old/$id" "$DEST/$id" || {
					echo "install.sh: $id couldn't be put back; it is in $work/old" >&2
					work=""
				}
			fi
		done
	fi
	if [[ -n $work ]]; then rm -rf "$work"; fi
	exit "$status"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

if ((dry)); then
	work=$(mktemp -d)
else
	mkdir -p "$DEST"
	# On the same disk as the plugins, so that replacing one is only a rename.
	work=$(mktemp -d "$CONFIG/opendeck/.deckplugins-install.XXXXXX")
fi
mkdir "$work/new" "$work/old" "$work/dist"

for n in "${NAMES[@]}"; do
	id="dev.deckplugins.$n.sdPlugin"
	[[ -s target/release/opendeck-$n ]] || fail "the program opendeck-$n wasn't built"
	# Also here, for tools/fakedeck.
	install -Dm755 "target/release/opendeck-$n" "plugins/$id/$TARGET/bin/opendeck-$n"
	mkdir "$work/new/$id"
	for part in "${PARTS[@]}"; do
		if [[ -e plugins/$id/$part ]]; then cp -R "plugins/$id/$part" "$work/new/$id/"; fi
	done
	install -Dm755 "target/release/opendeck-$n" "$work/new/$id/$TARGET/bin/opendeck-$n"
	python3 -I system/check-plugin "$work/new/$id" || fail "$id isn't complete"
	(cd "$work/new" && bsdtar --format zip -cf "$work/dist/${id%.sdPlugin}.streamDeckPlugin" "$id")
done

if ((dry)); then
	echo "Everything is built and complete. Without --dry-run this would"
	for n in "${NAMES[@]}"; do echo "  install $DEST/dev.deckplugins.$n.sdPlugin"; done
	if ((health)); then echo "  install and turn on the health check"; fi
	if ((load)); then echo "  load the plugins into OpenDeck, if it is running"; fi
	exit
fi

# --- Replace the installed plugins: all of them, or none ---

replacing=1
for n in "${NAMES[@]}"; do
	id="dev.deckplugins.$n.sdPlugin"
	done_with+=("$id")
	if [[ -e $DEST/$id || -L $DEST/$id ]]; then mv -T "$DEST/$id" "$work/old/$id"; fi
	mv -T "$work/new/$id" "$DEST/$id"
done
replacing=0
for n in "${NAMES[@]}"; do echo "installed $DEST/dev.deckplugins.$n.sdPlugin"; done

# Packages for OpenDeck's Plugin Manager ("Install from file"), which
# refreshes the action list at once.
mkdir -p dist
mv -f "$work"/dist/*.streamDeckPlugin dist/
echo "packages in $(pwd)/dist"

# Before 2.0 the warnings key was a plugin of its own.
if [[ -d $DEST/dev.deckplugins.warnings.sdPlugin ]]; then
	echo "The warnings key is now part of the weather plugin: add it again from there, and remove the old plugin (dev.deckplugins.warnings.sdPlugin)."
fi

problems=0

# deck-health: restarts a plugin that has stopped (checked every 2 minutes).
if ((health)); then
	install -Dm644 system/deck-health "$HOME/.local/lib/opendeck/deck-health"
	for u in service timer; do
		install -Dm644 "system/deck-health.$u" "$CONFIG/systemd/user/deck-health.$u"
	done
	if ! { systemctl --user daemon-reload && systemctl --user enable --now deck-health.timer; }; then
		echo "The plugins are installed, but the health check couldn't be turned on." >&2
		problems=1
	fi
fi

if ((load)) && pgrep -x opendeck >/dev/null; then
	# Passed on to the running OpenDeck, which stops the old program and starts
	# the new one. OpenDeck itself is not restarted.
	jobs=()
	for n in "${NAMES[@]}"; do
		timeout 6 opendeck --reload-plugin "dev.deckplugins.$n.sdPlugin" >/dev/null 2>&1 &
		jobs+=($!)
		sleep "${INSTALL_PAUSE:-1}"
	done
	for i in "${!jobs[@]}"; do
		status=0
		wait "${jobs[$i]}" || status=$?
		# 124: the request was passed on, but the command didn't end by itself.
		if ((status != 0 && status != 124)); then
			echo "OpenDeck didn't load ${NAMES[$i]} (error $status). Restart OpenDeck to use the new version." >&2
			problems=1
		fi
	done
	echo "asked the running OpenDeck to load the plugins"
fi
exit "$problems"
