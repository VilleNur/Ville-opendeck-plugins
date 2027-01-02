# Ville's OpenDeck plugins

> ## 🤖 Made with AI
> **The code, tests, texts and icons here were written by an AI assistant**, Claude by Anthropic, in Claude Code. Ville decided what to make, tried it on a Stream Deck+ and asked for changes.
>
> Don't assume that a person has checked every line. Look through the code before you run it, and expect mistakes. The plugins themselves have no AI in them and send nothing to one.

Six native Rust plugins for [OpenDeck](https://github.com/nekename/OpenDeck), made for a Stream Deck+ on KDE Plasma 6 (Wayland) with PipeWire. None of them needs Node.js or Wine.

![Weather, warning, boss clock and timer keys, and the touch strip with the weather and the system monitor](docs/keys.png)

| Plugin | What it is for | What it needs |
|---|---|---|
| [**Weather and Warnings**](#weather) | *Weather*: the weather now and in the coming hours and days on a key or dial, with the minute when rain or snow starts or stops. [*Weather Warnings*](#weather-warnings): a key with the official warnings for your town, in Finland, most of Europe, the USA and Canada | Internet, `curl`. No account or API key |
| [**Volume**](#volume) | A dial or key for the volume of whatever app is in the **focused window**, so you never look for the right slider. Two more for the speakers and the microphone | PipeWire, `pactl`, KDE Plasma |
| [**Hourly Boss Timer**](#hourly-boss-timer) | Made for the game **The First Descendant**: a clock key that lights up before the Wall Crasher boss appears in Axion Plains, every hour at :00. Works for anything else that happens once an hour | Nothing. Holding the key starts the game through Steam |
| [**Countdown Timer**](#countdown-timer) | A kitchen timer on a key: tap for 5 minutes, tap again for 5 more, hold to cancel | `paplay` and `notify-send` for the alert |
| [**System Monitor**](#system-monitor) | A small task manager on one dial or key: processor, graphics card, memory, network, disk, temperatures and the batteries of wireless devices | An AMD graphics card for the GPU pages |
| [**Message & Update Alerts**](#message--update-alerts) | One key that counts new WhatsApp, Telegram and mail notifications and shows waiting system updates | The apps it was made for: ZapFast, Telegram Desktop, MailCraft and Arch-Update |

A seventh key, **Next Class**, is in [Vartti](https://github.com/VilleNur/vartti), an app for students in Turku: it shows your next class and its room.

They are tested on one computer: Arch Linux (CachyOS), OpenDeck 2.14 from a normal package, an AMD graphics card and a Stream Deck+. Other set-ups may need changes. This is a hobby project, not connected to Elgato, OpenDeck, the weather services or the makers of the apps and games named here.

**The weather warnings are a convenience, not a safety system.** A key can be late, wrong or offline. For decisions that matter, use the official service of your country.

**Bug reports are welcome, code contributions are not:** this is a one-person project. See [CONTRIBUTING.md](CONTRIBUTING.md). You are free to make your own version.

## Install

You need OpenDeck, `curl`, and `pactl` (from `libpulse`, works with pipewire-pulse). Focus tracking needs KDE Plasma (KWin). There are two ways to install:

| | Ready-made | From source |
|---|---|---|
| What you get | Only the plugins you choose | All six, and the [health check](#health-check) |
| Needs also | A 64-bit Intel or AMD computer with glibc 2.39 or newer, such as Ubuntu 24.04, Debian 13 or Fedora 40 | A recent Rust (tested with 1.101), `bsdtar` and Python 3 |

### Ready-made

1. Download the plugins you want from the [latest release](https://github.com/VilleNur/Ville-opendeck-plugins/releases/latest). Each `.streamDeckPlugin` file is one plugin.
2. In OpenDeck, open the **Plugin Manager**, choose **Install from file** and pick the file.

They are then in the action list under *Ville's plugins*. To update, install the newer file the same way: your keys and settings stay. GitHub builds the files from the code here, with `package.py`.

### From source

```bash
git clone https://github.com/VilleNur/Ville-opendeck-plugins.git
cd Ville-opendeck-plugins
./install.sh
```

The script does the following:

1. Builds the six programs with `cargo build --release --locked` and checks that every plugin is complete.
2. Puts them in `~/.config/opendeck/plugins/`. If anything fails here, the old versions of all six come back.
3. Writes installable packages to `dist/*.streamDeckPlugin`.
4. Turns on a small check that restarts a plugin if it stops (see *Health check*).
5. Asks the running OpenDeck to load the plugins with `opendeck --reload-plugin <id>`. This does not restart OpenDeck.

All the keys and dials are in OpenDeck's **action list** under *Ville's plugins*. The list only refreshes when OpenDeck restarts or when a plugin is installed through the Plugin Manager. To make the new actions appear in the list, do one of these:

- Restart OpenDeck, or
- Open the **Plugin Manager**, choose **Install from file** and pick the files in `dist/`.

| Option | What it does |
|---|---|
| `--dry-run` | Builds and checks everything, says what it would install, and installs nothing |
| `--no-load` | Installs, but leaves the running OpenDeck alone: it uses the new versions from its next start |
| `--no-health` | Doesn't install or change the health check |

If OpenDeck or the health check doesn't accept something, the script says so and ends with an error, but the plugins are installed. It respects `XDG_CONFIG_HOME`.

**To go back to an older version:** `git checkout <commit>` and run `./install.sh` again. Settings and saved timers work with both.

The script installs all six. To keep only some, use the ready-made files, or delete the folders of the others from `~/.config/opendeck/plugins/` afterwards and restart OpenDeck. The next `./install.sh` brings them back.

**To uninstall:** remove the plugins in OpenDeck's Plugin Manager, and run `systemctl --user disable --now deck-health.timer`. The health check's files stay until you delete them: `~/.local/lib/opendeck/deck-health`, and `deck-health.service` and `deck-health.timer` in `~/.config/systemd/user/`. What the plugins saved is in `~/.local/state/deckplugins/` and `~/.cache/deck-weather/`, or under `XDG_STATE_HOME` and `XDG_CACHE_HOME` if you use those.

OpenDeck keeps your layout and each key's settings in `~/.config/opendeck/`, not here. Back that folder up separately.

## Privacy

Only the weather plugin goes online by itself. It sends the position of the town you chose, and what you type into the town search, to [Open-Meteo](https://open-meteo.com/). In and around the Nordic countries the position also goes to MET Norway for the rain radar. For warnings, Bright Sky (Germany), MET Norway, the NWS (USA) and ECCC (Canada) get it too. FMI is told nothing about your place, and MeteoAlarm only the country. Like any website, they see your IP address. The position is rounded: to about 100 m for the forecast, because Open-Meteo corrects the temperature for the height of the ground, and to about 1 km for the others.

The other five send nothing about you anywhere. When the alerts key checks for updates, it starts Arch-Update's own check, which asks your system's package servers, and Roll Call's or Upkeep's, which ask GitHub and where else your apps come from. The key sees notifications arrive, but only looks at which app sent them. The volume plugin sees which window has focus, and keeps that to itself. There are no statistics and no reports to the author.

**What stays on your computer:**

| Where | What | How long |
|---|---|---|
| OpenDeck's settings | Each key's options, with your town and its position, and the last town for new keys | Until you remove the key or the plugin |
| `~/.cache/deck-weather/` | The latest forecasts, without the place or its position, and MeteoAlarm's map of areas | Forecasts older than a day are removed at the next download |
| `~/.local/state/deckplugins/` | Running timers, which alert sources you have cleared, and which app updates you have hidden. Nothing about messages | Until you delete it |

Only your own user can open the last two folders. You can delete the cache at any time: the plugin downloads what it needs again.

```bash
rm -r ~/.cache/deck-weather
```

## Health check

`system/deck-health` restarts one of these plugins if it has stopped, checked every 2 minutes. It works when OpenDeck is started by Plasma's autostart, and otherwise does nothing. A plugin that keeps stopping is restarted less and less often, up to every 6 hours. It logs only restarts and errors: `journalctl --user -u deck-health`. It lives outside OpenDeck, in `~/.local/lib/opendeck/`, with a service and timer in `~/.config/systemd/user/`. `install.sh` installs it. To turn it off: `systemctl --user disable --now deck-health.timer`.

## Message & Update Alerts

One key for "is there anything new?". It counts new messages from three apps and shows when system updates wait. It never shows or saves what a message says.

| Row | Counts | From |
|---|---|---|
| WhatsApp | New messages | [ZapFast](https://github.com/crmne/zapfast), a WhatsApp app for Linux |
| Telegram | New messages | [Telegram Desktop](https://desktop.telegram.org/) |
| Mail | New mail | [MailCraft](https://github.com/UCSLabs/mailcraft) |
| Updates | Waiting system updates | [Arch-Update](https://github.com/Antiz96/arch-update) ([Cachy-Update](https://github.com/CachyOS/cachy-update) on CachyOS) |

These are other people's projects, and have nothing to do with this one. The key was made for exactly these programs, and other WhatsApp or mail apps don't work with it. Those that aren't installed are left out, and you can untick others under *Sources*. When nothing waits, the key says **Quiet**.

A tap shows the app with the latest message, starts the updates, or checks for package and app updates when it is quiet. Holding clears the counts. Both can be changed, as can the layout, how long the key flashes, and whether old alerts expire.

**If you get a lot of mail,** choose under *Display* how the key shows it (*New mail*):

| Choice | On the key | Flashes | A tap opens |
|---|---|---|---|
| Row, flashing | A row like the others (the default) | Yes | The newest alert, mail or message |
| Row, no flashing | A row like the others | No | Messages first, then mail |
| Dot in the corner | A small dot, and otherwise what it would show without mail | No | Messages first, then mail |
| Number in the corner | The same with the number of new mails, 9+ above nine | No | Messages first, then mail |

The number counts mail notifications since the last time everything was read or the key was cleared, so it can differ from the number of unread mails.

**How it works:** the code is in `dashboard/src/alerts.rs`. It counts desktop notifications from those apps. An app's count clears when its tray icon shows nothing unread: ZapFast's number badge (found by shape; it can come late, so the key waits up to a minute for it), Telegram's icon name (`-attention`), MailCraft's red dot. If the icon shows something unread that the key hasn't counted (the notification was missed, for example while the plugin restarted), the key shows 1 within about 16 seconds, for mail within 15 minutes. MailCraft's icon is a large picture that is slow to read, so the key reads it 3 seconds after MailCraft signals that the icon has changed, 8 seconds after a mail notification, and otherwise only every 15 minutes. Alerts cleared on the key stay away until the messages have been read or a new one comes, also after a restart (kept in `~/.local/state/deckplugins/alerts.json`). If a count stops clearing or clears too early after an app update, check that app's tray icon first. `DECK_TEST_WA`, `DECK_TEST_TG` and `DECK_TEST_MAILDOT` (`0` = nothing unread, `1` = unread) test against the real icons with `cargo test -p dashboard`.

When one of these apps hasn't been running for a minute, the key says **Not running** and shows *off* on its row, also with *Hide empty rows* on. With nothing else waiting, a tap set to *Show latest app* then starts it. This can be turned off in the key's settings, and unticking an app under *Sources* leaves it out. Apps opened from the keys run on their own (`separate_command` in the SDK), so restarting OpenDeck doesn't close them.

When the key would only say *Quiet*, it can show waiting app updates instead (`dashboard/src/github.rs`). They come from the [Roll Call](https://github.com/VilleNur/roll-call) widget, if it is installed and has looked for updates, and otherwise from [Upkeep](https://github.com/lcestou/upkeep). Neither is needed: without them the key leaves app updates out. For Upkeep, turn on **Add the upkeep command** in its settings, where it is off by default. The card is grey and never flashes. A tap set to *Show latest app* opens the program they came from, Roll Call in a window of its own; nothing is installed without asking. When nothing is waiting, the tap has Roll Call, or without it Upkeep, look for new updates, together with the package check. Clearing alerts hides these updates until a newer version comes (kept in `~/.local/state/deckplugins/alerts.json`). It needs *Hide empty rows* and can be turned off under *Sources*. The key asks Roll Call's `waiting` or `upkeep status --json` (no network) within about 10 seconds after either program saves its list, and otherwise every 5 minutes.

## Volume

The plugin has three actions. The main one controls the app you are looking at: click a game and the dial turns the game, click the browser and it turns the browser. All three work on a dial or a key. If you turn a dial while it is pressed, only the turn counts: letting go is then not a press or a hold.

### Focused App Volume

| Input | Action |
|---|---|
| Turn | Volume up/down. The default is 2% per notch. Turning up also unmutes |
| Press dial | Open the app picker: *Follow focus*, then the apps you used last that have sound (or your favourites, a setting) |
| Hold the dial (½ s) / tap strip | Mute / unmute |
| Long-touch strip | Reset to 100% and unmute |

In the picker, turn to choose. **Press** controls that app until the dial has been idle for 5 s. **Hold** locks onto it, so focus changes don't move the dial. Pick *Follow focus* to unlock. The lock stays when you change profile or restart OpenDeck. The lock also ends when that app quits. On a key, a press mutes and a hold locks or unlocks the app shown.

The touch strip shows the app's icon, its name, the volume and a bar. A small line at the bottom says *focused app*, *last app with sound*, *locked*, *not playing audio* or *focus tracking failed*. A lock icon appears in the top-right corner while locked.

### System Output Volume / Microphone Volume

These control the default output device and the default input device.

| Input | Action |
|---|---|
| Turn | Volume up/down |
| Press dial / tap strip | Mute / unmute |
| Hold the dial / long-touch strip | Make the next device the default (switch speakers ↔ headset, or between mics) |

The strip shows the device's short name (PipeWire `node.nick`). You can set your own name in the settings.

You can also put the action on a key. There, pressing toggles mute and the key shows the icon, name and volume.

Settings for Focused App Volume (property inspector):

- **Step per notch**: 1–10%.
- **When the focused app has no audio**: keep controlling the last app that played sound (the default), or do nothing.
- **Allow above 100%**: raises the limit to 150%.
- **Live status**: shows the focused window, which app is being controlled and every audio stream. Use it to debug matching.

### How it works

- **Focused window:** Wayland does not let ordinary programs ask which window has focus, so X11 tools such as `xdotool` and `GetForegroundWindow` cannot work. Instead, the plugin loads a tiny **KWin script** through `org.kde.KWin /Scripting`. The script listens for `workspace.windowActivated` and calls the plugin's D-Bus service `dev.deckplugins.ActiveVolume`. It sends the window's PID, resource class, desktop-file name and caption. The plugin unloads any old copy of the script and loads it again each time it starts. Panels, the desktop and other "special" windows are ignored.
- **Matching a window to audio:** the plugin lists streams with `pactl -f json list sink-inputs`. A stream belongs to the window when its PID (`application.process.id` or `pipewire.sec.pid`) is the window's process **or one of its child processes**. This covers browsers and Electron apps, which play audio from a helper process. If no PID matches, the plugin falls back to comparing names: binary, `application.name` and Flatpak app id against the window's class and desktop-file name. If an app has several streams, all of them change together.
- **Live updates:** `pactl subscribe` refreshes the display when a stream starts, stops or changes volume somewhere else, for example in the Plasma volume applet.
- **Names and icons** come from the app's `.desktop` file and your icon theme. They are rasterised to PNG for the strip.

Each start loads the KWin script under a new name, such as `deckplugins-activevolume-<pid>-0`, and unloads the names saved in `$XDG_RUNTIME_DIR/deckplugins-activevolume.loaded`. KWin can keep a dead copy registered under a name it has unloaded. Loading that name again hands back the dead copy, which never reports focus, so the dial would be stuck on "none yet". If no focus event arrives within 3 seconds, the plugin loads the script once more.

## Weather

Drag **Weather** onto a key and/or a dial.

**Key:** press to cycle through the views. Hold to refresh now, or to open the forecast (yr.no) or the official warnings.

| View | Shows |
|---|---|
| Now | Icon, temperature and two lines you choose: feels like with humidity, and wind, by default. Others are the weather in words, today's high and low, or the place's name. Rain or snow that starts or stops soon ("Snow in 20 min"), or a forecast risk, takes the bottom line |
| Coming weather 1 and 2 | One to three columns, each for a time you choose: now, the next change, in 1 to 12 hours, today, tomorrow or one of the next days. Fewer columns are larger. At first the pages show now, 1 h and tomorrow, and the next 3 days |
| Rain and wind | When rain is near: bars for the next 1, 2 or 3 hours (white = snow, blue = rain) and the wind below. *radar* means they come from the weather radar. Otherwise a large arrow showing where the wind blows, the speed and the gusts |
| Daylight | Sunrise, sunset and day length, or *Polar night* / *Midnight sun* |
| Simple | A large temperature and the icon |

A new key has the first four, with both pages of *Coming weather*.

In *Coming weather* the hours are full ones, the nearest to the time you choose. An hour has a temperature and the chance of precipitation, a day its high, low and amount. The names of days have a colour of their own, which you can change. *Next change* is the next real one within 12 hours (or 6 or 24): rain, snow, fog or thunder that comes or goes, or a clear sky that clouds over. With one or two columns, the bottom line says how much falls and until when ("4 mm till 01:00"), when it is dry ("Dry 15:30–18:00"), or the minutes until it starts. *Same for 12 h* means that nothing changes.

In the settings, untick the views you don't want and put the others in your own order with the arrows. The key can also change views by itself, or go back to the first one after a while.

**Dial:**

| Input | Action |
|---|---|
| Turn | Step through the next 24 hours (or 12 or 48), then the next 6 days (or 3 or none), with high/low for each day |
| Press | Back to now. Press again while on *now* to refresh |
| Tap strip | Back to now |
| Long-touch strip | Refresh, or open a page as with a key |

The dial jumps back to *now* by itself after 30 s without input (can be changed). On *now*, the bottom line turns light blue and shows the nowcast whenever rain or snow starts or stops within 3 hours. Otherwise it shows feels-like and wind.

**The nowcast** uses MET Norway's weather radar where there is one, for the next 2 hours in 5-minute steps, renewed every 5 minutes. It covers Finland, Norway, Sweden and places near them. After that, and everywhere else, it uses Open-Meteo's 15-minute precipitation. For Finland that data is interpolated from hourly forecasts, so treat those times as ±30 min. The radar shows how much falls but not what: rain or snow comes from the forecast. The radar also decides whether it rains right now: the forecast often has drizzle where it is dry, or the other way round. Rain counts from 0.4 mm/h unless you choose otherwise. Five wet minutes alone don't count unless it pours, and a dry break of up to 10 minutes doesn't end the rain.

**Settings:**

- **Place:** a town search, which uses Open-Meteo geocoding, and the name shown on the key. You can also type lat/lon under *Exact position*.
- **Views** (key): which ones and their order, when they change by themselves, and what holding the key does. The settings of a view show when it is ticked.
- **Dial:** how far it turns, when it goes back to now, and what holding the strip does.
- **Rain and snow soon:** how much rain counts, how many hours the rain view shows, whether *Now* tells when it starts or stops, and whether to use the radar.
- **Forecast risks:** a red background and the name of the risk on every view, with its time if it comes later. A dial names it in orange. If an official warning says the same, the name starts with *!!* (needs *Official warnings*). Which risks count is described under *Weather Warnings*. Off by default.
- **Official warnings:** a key gets a top edge in the colour of the worst one, and the dial names it on its bottom line, in Finnish if that is the language and FMI the source. Times are those of the place. You can choose the lowest level and how far ahead to look. The sources are those of the Weather Warnings key. Off by default.
- **Units and language:** °C/°F, optional decimals, wind in m/s, km/h, mph or knots, and English or Finnish. Finnish also uses decimal commas.
- **Other:** the refresh interval (10–60 min, default 10; Open-Meteo renews the current weather every 15) and the looks.

**The first time**, the key says *Choose place*: open its settings and search for a city. Other weather and warnings keys without a place take the same one, and so do keys you add later. Choosing another place on a key moves only that key.

When several keys or dials share a location they share one download. If a refresh fails, the last data stays on screen with an orange marker. After 2 hours the views about the weather now say *Offline* and since when; those of the coming hours and days stay for 12 hours. The plugin tries again after 5, 10, 20 and 40 seconds, then every minute.

## Weather Warnings

Drag **Weather Warnings** onto a key. It shows official warnings for one place. If you have already chosen a place for a weather key, it takes that one; otherwise it says *Choose place* until you search for a town in its settings. The town decides the source:

| Where | Source | On the key |
|---|---|---|
| Finland | Finnish Meteorological Institute | FMI |
| Germany | Deutscher Wetterdienst, through Bright Sky | DWD |
| Norway | MET Norway | MET |
| USA | National Weather Service | NWS |
| Canada | Environment and Climate Change Canada | ECCC |
| 36 other countries: nearly all of Europe, and Israel | EUMETNET – MeteoAlarm | MeteoAlarm |

In other countries the key says *No source*; the forecast risks below work everywhere.

Warnings are checked every 5 minutes (after a failure in 5 seconds, then less and less often, up to a minute apart). Those in force come first, then upcoming ones, the most severe first. Press to see the next one. The key goes back to the first after 30 s, or cycles by itself; both can be changed. Hold the key to open the official page for your place. In a country without a source that is the forecast on yr.no. Times are in the computer's own time zone.

- **Place:** any town, or in Finland a region or the whole country. A town in Finland shows the warnings of its whole region, also those for only some of its municipalities. Warnings for sea areas and Lake Saimaa show only with *All of Finland*. Within 1.5 km of a border between MeteoAlarm areas the key shows the warnings of both.
- **What to show:** the lowest level (yellow, orange or red), and how far ahead to look (active now to 5 days, default 24 h). *Only milder* means there are only warnings below your level. The levels are the source's own colours. The NWS has none, so its *Extreme* is red, *Severe* orange and the rest yellow. Germany also has violet, above red.
- **Forecast risks (optional):** thunder, heavy rain or snow, freezing rain, gusts from 20 m/s, heat from 30 °C and cold from −20 °C in the next 6 hours, from Open-Meteo. Each can be switched off, and the limits and the hours changed. A risk that comes later shows its time. These are the plugin's own rules, not official warnings. They follow the place, or the main town of a Finnish region. *All of Finland* needs a town of its own, and the key says *Choose city* until you pick one. Rain and snow don't count while MET Norway's radar sees none. If a download fails, the last good forecast stays for up to 2 hours, marked *stale*.
- **Both agree:** when an official warning and a forecast risk are about the same thing at the same time (give or take an hour), there is one card instead of two. It is brighter, marked *!!*, and comes first among warnings of its level. It doesn't change the official level. This needs the forecast to be for the same place as the warnings.
- **Layout:** the highest official level above and the rest below, official and forecast side by side, or one at a time. The names *FMI* and *Forecast* show only when there is nothing to warn about, or when something is wrong, such as *FMI stale*. A warning is yellow, orange or red, a forecast risk light orange.
- **Current warnings** in the settings lists what the key shows now, each with its full original text, area, source and time of issue. The key itself may shorten the names. Warnings of the same kind and level that follow each other, such as one for each day, are one card.
- *Stale* means the last fetch failed and older warnings are shown. *Offline* means there is nothing to show. *Incomplete* means a warning may be missing: an entry could not be read, or a warning names an area the plugin doesn't recognise. The plugin's log then names the area. Estonia, Latvia, Luxembourg, Sweden, Switzerland and a few others are not in MeteoAlarm's area table. Warnings there show when they come with an outline, as they do in Sweden and Estonia, and otherwise make the key say *Incomplete*.

**MeteoAlarm's map of areas:** its warnings name most areas only by a code. The first time you choose a place in one of the 30 countries where that matters, the plugin downloads MeteoAlarm's own file of the areas (31 MB, from [its GitLab page](https://gitlab.com/meteoalarm-pm-group/documents)). It keeps a simplified copy (0.5 MB) in `~/.cache/deck-weather/`. Until that is done the key says *Loading*, and if it fails, *Incomplete* while the country has warnings. The plugin looks for a newer file once a month, and once a day while a warning has an unknown code. Finland, Germany, Norway, the USA and Canada never need it for a town you searched for.

The code is in `weather/src`: `feeds.rs` (the sources), `emma.rs` (MeteoAlarm's areas), `warnings.rs` and `panels.rs` (the key), `risks.rs` (forecast risks), `radar.rs` (the radar for the nowcast), `home.rs` (the place chosen last) and `web.rs` (downloads, with `curl`). The two settings pages share `pi/common.js`. One table needs care: `municipalities.rs` lists which region each Finnish municipality belongs to. Compare it with the table named in the file when municipalities merge or move to another region, always on 1 January. A new number makes the key say *Incomplete*, but a move is not noticed. Neither happens in 2027.

`cargo test -p weather -- --ignored` downloads the real map of areas and checks towns against it. The outlines belong to EUMETNET, so don't add them to the repository.

MeteoAlarm's terms ask for this notice: *Time delays between this plugin and the www.meteoalarm.org website are possible. For the most up-to-date awareness information as published by the participating National Meteorological and Hydrological Services, please refer to www.meteoalarm.org.*

## Countdown Timer

This is a timer for tea, laundry or a break, without opening anything. Drag **Countdown Timer** onto a key. A tap starts 5 minutes, each further tap adds 5 more, and holding the key cancels. With no timer, the key shows only a faint symbol, and holding it for half a second sets a timer that ends at the next full hour (:00). A running timer shows the time left, the time it ends and a ring that empties. At the end it flashes and plays a sound, and a notification appears; a tap stops the alert.

A running timer moves along when you move its key to another place on the same profile, and ends when you delete the key. It keeps running while the deck shows another profile.

The settings page can change:
- how much a tap adds (30 seconds to 2 hours, or your own number), and a different start for the first tap
- what a tap does while running (add, pause, start over, nothing), what a hold does while running and with no timer (next :00, next :00 or :30, or the same as a tap), and whether a tap at the end runs the same time again
- the sound, its loudness and length, how long the key flashes, and the notification
- the name, colour, the faint symbol or the old text when no timer is set, and a ring, a falling level or only numbers

The end time is saved in `~/.local/state/deckplugins/timer.json`, so a timer survives restarts and sleep and goes on while its key is on another profile. It doesn't wake the computer. If it ended while the computer was off or asleep, the key alerts when it is back; after more than an hour it only shows DONE. `TIMER_STATE` replaces that file in tests.

## Hourly Boss Timer

This key was made for **The First Descendant**, a game by Nexon. There the Wall Crasher boss appears in Axion Plains every hour at :00, and you have five minutes to join the fight. The key is a plain clock most of the time, lights up a few minutes before, and then counts down the time left to join.

The countdown follows your computer's clock and reads nothing from the game. Change the name, the minute and the Steam game in the settings, and it works for anything that happens once an hour.

Drag **Hourly Boss Timer** onto a key.

| Time (defaults) | Key shows |
|---|---|
| Most of the hour | A plain clock, e.g. `14:37`, or the minutes until the spawn (`23 MIN`) |
| :57–:59 | Bright yellow, then orange: **BOSS IN 2:50** (to the second) and the clock |
| :00–:02 | Orange, then red: **BOSS UP 4:40**, the time left to join |
| :03–:04 | The time left to join, in calm colours |
| From :05 | Back to the plain clock |

The colour steps once a minute, from bright yellow at the first alert minute to red at the last. What a key press does is a setting:

- **Switch clock ↔ minutes until spawn** (default). The key remembers the view you chose.
- **Preview**: plays the whole alert, with each alert minute lasting one second.
- **Do nothing.**

The alert takes over the key whichever view is shown. **Holding** the key starts a Steam game, or switches to it if it is running (default The First Descendant; can be another game or nothing).

Other settings: the name shown (default "Boss"), which minute it spawns at (default :00), how many minutes before and after to alert (3 and 3), and how long you can join (*Entry window*, 5 min). It uses your computer's local time.

## System Monitor

This is a small task manager for the touch strip: what Windows shows in Task Manager, one page at a time. Drag **System Monitor** onto a dial (or a key). It reads everything straight from `/proc` and `/sys`, so no extra tools are needed.

| Page | Shows |
|---|---|
| Overview | CPU, GPU, RAM and VRAM as bars (CPU and GPU with temperature) |
| CPU | Load %, temperature (Tctl), average clock, load average, peaks; load graph |
| GPU | Load %, hot-spot temperature, power, clock, fan, VRAM temperature; load graph |
| VRAM | Used of total, peak; graph |
| RAM | Used of total, peak, swap, RAM-stick temperature; graph |
| Network | Download and upload speed, peaks; graph of both |
| Disk | Read and write speed over all physical disks, the busiest disk, peaks; graph |
| Temps | CPU, GPU hot spot, SSD (hottest NVMe) and RAM |
| Top apps | The 4 apps using the most CPU, with helper processes grouped by name |
| Batteries | Wireless devices (e.g. Logitech mouse/keyboard, Wacom tablet), with ⚡ while charging |

Temperatures turn orange 10° below the warning level and red at it. The defaults are CPU 85 °C and GPU hot spot 95 °C, and both can be changed.

- **Dial:** turn to change page, press for the first page, tap the strip for the next page, long-touch to reset the peaks.
- **Key:** press for the next page, hold to reset the peaks. Dots along the bottom show which page you're on.

Settings: which pages are shown, update rate (0.5 / 1 / 2 s), graph length (30 s – 5 min), °C/°F, network speed in bytes or bits, warning temperatures, auto-cycling through pages every N seconds, and returning to the first page N seconds after the last turn.

The GPU readings work with AMD cards (amdgpu). NVIDIA cards aren't read yet.

## Development

```
sdk/            tiny Stream Deck/OpenDeck WebSocket SDK (register, events, setImage/setFeedback…)
activevolume/   volume plugin: focused app (KWin script + D-Bus), output, mic (pactl)
weather/        weather plugin (Open-Meteo API, nowcast, SVG icons, key/strip rendering)
                also the weather warnings key (feeds.rs, warnings.rs, panels.rs)
bosstimer/      hourly boss clock key
timer/          countdown timer key
sysmon/         system monitor (sensors.rs reads /proc and /sys)
dashboard/      message and update alerts key (github.rs: app updates)
system/         deck-health, which restarts stopped plugins
plugins/        the .sdPlugin folders (manifest, touch-strip layouts, icons, property inspectors)
tools/fakedeck  test harness: plays OpenDeck's side of the protocol and renders the strip
```

`fakedeck` starts a plugin the same way OpenDeck does and drives it from a small script. It saves the touch strip as PNG using OpenDeck's own renderer (`streamdeck-strip-render`), and saves key images by rendering their SVG. With it you can test without the hardware:

```bash
cargo build --release -p fakedeck
cat > /tmp/t.txt <<'X'
appear Encoder d1 dev.deckplugins.weather.current {"lat":60.17,"lon":24.94,"place":"Helsinki"}
sleep 3000
rotate d1 5
snap d1 strip
X
target/release/fakedeck plugins/dev.deckplugins.weather.sdPlugin /tmp/t.txt /tmp/out
```

It runs the program inside the plugin folder, which `install.sh` puts there. Building it downloads `streamdeck-strip-render` from GitHub, at a fixed commit.

A script can also run shell commands (`run …`), but only with `--allow-shell`. Then it can do anything you can, so use only scripts you trust.

Run the tests like this:

```bash
cargo test --workspace --locked
```

```bash
python3 -m unittest discover -s tests
```

The second one tests `install.sh` and `deck-health` in temporary folders, with stand-ins for OpenDeck and systemd. A few tests read the real tray icons or KWin; they run only when you set their `DECK_TEST_…` variable. GitHub runs all this, `cargo fmt --check`, Clippy and ShellCheck on every push, and `cargo audit` every Monday (`.github/workflows/`).

Test hooks: `ACTIVEVOLUME_INSTANCE=test` runs a second copy of the volume plugin with its own D-Bus name and KWin script, so it doesn't disturb the installed one. `WEATHER_NOW` (unix seconds) and `BOSSTIMER_NOW` (`HH:MM:SS`) pin the clock.

Plugin logs are in `~/.local/share/opendeck/logs/plugins/<plugin id>.sdPlugin.log`.

## Known limits

- **Focus tracking needs KWin** (Plasma, Wayland or X11). On other desktops the strip says *focus tracking failed*.
- **Some processes cannot be matched to a window.** If an app's audio comes from a process that is neither the window's process nor one of its children (for example a separate audio daemon), the plugin can only match it by name. Flatpak apps are matched through the host PID that PipeWire records, or through their app id. That path has not been tested on a Flatpak app yet.

## Licence and data

The code is under the [MIT licence](LICENSE). The icons were drawn for these plugins. The data is not covered by it and has terms of its own:

| Data | From | Terms |
|---|---|---|
| Forecast and town search | [Open-Meteo](https://open-meteo.com/), with places from [GeoNames](https://www.geonames.org/) | CC BY 4.0. The free service is for non-commercial use |
| Weather radar, and warnings in Norway | [MET Norway](https://www.met.no/en) | CC BY 4.0, and their [terms of service](https://api.met.no/doc/TermsOfService) |
| Warnings in Finland, and `weather/tests/fmi-areas.xml` | [Finnish Meteorological Institute](https://en.ilmatieteenlaitos.fi/) | CC BY 4.0 |
| Warnings in Germany | [Deutscher Wetterdienst](https://www.dwd.de/EN/), through [Bright Sky](https://brightsky.dev/) | CC BY 4.0 |
| Warnings in the USA | [National Weather Service](https://www.weather.gov/) | Public domain |
| Warnings in Canada | [Environment and Climate Change Canada](https://weather.gc.ca/) | [Their licence](https://github.com/ECCC-MSC/open-data/blob/master/docs/licence/readme_en.md) |
| Warnings elsewhere, and the map of areas | [EUMETNET – MeteoAlarm](https://meteoalarm.org/) | [Their terms](https://meteoalarm.org/en/live/page/terms-and-conditions). The map is downloaded from them, and isn't in this repository |
| Finnish municipalities (`weather/src/municipalities.rs`) | [Statistics Finland](https://stat.fi/) | CC BY 4.0 |

**If you publish a changed version,** put your own address in `CONTACT` in `weather/src/web.rs`. MET Norway wants to know whom to contact about a program.

The names of apps, games and services belong to their owners.
