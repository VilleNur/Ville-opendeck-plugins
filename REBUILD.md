# Rebuilding the Stream Deck plugins

What a new version must do and why, so it can be written again from scratch. `README.md` has every view, setting and gesture.

## Goal

Useful keys and dials for a Stream Deck+ (8 keys, 4 dials, touch strip) with OpenDeck on KDE Plasma, Wayland and PipeWire. Light and fast: no Node.js, no Wine, almost no CPU while nothing changes.

## What was asked for

- **Volume:** a dial for the app in the focused window. Press opens a list of recent apps; after 5 s without input it goes back to the focused app. Hold or strip tap mutes. An app can be locked. Also dials for the output and the microphone.
- **Weather:** better than the catalogue's plugin, with a forecast and when rain or snow starts or ends. It asks for the place the first time. Views can be switched off.
- **Weather warnings:** official warnings for the chosen place, first only Finland's (FMI), since 2026-12-28 also other countries'. In the same plugin as the weather, with a search for the place.
- **Countdown timer:** tap starts 5 minutes and adds 5 more, hold cancels, hold with no timer rings at the next :00, only a faint symbol when no timer is set, everything adjustable in its settings. It stores the end time in a file, not in the key's settings, because an open settings page would overwrite it.
- **Boss timer:** a clock that turns bright 3 minutes before every full hour, redder each minute, and back to a clock at :03. Hold starts The First Descendant, or switches to it.
- **System monitor:** like Windows Task Manager on one dial; every page can be switched off.
- **Alerts:** WhatsApp, Telegram, mail and system updates on one key. Press shows that app or starts the update, or checks for updates when quiet. It also shows when one of the apps isn't running. Upkeep updates appear only in place of *Quiet* (a light reminder that never changes the key otherwise).

## Decisions

