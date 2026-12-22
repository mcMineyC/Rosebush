# Handoff

As of December 22, 2026, commit `29f0c3f` on branch `listen-at-wake-word`. How to set up, use and test
everything is in `README.md`; this file holds only what is not there.

## Status

- Goal: a working prototype, in theory on a Raspberry Pi, tested in full on a Mac.
- On the Mac: works against the real Home Assistant, voice included. At `29f0c3f` the unit tests,
  `ui_check`, `e2e_check` and `voice_check` pass.
- On a Pi: never built or run. `dist/rosebush` dates from December 21, before the split into two
  programs, and `dist/rosebud` does not exist. Build both before running `scripts/deploy.sh`.
- Nothing is merged into `main` since `a361b80`, and the repository has no remote, so this Mac holds the only copy.

## Under way

Another Claude session is changing notifications, uncommitted, in this same folder. The display is to
register as a companion app (`mobile_app` push channel), which replaces `custom_components/nesthub_notify`
and the receiver on port 8124. Notifications also get swipe to dismiss. Files it named:

- `src/{app,sync,model,notifications,home_assistant,lib,main}.rs` and the new `src/companion.rs`
- `daemon/src/{service,settings,lib}.rs`, `protocol/src/lib.rs`
- `ui/{notifications,settings,state}.slint`, `examples/`, `README.md`

Sessions share one working folder. Look at `git status` and `git diff` before staging, and stage files by
name. Commit `f126bf0` holds two features because this was missed once.

## Left to do

- Build for the Pi and try it there: speed, touch, sound devices, wake word.
- Merge `listen-at-wake-word` into `main`.
- Transcription quality. The pipeline in use runs faster-whisper `base.en` without a GPU. `small.en` with
  int8 or an initial prompt with the names of rooms and devices may help; neither has been tried.
- Asked about, not requested: pinch to zoom the hours in the calendar. The height of an hour is fixed
  (`hour` in `HourGrid`, `ui/planner.slint`).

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
- The checks can run at the same time once built with `cargo build --workspace --examples --tests`, by
  starting `target/debug/examples/<name>` directly.
