# 2026-12-11 deep audit

Owner asked for a deep audit of the whole app, then: text box focus edge too thick, no hover edge on settings rows, rebuild the settings page as one scrolling page with categories, and make every setting (output device, equaliser) apply at once.

## What changed

Library and scanning
- Playlist files read as UTF-8, falling back to Windows-1252. Missing entries are listed, not dropped.
- Playlist entries can be moved (`playlists.reorder`); duplicate songs in a playlist keep their own slot.
- Path lookups ignore case (NOCASE index). Artist and genre lists keep their capitals.
- Search returns artist tiles with a song count. Song delete works per song.
- Folder watcher: a start failure now shows a notice; folders that were offline are retried every 60 s; only audio and playlist changes start a rescan.

Playback and sound
- Visualiser work stops when the window is hidden or the visualiser is off.
- Surround files fold down to stereo with the standard ITU mix.
- Output device and equaliser changes apply live (helper B, see below).

Interface
- Toasts can carry an action button. Removing a music folder shows Undo for 8 s; the toast stays while hovered.
- Focus goes back to whatever opened a menu or dialog when it closes.
- Song list columns and widths are remembered, with a Reset in the column picker.
- Star rating works by keyboard (arrows, 0 to 5) and reads out to screen readers.
- Settings page rebuilt as one scrolling page with a category list (helper A, see below).
- Text box focus edge is one 2 px edge, not two stacked.

## Rollback

Backups beside each file: `.bak-20261210-2140` (popup.rs), `.bak-20261210-2215` (app.css), `.bak-20261210-2330`, `.bak-20261211-0010`, `.bak-20261211-0030`, `.bak-20261211-0100`, `.bak-20261211-0110`, `.bak-20261211-0200` (ui files before the settings rebuild).
Whole-change rollback: `git checkout fcf0455 -- src ui Cargo.toml`, rebuild, reinstall the previous exe kept as `.old-<stamp>` in the install folder.

## Checked live (this build, 2026-12-11)

- Unit tests: all 72 pass.
- Output device: switched through the real dropdown to a second device and back to the Windows default; the choice is saved and the sound reopens each time.
- Equaliser: preset on, one band moved, off again; each saved and read back.
- Tooltip: styled pill with a 2 px edge, not the stock Windows box.
- Settings page: 14 categories scroll to their section, Find narrows the page to matching ones, rows show a hover edge, every toggle flips and saves.
- Every page: no page errors. The only console message was the missing favicon, now gone.
- Geometry pass over every page: no fill or edge drawn outside its border, no doubled edges.
- Every range control keeps its thumb inside its track. The seek bar's thumb hung half over the rounded end at 0 and 100%; it is kept inside now.

## This pass added

- yt-dlp path: the setting existed but nothing read it and there was no control. The online code now uses it and Online settings has a box for it.
- The seek bar thumb no longer hangs over the track ends.
- An inline favicon, so the page no longer logs a missing-file error.

## Installed 2026-12-12 12:41 am

- New build installed; previous exe kept as .old-20261212-0041, older copies moved to _old.
- Live: settings page has all 14 categories, yt-dlp box present, no page errors, no fill or edge outside a bordered box.
- A library rescan caused no freeze (0 of 20 not-responding samples, page timer lag 5 ms at most).
- Seek thumb stays inside its bar.
- Rule added to the rice coverage list: a slider thumb stays fully inside the rounded track end at 0% and 100%.


## Follow-up fixes, 2026-12-13 (owner-reported)

- Focus flicker: gaining focus no longer rebuilds the window glass; only a real resize does. That rebuild flashed the whole window on every click in or out.
- Volume bar restyled to match the seek bar: thin track, gradient fill up to the thumb, thumb stays inside the ends.
- Bottom artefacts: seek fill now grows by width instead of scaling, play bar bottom corners removed, more bottom padding.
- Heart and stars bigger by default, plus a Heart and star size slider in Appearance (80 to 150 percent).
- One stale self-test fixed: ape and mpc are no longer claimed, matching the lack of a decoder.

Verified on the running app: seek thumb inside its bar at 0 and 100 percent, volume fill correct at 0/50/100, size slider grows heart and stars (22 to 33px and 18 to 27px at 150 percent). All 79 self-tests pass. Saved as commit a101286, not uploaded.

## Download failure fix, 2026-12-13 (owner-reported)

- Cause: the user yt-dlp config (%APPDATA%\yt-dlp\config.txt) pointed ffmpeg at a folder from an uninstalled GUI app that no longer exists, so every download died at post-processing after the bytes arrived. Backup kept beside it; the bad line removed.
- App fix: downloads now pass --ffmpeg-location for the ffmpeg found on this machine (WinGet package, then PATH), so a stale config line can no longer break them. yt-dlp stderr ERROR lines and the exit code are now kept, and a failure shows the real reason instead of Nothing came back from YouTube.
- Verified live: a download through the app reached 100 percent and landed in the library (test clip removed afterwards). All 81 self-tests pass.