| Decision | Why |
|---|---|
| Rust, one small program per plugin | Light, and one that crashes doesn't take the others with it |
| Weather and warnings are one plugin with two actions (since 2.0) | Asked for. They share the place, the forecasts and the warnings, so the place is asked once and a weather key can mark a warning. If either half crashes the whole program ends, so that `deck-health` notices |
| Next Class moved to the TodayClasses repository (2026-12-28) | It shows nothing without that program. It and MelvorDeck get `sdk/` from this repository on GitHub, each in the exact version named in its `Cargo.toml` (since 2026-12-30). So a change here reaches them only when that is changed, and published commits must never be rewritten or removed. `deck-health` skips it where it isn't installed |
| Weather and Warnings have no default place. The place chosen last is kept in the plugin's global settings and copied into keys that have none | A built-in city is wrong for everyone else, and a key showing the wrong city looks right. Asking on every key would be tiresome. Copied, not looked up, so moving one key doesn't move the others |
| Large, bold, nearly white text; little of it | Small grey text can't be read on the device |
| Alerts clear when the app's tray icon shows nothing unread | They then clear however the message was read, also on the phone |
| Messages are only counted, never read or shown | Privacy |
| MailCraft's icon is read when it signals a change (`NewIcon`), with a check every 15 minutes in case a signal was missed | Mail isn't urgent, and the notification shows new mail anyway. The other two icons cost little and are still read every 4 or 16 s |
| *New mail* can be a row without flashing, or a dot or number in the corner; the default is the flashing row. Such mail comes after messages for a tap, but before system updates | Frequent mail kept the key flashing and took the tap from messages. A limit on how often it flashes was left out: still a distraction, and one more setting. Filtering by sender would mean reading the mail notifications, which the key promises not to do |
| With mail in the corner over the Upkeep updates, clearing takes two presses: the mail first, then the updates | Hidden updates stay away until a newer version, too much for someone who only wanted the dot gone |
| From Upkeep the alerts key shows only Upkeep's own updates, not those of the Fancy Tasks NG taskbar | They have a desktop notification of their own, with a button, and few people know what "taskbar" meant there |
| Roll Call first, Upkeep without it (2027-01-01) | Ville uses Roll Call in place of Upkeep's tray icon. It has Upkeep's updates and others, such as Fancy Tasks NG, and leaves out what was skipped or paused there. Opening Upkeep left it in the tray, where it wakes the processor all the time. Others may have only Upkeep, so that still works |
| A tap on the quiet key looks for packages and app updates at once (1.4.1, 2027-01-01) | Asked for: one tap for everything. Each needs its tick under *Sources*; app updates also need *Hide empty rows*, or they couldn't show. "Checking" stays until both are done. If one fails, the other still counts, and only the package check says *Check failed*. Roll Call gets a plain `check`, so there is no notification: the key shows it |
| The key reads the app updates again when Roll Call's or Upkeep's `state.json` has a new time, looked at in the 10-second wake-up it has anyway (1.4.2, 2027-01-01) | An update installed without the key stayed on it for up to 5 minutes. Reading every 30 s would cost about 5 minutes of processor time a day, as each read starts Python and Upkeep's command (0.09 s). inotify would be faster, but both programs replace the file, so it means watching folders that may not exist. The 5-minute read stays for what changes no file, such as a pause that ends. The times are noted before reading, so a save during a read isn't missed. Reading every 15 s after a tap is gone |
| The key asks Upkeep itself (`upkeep status --json`) | It went through the author's own `github-updates`, which isn't published, so nobody else could use it. Upkeep documents the command, and it needs no network |
| The alerts key leaves out apps that aren't installed (1.5, 2027-01-02) | For a new user it began with "Not running", "off" and "Check stale" about programs they never had. An app that runs or sends an alert counts in any case. `installed` looks for the launcher, and for the `arch-update` command |
| A volume lock is saved in the runtime folder (`locks.rs`, 1.3, 2027-01-02) | A change of profile or a restart forgot it. Not in the key's settings: the settings page writes those back whole. With the process's start time, as a number can go to another process, and without the window's title, which can be private |
| The settings pages share their colours and words (2027-01-02) | The alerts key had a mint, amber and lilac of its own, and "Frame" was "Key frame" elsewhere. Keys with the old colours get the new ones (`shared_colours`). "Noto Sans" is gone from *Key text*, as it is what *Original* means |
| All six are under one heading in OpenDeck, *Ville's plugins*, without a heading icon (2026-12-30) | It says whose they are, and OpenDeck puts plugins with the same heading together, so a plain *Volume* could mix with someone else's. It would take the icon of whichever loads first. The IDs (`dev.deckplugins.activevolume`, `…dashboard`) keep their old names: saved keys point to them, and nobody sees them |
| `install.sh` always installs all six | Choosing was considered: they take 13 MB, and an update would have to remember the choice |
| Apps start outside OpenDeck (`separate_command`) | Restarting OpenDeck would close them, or stop an update halfway |
| Warnings sends the tag (ETag) of the feed it has, and FMI answers 304 with no data if nothing is new. The whole feed (390 KB) is still downloaded once an hour, and after a failure | Most checks then download nothing. The full downloads make sure that a wrong "nothing new" can't hide a warning for long |
| Warnings keeps the last good forecast for 2 hours when downloads fail, marked as stale, also while no key shows it | One failed download made a known risk such as thunder disappear from the key, and so did a change of deck page during an outage |
| Weather and Warnings retry a failed download after 5, 10, 20 and 40 s, then every minute | After a wake-up the first try comes before the network is up (about 4 s). Waiting a minute left the keys stale that long |
| A timer whose key left the deck is ended only if OpenDeck's saved profile no longer has a timer in that place | A deleted key and a change of profile look the same to the plugin, and a timer must keep running on another profile. If the file can't be read, the timer goes on |
| What was cleared on the alerts key is saved, and forgotten only when the app's icon has been there for 2 minutes and shows nothing unread | Cleared alerts came back after each restart. An app that has just started shows nothing unread until it has connected |
| Warnings says *Incomplete* when part of the feed can't be read, or a warning names an area it doesn't recognise | "No alerts" must never hide a warning that was missed |
| The place's country decides the warnings' source. Services that can be asked about a point (DWD, MET Norway, NWS, ECCC) are used before MeteoAlarm | Exact, and small: Germany's MeteoAlarm feed alone is 1.4 MB. Finland stays with FMI's own feed |
| The plugin downloads MeteoAlarm's area outlines itself when a place needs them, and keeps them simplified to 500 m (since 2.4) | Its feeds name most areas only by code. Until 2.3 the outlines were built in (`emma.txt`), but they belong to EUMETNET, and nothing says that others may publish them. The file is read as a stream: whole, its 31 MB would need hundreds of MB of memory. Near a border both areas count, because the outlines aren't exact |
| MeteoAlarm's newest file is found through GitLab's list of the project | The file's name has a date, and there is no address for the newest one |
| *Current warnings* in the settings shows the original text, source and time of issue | MeteoAlarm's terms ask for them, and a key has no room. MeteoAlarm's feed lacks the text, so the original warnings are fetched only while the settings are open |
| A country without a source says *No source* | "No alerts" would be a lie |
| A Finnish town's region comes from the town search. A place saved without its country is looked up there once by its name and position, and the answer is saved. Only one that was typed as numbers needs MeteoAlarm's map | Exact also near a border, and Finland doesn't depend on MeteoAlarm |
| The list of municipalities and their regions is built in (`weather/src/municipalities.rs`, from Statistics Finland) | It changes at most once a year, and the key must not depend on a second service |
| Rain times come from MET Norway's radar nowcast where there is one, and from Open-Meteo after it ends or elsewhere (since 2.1) | Open-Meteo's times for Finland are guesses between whole hours. On 2026-12-28 it said rain until 14:00 in Bergen while the radar saw a dry gap until 13:10. Radar data older than 30 minutes isn't used |
| A single wet 5-minute step doesn't count as rain, and 10 dry minutes don't end it | The radar's steps flicker, and the key would change its mind all the time |
| Forecast risks look at the coming hours for gusts, heat and cold too, and each has its own setting | Asked for. Before, only the current gusts counted, so a storm was named when it was already there |
| Holding the warnings key opens the official page, also when there is no warning | The key has room for a few words only |
| The views are shown in the order they are saved in | Asked for more options. Keys saved before that keep their order, because it was always the plugin's |
| The dial and the key share the settings `back` and `hold`, but the dial goes back after 30 s by default and a weather key never does | A dial is turned to look at something; a key is left on the view one wants to see |
| The radar decides whether it rains right now, on every view and the dial. Thunder is left to the forecast | On 2026-12-28 Open-Meteo had drizzle in Bergen for hours while the radar saw a dry spell of over an hour |
| Since 2.6 one view, *Coming weather* (`ahead.rs`), replaces those for the next hours, the next days, the next change, today and tomorrow. The seven old views are gone | Asked for, after trying them all. The columns are chosen in the settings, and fewer columns are larger. It exists twice, so that a key can have hours and days. `ahead::update` carries saved keys over |
| Days have a colour of their own in *Coming weather* (lilac by default) | Asked for: "Tue" beside "15:00" was easy to misread. Orange, blue and light blue already mean high, low and rain |
| The bottom line about the next change says how much falls and until when, not what | "Drizzle" only repeated the icon above it |
| No chance of rain in the column of a change that the radar has seen | "12%" stood under rain that was 10 minutes away |
| A forecast risk that an official warning is also about shares its card, marked *!!* | Asked for: agreement makes a warning more certain, and the same wind twice only took room. Matched by the words the services use (`risks.rs`, `is_about`) and the time ±1 h. Warnings for the sea don't count, as the forecast is for a town |
| "Forecast" on the keys, Open-Meteo only in the settings | "Meteo" was taken for a weather service. The names show only when there is nothing to warn about or something is wrong: a warning needs the room |
| The colour of an official warning is the top edge of a weather key | A corner covered text on views that have some there |
| A weather key drops an old forecast: after 2 hours what it says about now, after 12 the coming hours and days | It kept the last temperature for ever, and said "Dry for 3 h" without any data. The rain texts now promise only as many hours as are known |
| The radar also decides about heavy rain and snow among the forecast risks, on both keys, for the hours it sees | A key said "Heavy rain" while the radar was dry. The warnings key asks for the radar only when rain or snow is forecast |
| Weather keys show warnings in the time of the place, the warnings key in the computer's | On a weather key they stand beside a forecast in local time. The warnings key may have no forecast, and so doesn't know the offset |
| Warnings of the same kind and level that follow each other are one card. The list in the settings keeps them apart | FMI has one for each day, so "to 00:00" was wrong when it went on. Not for the whole country, where they may be different places |
| Canada's warnings keep their whole name, Germany's violet is a level of its own, and the list says that the NWS colours are ours | ECCC's licence allows no changes to a warning. Checked 2026-12-28 with the terms of every source |
| All downloads use `curl` (`web.rs`) | There were two methods. Without the library the program is 2 MB instead of 6 |
| Requests to MET Norway, and only those, carry a GitHub page as contact (`CONTACT` in `web.rs`) and the version | They ask for it, and may block programs without it. They don't accept a private repository, so it is this public one |
| A dry spell is told with both ends, "Dry 15:30–18:00" | "Dry till 16:00" under rain that went on until 15:30 was read as dry now |
| Light rain in the hourly forecast doesn't count when the radar sees none for half of that hour and the 15-minute forecast has the rest dry. Heavier rain needs the whole hour | The radar reaches 2 hours, so the second hour was never covered in full and kept its drizzle |
| Rain and wind share a view | A rain chart is empty on most days |
| *Next change* ignores small changes, such as overcast to partly cloudy | It would nearly always have something to say, and nothing that matters |
| The new views use only what was already downloaded (and `cloud_cover`, in the same request) | No extra traffic for more views |
| MIT licence, and a table of the data's own terms in the README | All libraries allow it. The weather data has other terms, and a stranger has to see them |
| Bug reports yes, pull requests no | Asked for: a project for one person. GitHub can switch pull requests off for a repository |
| `jiff` for times and `zbus` 6 for D-Bus (2026-12-28) | `chrono`, `zvariant`, `zvariant_derive` and `zbus_names` are no longer maintained. `jiff` gave the same times as `chrono` over 2024–2031 in seven time zones. It doesn't read year 9999, which some services use for "no end": `api::timestamp` does |
| `resvg` stays at 0.47 | From 0.49 it draws many app icons without their gradients. The unmaintained `rustybuzz` and `ttf-parser` are only in `tools/fakedeck`, through OpenDeck's own strip renderer, and in no plugin |
| `install.sh` replaces all six plugins or none | It used to delete the old folder before copying the new one. Now all are built and checked first, then swapped by renaming, and put back if one fails |
| Ready-made files for each release (2026-12-30): `package.py` makes one `.streamDeckPlugin` for each plugin, with the licences of its libraries | Asked for. Without them everyone needs Rust and gets all six. The health check stays with `install.sh`, as OpenDeck installs only plugins |
| GitHub builds those files on Ubuntu 24.04 (`packages.yml`, started by hand), but doesn't publish them | Built on Arch, Volume needs glibc 2.43 (`acosf`, `atan2f`) and doesn't start on Ubuntu 24.04 or Debian 13. The workflow can only read, so the files are checked before anyone else gets them |
| KWin scripts are written only to `XDG_RUNTIME_DIR` | Anyone can write to /tmp, and KWin runs what is in the file |
| The forecast's position has three decimals, the others two | Two are enough for rain and warnings. Open-Meteo corrects for height, and in the mountains 1 km is several degrees |
| Forecast files are named by a hash and lose their position; older than a day are removed | The names used to have the coordinates. A hash can be guessed by trying places, so the folder is also closed to others |
| Library updates by hand, no Dependabot pull requests | Pull requests are off. The weekly audit tells about real holes |
| `rustfmt.toml` with 140 characters | Closest to how the code was already written |
| The README says at the top that an AI wrote it | Asked for. People should know before they run it |
| A public copy starts with a fresh history | The old one has the code of Next Class, a built-in home town and earlier versions that need the removed outlines |
| `deck-health` runs outside OpenDeck | It has to work when a plugin has stopped |
| `deck-health` checks every 2 minutes and logs only problems | Every 30 seconds with two log lines each made 13 % of the user journal, and it had never needed to restart anything. A missing plugin is checked again 15 seconds later in the same run |
| `deck-health` looks for OpenDeck in the service's control group when systemd has no main process for it (2026-12-30) | OpenDeck can restart itself. systemd then says `MainPID=0` though it runs, and the check did nothing for 12 hours |

