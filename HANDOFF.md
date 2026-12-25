# Handoff

As of December 22, 2026, branch `main`. How to set up, use and test
everything is in `README.md`; this file holds only what is not there.

## Status

- Goal: a working prototype, in theory on a Raspberry Pi, tested in full on a Mac.
- On the Mac: works against the real Home Assistant, voice included. After all branches were
  merged, the unit tests, `ui_check`, `e2e_check`, `voice_check` and `sendspin_check` pass.
- On a Pi: never built or run. `dist/rosebush` dates from December 21, before the split into two
  programs, and `dist/rosebud` does not exist. Build both before running `scripts/deploy.sh`.
- Everything is merged into `main`. The repository has no remote, so this Mac holds the only copy.

Sessions share one working folder. Look at `git status` and `git diff` before staging, and stage files by
name. Commit `f126bf0` holds two features because this was missed once.

Branch `apps` (worktree `Rosebush-apps`) adds apps that people drop in, see `docs/apps.md`. It builds on the `android` branch, for the keyboard.
Unit tests, `ui_check`, `e2e_check` and `apps_check` pass there. `voice_check` stopped at the wake word on December 24, because BlackHole
recorded only silence, also with ffmpeg alone; without the parts that listen, it passes. `sendspin_check` has not run there.

## Left to do

- Run `voice_check` and `sendspin_check` on branch `apps`, and `transcribe` of an app with real speech.
- Try apps on the Pi: GPIO and USB, and how long the Slint views of apps take to compile.

- Build for the Pi and try it there: speed, touch, sound devices, wake word.
- Try Sendspin with a real Music Assistant, and uploading a sound from a real phone.
- Transcription quality. The pipeline in use runs faster-whisper `base.en` without a GPU. `small.en` with
  int8 or an initial prompt with the names of rooms and devices may help; neither has been tried.
- Try pinch to zoom in the calendar with real fingers. It is tested with simulated touches only.

## Good to know

- The app acts on the real home. The automated checks use only a stand-in Home Assistant, with their own
  settings and ports. Keep it that way.
- `settings.json` and `daemon.json` in `~/.local/share/rosebush` hold the access token and keys. Never print or commit them.
- The wake word is "Hey Jarvis". Listening starts at once, without a sound; `begin()` in `daemon/src/voice/mod.rs`.
- Full-screen calendar: `src/planner.rs` decides what goes where, `ui/planner.slint` draws it. How many
  events fit into a day of the month is set in both (`room` and `EventChips`), so change them together.
- Home Assistant drops all calendars for a moment when it reloads them. `CALENDARS_SETTLE` in `src/sync.rs`
  waits two seconds, or it answers with 400.
- Routines: `src/visibility.rs` evaluates the conditions of dashboard cards.
- Settings pages inherit `Page` in `ui/settings.slint`. After adding a row, update `end`, or it cannot be scrolled to.
- `material-1.1.0/ui/components/slider.slint` has one local change, marked in the file. Without it, a quick
  swipe on a slider inside a scrolling page counts as a tap. Keep it when updating the library.
- `slint`, `slint-interpreter` and `i-slint-compiler` are pinned to one version, because the Slint views of apps need experimental parts of
  them. Update all three together, and `set_edition` in `src/embed.rs`.
- `docs/apps.md` is tested: its JSON examples must parse, and its first app must run.
- Run `sendspin_check` alone. It records what it plays, and missed a sound once while `e2e_check` ran.
- `cargo build --workspace --examples --tests` does not build `target/debug/rosebush` and `rosebud` themselves.
- `daemon/src/remote.rs` speaks just enough of the MPD protocol for Home Assistant's integration, which connects
  anew every ten seconds and right after each command. So a command waits until it has had its effect.
- The other checks can run at the same time once built with `cargo build --workspace --examples --tests`, by
  starting `target/debug/examples/<name>` directly.
