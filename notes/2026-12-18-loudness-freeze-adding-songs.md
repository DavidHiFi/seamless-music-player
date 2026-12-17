# Loudness, page freezes and adding songs (18 Dec 2026)

Status at 7:25 am: done. Second build (7:12 am) has 0 warnings and passed 197/197
self-tests; the hidden-desktop run passed 38/38 (drops, 6 output switches, playback
with 0 clips and 0 underruns, 3000-song scan with no freeze). Installed at 7:14 am;
the old program is kept beside it as `.old-20261218-0714`. On his music output the
player's Windows volume slider read 1.0 while playing (it was 0.25 before).

ui-audit (full width and 900 px) listed two things, both checked and kept:
- Home stat tiles "noEdge": false alarm. They draw the 2px `#45475A` rest edge with the
  `.eframe` layer, which the audit can't see (live read: 2px, rgb(69,71,90), opacity 1).
- Settings category list "noEdge": on purpose. It is an edgeless list like the folder
  rows (his 11 Dec settings layout); the blue to mauve edge shows on hover and on the
  picked category. At narrow widths the chips show the grey rest edge.

## What changed

| Area | Old | New |
|---|---|---|
| Loudness | `clip_guard` squashed anything loud, so a +15 dB preamp distorted | `src/audio/limiter.rs`, look-ahead limiter, ceiling 0.97 |
| Setting `loudness` | none | `off` 0 dB, `normal` +3 dB (default), `loud` +6 dB |
| Setting `full_app_volume` | none | on by default: `src/audio/session.rs` sets this app's own Windows mixer slider to 1.0 at 0, 400 and 1500 ms, mute untouched |
| Page requests | answered on the window's event loop, so a slow one froze the window | `src/worker.rs`: player, library and picker lanes |
| Adding songs | a half-copied song stayed without a length; a dotted folder name was not seen as a change | both handled in `src/library.rs`; lost folders retried every minute |
| Drag from Explorer | not possible | `src/dropped.rs`: folders watched, songs indexed in place, playlists imported |
| Album downloads | one bad song failed the album | each song followed on its own, 3 tries, good ones kept |
| `eq.get` | unused command | removed |
| Drop message | sent as an object, which the web view's own handler rejects, so the app never saw the files | sent as text (`ui/app.js`); `main.rs` ignores it as a request; the page says "Could not add those" if no answer comes in 20 s |
| Build warnings | 20 | 0 (`sha2` removed, dead helpers gone, test-only code marked) |

## Why it was quiet

The player plays to "Media Output (VAIO 3)", where Windows had its app volume saved at
0.25 (about 12 dB down). Dopamine Enhanced is at 1.0 on the same output.

## Still to prove

- Compile and self-tests, then the hidden-desktop run of every add-song route.
- The Windows slider goes to 1.0 and stays there (Seamless Volume Mixer may move it back).
- Dropped folders arrive with a path; a drop of 300 songs works.
- Tags written to a real downloaded file.

## Rollback

`git checkout -- .` returns tracked files to 6b4b26e; then delete `limiter.rs`, `session.rs`,
`worker.rs` and `dropped.rs`. Dated `.bak-20261218-*` copies sit beside most edited files. The two new
settings are ignored by the older version.