## What did not work

- **X11 tools or Windows plugins for the focused window:** Wayland hides it. A small KWin script has to report it.
- **Loading the KWin script again under the same name:** KWin gave back a dead copy and no focus changes arrived. Use a new name at every start.
- **Trusting the number KWin gives a script** (6.8.4, 2027-01-01): it is how many are loaded, plus one. When an older script still has it, or left its D-Bus path behind, the new one never runs, and `run` says nothing. Volume then heard of no windows after a reload. `sdk/src/kwin.rs` looks which numbers are in use, and loads once more when it gets one of them.
- **Matching sound to a window by its process only:** browsers play from a helper process, so include child processes, then compare names.
- **A pulse on a key that redraws every 10 s:** it can't be seen. Redraw every second while something flashes, and only then.
- **Checking for work every 0.1 s:** sleep until the next thing is due.
- **`gtk-launch org.telegram.desktop`:** the name already ends in `.desktop`, so the file wasn't found. Give the full file name.
- **Counting messages from notifications only:** anything that came while the plugin was restarting was missed. The tray icons have to be checked too.
- **Trusting ZapFast's icon right after a notification:** with its window hidden, ZapFast draws the unread badge up to 30 seconds late, so clearing an alert after 15 seconds without a badge dropped real messages. The key now waits up to a minute for the first badge.
- **Reading MailCraft's tray icon every 16 seconds:** its picture is 256x256, about 1 MB of text from `busctl` each time. That made the alerts key use more processor time than all the other plugins together.
- **Reading MailCraft's icon the moment it signals a change:** the icon changes just before the notification is sent, so one mail was counted twice. Wait 3 seconds.
- **Reading only region codes in FMI's warnings:** a warning for part of a region lists municipality numbers instead, so the key said "No alerts". In 72 feeds from 2026 this was always Lapland or North Ostrobothnia. Lake Saimaa has no code at all, only a name; it must not make the key say *Incomplete*.
- **Taking every release of a volume dial as a press:** a turn while the dial was pressed also muted, opened the picker or switched the device. OpenDeck says `pressed: false` with every turn, so the plugin itself must remember that the dial was turned.
- **MeteoAlarm's severity as the level:** in the feeds of 2026-12-28, 166 of 205 orange warnings said *Moderate* or *Minor*. The colour in the title is the official one.
- **Taking every area code 8xx as a sea area:** in Austria they are ordinary districts.
- **Open-Meteo's hourly gusts as those of the hour that begins:** they belong to the hour that *ends* then, so gusts that were already over would have been named as a risk.
- **`GB` in MeteoAlarm's page address:** it must be `UK`; the page for `GB` is empty.
- **`point=40.70` for weather.gov:** it refuses trailing zeros.
- **Day length from the clock times only:** a sunset after midnight, or a midnight sun from 00:00 to 00:00, gave "0 h 0 min". Count the dates too.
- **Drawing the temperature on the Weather key at one fixed size:** from −10 °C the white minus sign lay on the white cloud, so −12.5° looked like 12.5°. The size now comes from the widths of the characters, and a long temperature gets a smaller picture.
- **Reading the batteries only in the regular sample:** System Monitor's Batteries page said "No batteries" for up to one update each time it opened. They are now read when the page is drawn, at most every 30 seconds.
- **Reading the SSD temperature in every sample:** it woke an otherwise idle SSD every 2 seconds, though only the Temps page shows it. It is now read when that page is drawn, once per sample.
- **Flicker in OpenDeck's settings window** comes from its own web view, not from the plugins.
- **Flicker on the device** followed the USB port and the cable's route, not the plugins.
- **Helper programs started plainly:** a reload kills the plugin, and its `pactl subscribe` stayed behind each time. Start long-running helpers with `deck_sdk::end_with_plugin`.
- **Adding up an app's processor time before comparing two samples:** the app's use disappeared whenever one of its processes ended. Compare each process first.
- **An open settings page overwriting what a key press changed:** the page must listen for `didReceiveSettings`.
- **Forgetting a key when it leaves the deck:** changing the profile wiped the alerts it had counted. They are now kept aside until it returns.
- **Trusting that an update check worked:** a failed check looked like a finished one. The key says "Check failed" until one works.
- **Not a problem, checked 2026-12-22:** the volume plugin's D-Bus name after a reload. zbus takes it over from the old copy, so no retry is needed.

## How to check a rebuild

1. `cargo test --workspace --locked`, `python3 -m unittest discover -s tests`, `cargo clippy --workspace --all-targets`, and `tools/fakedeck` for pictures of the keys and the strip without the hardware.
2. `./install.sh --dry-run`, then `./install.sh`, and see that all six run and their logs are clean.
3. Try the gestures by hand: turning and pressing can't be tested without the device.
4. Volume: focus a browser with sound playing, reload the plugin, and see that it still follows the focus. `dbus-monitor --session "interface='dev.deckplugins.ActiveVolume'"` must show a call for every window.
5. Alerts: send a real message, read it on the phone, and see the key clear.
6. Start an app from the key, restart OpenDeck, and see that the app stays open.
7. `./package.py --local`, and see that all six files are made.

The layout and each key's settings are in `~/.config/opendeck`, not here.
