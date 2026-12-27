# Rosebush

`rosebud` is the display, `rosebush` the service behind it. Together they make a Nest Hub style smart display for a Raspberry Pi 3B+ and a 1024 × 600 HDMI touch screen.
Built with [Slint](https://slint.dev) and its [Material 3 components](https://material.slint.dev).

![Home control](docs/home-control.png)

## Install it

Every push to `main` builds these, under [Actions](https://github.com/mcMineyC/Rosebush/actions/workflows/build.yml), Artifacts. A tag such as `v0.1.0`
makes a [release](https://github.com/mcMineyC/Rosebush/releases) of them, with that version.

| File | For |
|---|---|
| `rosebush.deb` | Raspberry Pi OS or Debian, 64-bit ARM, Bookworm or newer: `sudo apt install ./rosebush.deb` |
| `rosebush-apps.deb` | The apps of `examples/apps`, for the same. Allow each in Settings, Apps. |
| `apps.zip` | The same apps for everything else. Unpack it, and drop the zip files in it as described under [Apps](#apps). |
| `rosebush.apk` | Android 9 or newer, 64-bit ARM |
| `Rosebush-macos.zip` | Macs with Intel and Apple chips. It is not notarized by Apple: after the first try to open it, allow it in System Settings, Privacy & Security. |
| `Rosebush.AppImage` | Linux on x86_64, with a desktop: `chmod +x Rosebush.AppImage`, then run it |

`rosebush.deb` takes over the screen, without a desktop, and starts at boot. It runs as an account of its own, `rosebush`, so:

- Its data is in `/var/lib/rosebush` and not in `~/.local/share/rosebush`, and apps are dropped into `/var/lib/rosebush/apps/drop`.
- `sudo rosebush-configure` asks for the address and token of Home Assistant.
- `sudo apt purge rosebush` deletes that data too, `sudo apt remove rosebush` keeps it.
- Removing `rosebush-apps` leaves the apps installed. Uninstall them on the display.

The Mac app and the AppImage run the service only while their window is open. For videos, install ffmpeg.

## Try it on your computer

    scripts/run.sh

Needs a current Rust (`rustup update`).

- Drag across a light or brightness card to set the level.
- Tap the light card to switch it on or off.
- Hold the light card for its colour presets. They are the favourite colours that Home Assistant keeps for that
  light. "+" picks a new colour and saves it there, which needs an administrator's access token. Change or
  delete them in Home Assistant.

## Connect Home Assistant

Open Settings, Network and enter the address and a long-lived access token
(in Home Assistant: your profile, Security). Or, without typing on the display:

    cargo run -p rosebud -- configure

Settings are kept in `~/.local/share/rosebush/settings.json`, readable only by you. Rosebud picks
the light, thermostat, player and so on by itself; name others under `entities` in that file.

Settings, Storage moves all of this to another folder: settings, apps and the files that apps share. It makes a folder
`Rosebush` in the one that you choose, and `~/.local/share/rosebush/location` says where that is. The paths in this file
are the usual ones. The disk has to keep files private, so FAT and exFAT do not work, and it has to be there when Rosebush
starts. If it is not, neither program runs, instead of starting with empty settings. On a Pi, they try again every three seconds. To start anew in the usual folder, delete `location`.

Tap "Up next" on the Today page for a full-screen calendar by month, week or day. It shows the calendars of the
dashboard, or all of them if the dashboard has none. Tap a day to open it.
Pinch the hours of a week or day to zoom.
Weeks start on Sunday unless Settings, Display says Monday.

After two minutes without a touch the display returns to the For you page. Settings, Display changes the time and the place:
Today, Media, Home control or an app, such as a photo frame. While that app does not run, For you takes its place.

Home control shows the dashboard chosen in Settings, Network, and nothing else. Each section is one group.
Two `custom:material-slider-card` in a section share one place. Icons come from the card, then the entity,
then Home Assistant's own rules; `mdi:` and Material Symbols (`m3of:` and the like) are built in.

### Cards on the For you page

Give one section of that dashboard the heading "For you". It does not appear on Home control; its first two
visible cards show at the top right of the For you page, in the order of the dashboard. As conditions change, so do the cards.

- One visible card takes the place of both. If none is visible, or there is no such section, a light and the thermostat show.
- Cards without an entity and calendars are skipped. A card with several entities shows the first one.
- Conditions work as for routines, below.

### Routines

Give one section of that dashboard the heading "Routines". It does not appear on Home control; its cards
become the routines on the For you page, as long as their visibility conditions hold. If none do, that
card disappears.

- Tiles and buttons for scripts, scenes and buttons work, and so do cards whose tap action performs an action.
  "Confirmation" asks for a second tap.
- Conditions on the section and on conditional cards count too. Supported are state, numeric state, time,
  user (the owner of the access token), location, screen, and, or, not. A card with any other
  condition stays hidden, and Settings, Logs says so.

## Voice

Rosebush is an ESPHome voice satellite, like
[linux-voice-assistant](https://github.com/OHF-Voice/linux-voice-assistant). Home Assistant needs a
working Assist pipeline with speech-to-text and text-to-speech.

1. On the display, open Settings, Voice and tap "Add to Home Assistant". The access token must belong to
   an administrator.
2. Or by hand: in Home Assistant, open Settings, Devices & services, add the discovered ESPHome device
   "Rosebush" (or ESPHome with this device's address and port 6053) and enter the key from the same page.
   Home Assistant reconnects by itself after that. When this display gets another address, for example on a
   VPN, it tells Home Assistant within a minute or two. The VPN must let Home Assistant reach port 6053.
3. Say the wake word and go straight on with your request; no sound plays in between. Or tap the talk
   button on the For you page and speak after the sound. When you have finished, tap the screen to get the
   answer without waiting for the silence to be noticed, or the cross to cancel.
   Only the cross closes the conversation early.

Settings, Voice also chooses which of Home Assistant's assistants (pipelines) answers this display. It is the same
setting as "Assistant" on the ESPHome device's page.

### Commands that Rosebush carries out itself

Home Assistant only recognizes the words of these. Everything else, it answers as usual.

| Say | |
|---|---|
| "Open the … page" | For you, today, media player, home control, settings, apps, calendar, or month, week or day calendar. "View" and "screen" work too, or nothing. |
| "Open the alarm app" | Any app by its name. |
| "Play", "pause the music", "next song", "previous track" | For the player shown on the Media page. So do not expose this display's media players to Assist for it. |
| "Turn shuffle on", "turn loop off" | The same, if the player can do it. |
| "Volume up", "turn the volume down by 20", "volume up to 60" | In percent, and by 10 without a number. For the player that plays, or else this display's media volume. |
| "Set an alarm for 7:30", "… for half past six in the morning", "… for 10 minutes" | Needs the app Alarm of `examples/apps`, version 1.1 or newer. Without AM or PM it is whichever comes first, unless Settings, Display says 24 hours. |
| "Stop the alarm", "snooze my alarm" | |
| "Set a timer for an hour and a half", "set a countdown for 4 PM" | Rosebush's own timers. They outlast a restart. One that ends while Rosebush is off rings as soon as it is back, if that is within 10 minutes. Timers with a name are Home Assistant's. |
| "Stop the timer", "snooze the timer" | Stops the one that rings, or else the next one. Snoozing takes 5 minutes. |
| "Shut up" | Stops an alarm or timer that rings. If none does, Rosebush answers and then mutes everything but alarms and timers, until you change a volume or say or tap "play". |

- "Please", "the" and the like do not matter, and numbers can be digits or words.
- While a timer rings, the wake word stops the sound for as long as you talk. It is hard to hear over loud ringing.
- The sentences are in `daemon/src/commands.ini`, written like those of [Rhasspy](https://rhasspy.readthedocs.io/en/latest/training/#sentencesini).
- Apps can take sentences of their own in the same way, if you allow them to. See [Voice commands](docs/apps.md#voice-commands).

Wake words are detected on the device; sound goes to Home Assistant only after one, or after a tap.
Replies, announcements, timers, follow-up questions and a media player work too. There is no echo
cancellation, so the wake word is hard to hear over loud music from the same speaker.

To use a microphone or speaker other than the default, open Settings, Sound.

## Music

Rosebush is a [Sendspin](https://www.sendspin-audio.com) player. Servers such as Music Assistant find it and play
to it in sync with other rooms, through the speaker chosen in Settings, Sound (at first the system's default).
The server may ask you to allow a player that is not paired.

- The Media page shows the track with its cover, and its buttons control the group.
  It shows the player from Home Assistant when that one plays and this display does not.
- Music goes down while you talk with the assistant, and during announcements, timers and notifications.
- In Home Assistant, the ESPHome device's media player shows whether music plays, and the media volume. The
  sensors "Media title", "Media artist" and "Media album" name the track.
- Settings, Sound, Sendspin turns the player off, and sets a delay for speakers that play late.

Pairing is not supported yet: any device on your network can play here while the player is on.

## Volumes

Settings, Sound has one volume each for media (Sendspin, and what Home Assistant plays here), the assistant
(replies, announcements, timers) and notifications. Home Assistant's media player changes the one for media.

## Notifications

The display signs in to Home Assistant like a phone with the companion app, so there is nothing to install.
Send to it with the action shown in Settings, Notifications:

    action: notify.mobile_app_rosebush
    data:
      title: Washer
      message: The washing is done.
      data:
        tag: washer   # optional: replaces the earlier notification with this tag

`message: clear_notification` with a `tag` takes that notification back. Notifications only arrive while the
display is connected. With several displays, give each its own `device_name` in `settings.json`.

Swipe a notification sideways to dismiss it. Swiping the banner away keeps the notification behind the bell.

They play a sound unless Do Not Disturb is on or someone talks with the assistant. For a sound of your own,
open Settings, Sound, Notification sound. It can be an MP3, M4A, WAV, FLAC or OGG file up to 10 MB:

- Choose a file: from the folder that apps share, such as what [LocalSend](examples/apps/localsend) received, or from anywhere on this computer. Rosebush keeps a copy.
- Send from a phone: scan the code with a phone on the same network. The page behind it has a new secret address every time, and closes after
  the upload, when you leave that screen, or when nobody has used it for ten minutes. It uses plain HTTP.

## Media controls in Home Assistant

The voice satellite brings a media player with play, pause, stop and volume; ESPHome offers no more than that.
For next, previous, position, shuffle, repeat, the track and its cover, add the integration
"Music Player Daemon (MPD)" as well: this device's address, port 6600, and the password under `remote` in
`~/.local/share/rosebush/daemon.json`. Give this device a fixed address, because this integration does not find it again by itself.

To say "pause" and other requests beyond "next" and "previous", expose these media players to Assist (Settings, Voice assistants, Expose) and
put them in the same area as the voice satellite. Whether skipping, shuffle and repeat work depends on what plays the music.

The password goes over the network unencrypted. It allows controlling the music and nothing else. To turn
this off, set `enabled` under `remote` to `false` and restart `rosebush`.

## Apps

![An open app](docs/apps.png)

Drop the zip file of an app into `~/.local/share/rosebush/apps/drop`. Then open Settings, Apps to see what it wants to do, and allow it.

- The Apps page has all apps. An open app fills the page, or the whole screen.
- Settings, Apps shows version and state, and stops, starts and uninstalls them.
- Apps can put widgets on the For you page and entities into Home Assistant, and use hardware on USB and GPIO.
- They run as ordinary programs without a sandbox, so only install those you trust. They do not run on Android.

To try one: `go run ./tools/pack examples/apps/plant ~/.local/share/rosebush/apps/drop/`, with [Go](https://go.dev) installed.

[docs/apps.md](docs/apps.md) explains how they work and how to write one, with all messages.

## Keyboard

Tap a text field to type on the screen. Settings, Keyboard has the number row, key borders and popups. The keyboard is
on by default on the Pi and on Android, and off on a computer. When it is off, Android's own keyboard takes over.

## Android

    scripts/android.sh
    adb install -r dist/rosebush.apk

Needs Android Studio with an NDK, `rustup target add aarch64-linux-android`, and a 64-bit phone with Android 9 or newer.
The app holds both the display and the service. It calls itself "Rosebush phone" in Home Assistant.
For the emulator on an Intel Mac, use `scripts/android.sh x86_64-linux-android`.

Android only updates an app that is signed with the same key. The script signs with Android Studio's debug key unless `ROSEBUSH_KEYSTORE` and
`ROSEBUSH_KEYSTORE_PASSWORD` name another. GitHub uses a key of its own, from the secrets `ANDROID_KEYSTORE_BASE64` and `ANDROID_KEYSTORE_PASSWORD`.
To go from one to the other, uninstall the app first, which deletes its settings.

## Put it on the Pi

This installs your own build for your own account. For the finished package, see [Install it](#install-it). Use one or the other.

Needs 64-bit Raspberry Pi OS Lite (Bookworm or newer) with SSH on. Build `dist/rosebud` and `dist/rosebush` first, as described below.
Voice needs a USB microphone and a speaker.

    scripts/deploy.sh pi@raspberrypi.local

It runs full screen without a desktop and starts at boot, as the services `rosebud` and `rosebush`.

- Enter the Home Assistant token over SSH: `rosebud configure`, then `sudo systemctl restart rosebud`
- List sound devices: `arecord -l` and `aplay -l`
- Ports to allow: 6053 (voice), 8125 (pages for phones), 8928 (Sendspin) and 6600 (media controls)
- Logs: `journalctl -u rosebud -u rosebush -f`
- Get the text console back: `sudo systemctl disable --now rosebud && sudo systemctl start getty@tty1`
- Wrong resolution: add `video=HDMI-A-1:1024x600M@60` to the single line in `/boot/firmware/cmdline.txt`, then reboot.
- Videos stay black, stutter or have wrong colours: add `Environment=ROSEBUD_VIDEO_DECODER=` to `[Service]` in `/etc/systemd/system/rosebud.service`, so that the hardware decoder is
  not used. A name after the `=` chooses another decoder of ffmpeg for H.264. The log says when the hardware fails.
- Black screen or graphics errors: change `linuxkms-femtovg` to `linuxkms-software` in
  `/etc/systemd/system/rosebud.service`, then run `sudo systemctl daemon-reload && sudo systemctl restart rosebud`.

## Rebuild for the Pi

On any 64-bit ARM Debian or Raspberry Pi OS machine:

    sudo apt install build-essential pkg-config libgbm-dev libinput-dev libudev-dev libxkbcommon-dev libfontconfig-dev libasound2-dev
    cargo build --release -p rosebud -p rosebush --no-default-features --features kiosk
    cp target/release/rosebud target/release/rosebush dist/

A Pi 3B+ has little memory for this. Add swap and `-j1`, or use a Pi 4 or 5.

## Where things are

- `protocol/`: what the two say to each other, one JSON object per line over the unix socket
  `~/.local/share/rosebush/run/rosebush.sock`. `src/daemon.rs` is the display's end.
- `ui/state.slint`: all shared values. `src/app.rs` fills them in.
- `src/home_assistant.rs`, `src/sync.rs`, `src/model.rs`: the connection to Home Assistant and what the screen shows of it.
- `daemon/`: `rosebush`, everything with sound or a network port of its own: microphone, speaker, wake word,
  voice satellite with timers and media player (`daemon/src/voice/`),
  the Sendspin player (`daemon/src/sendspin.rs`), the media controls (`daemon/src/remote.rs`) and the pages for phones (`daemon/src/pages.rs`).
  It runs without the display and keeps its settings in `daemon.json` beside `settings.json`, and its timers in `timers.json`. Sounds and wake words are in `assets/voice/`, with their licences.
- `daemon/src/apps/`: installs and runs apps. `src/apps.rs` shows them, `src/layout.rs` arranges their views, `src/embed.rs` runs their
  Slint files, `ui/toolkit.slint` is what those can import. `sdk/rosebush/`, `tools/pack/` and `examples/apps/`, all in Go, are for those who write apps.
- `packaging/`: what makes the packages, for `.github/workflows/build.yml`.
- `tools/icons/`: draws the icons of Rosebush and the apps from Material Symbols.
- `src/companion.rs`: notifications through Home Assistant's `mobile_app` integration.
- `ui/calendar.slint`: the calendar card.
- `src/icons.rs`, `assets/icons/`: icon names and fonts, with the licence.
- `ui/tiles.slint`: the full-card slider, climate and other tiles.
- `ui/pages/`: one file per tab.
- `ui/theme.slint`: colours, matching the Figma file.
- `material-1.1.0/`: the Material library, with one change in `ui/components/slider.slint`, marked there.

## Tests

These open a window and touch it by themselves. Leave it alone meanwhile.

    cargo test --workspace          # needs Go too
    go test ./...
    cargo run --example ui_check -- screenshots
    cargo run --example e2e_check -- screenshots
    PYTHON=<python with aioesphomeapi> cargo run --example voice_check -- screenshots
    PYTHON=<python with aioesphomeapi> cargo run --example apps_check -- screenshots
    cargo run --example video_check -- screenshots -NSAppSleepDisabled YES
    PYTHON=<python with aioesphomeapi and aiosendspin[server]> cargo run --example sendspin_check -- screenshots

- `ui_check` uses sample data, `e2e_check` a stand-in Home Assistant.
- `satellite_check` checks that Home Assistant is told a new address, and the choice of assistant; run it again with `-- never-added`.
- `voice_check` uses Home Assistant's own ESPHome library as the other side. It needs macOS, ffmpeg and
  [BlackHole 2ch](https://existential.audio/blackhole/).
- `apps_check` installs and uses the example app, and needs the same things.
- `video_check` plays videos in the view of an app. It needs ffmpeg, and BlackHole on macOS, so it cannot run together with those either.
- `sendspin_check` uses Music Assistant's Sendspin library as the server and needs the same things.
  Do not run it together with `voice_check`: both play into BlackHole. The same goes for `apps_check`.
