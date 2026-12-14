# Night shift report, 2026-12-14 into 12-15

He went to bed and asked for everything unfinished to be finished overnight, no questions, and a report by morning. Swarm of audit workers ran over the whole player (git state, settings wiring, interface edges, playback, online downloads, library and playlists); I covered the areas whose workers dropped out myself.

## His three asks this evening

- Full volume now gets a loudness stage: a fast peak limiter with 1.25 times makeup gain (about +2 dB) in the output callback, so 100 percent is as loud as other players while nothing clips. Quiet masters gain the most; loud ones keep their shape. Stereo stays together: one envelope for both channels.
- The typing caret is the plain browser one again. The drawn gradient caret (rice-caret.js), its settings section and its phone-page copy are gone.
- Adding songs: folders are validated, browse subfolders work again, startup rescans, opened files append instead of replacing each other, playlist files can be imported, and non-audio files never become tracks.

## Fixed, by area

Interface
- Slider knobs no longer grow past the track ends on hover or drag; sleep badge and swatch ring stay inside their boxes; tabs' hover ring no longer overhangs the dock; the now-playing lyric line no longer scales past its box.
- Accent-dependent pieces (glow, selection, focus ring, scrollbar hover, primary and switch borders, visualiser bars) follow the colour preset instead of fixed blue.
- Small icons sized up (song-table heart, sort arrow, submenu arrow, column tick). Hover states added to the cover button, artist links and tile play button (also on keyboard focus). Song-table heart and love cell have tooltips; dialog name box shows one red edge, not two.

Library and playlists
- Search folds accents ("cafe" finds "Café") and covers genres too.
- Folder browsing fixed (subfolder rows were "[object Object]"); folder page caps its song list at 5000.
- Adding an already-watched folder is refused politely if the folder is not there; trailing slashes no longer make a second row.
- Songs added while the app was closed show up on their own (startup rescan).
- A song is counted once when quitting mid-listen instead of being lost.
- Artist page lists the same songs its Play button plays.
- Playlist page names the missing songs; playlist import from any folder via the Playlists screen.
- Albums page has a real sort control; Home's "Recently added" actually sorts by date.
- Watcher tells you when a folder can't be watched; rescan can no longer lose a request.

Online
- Stream failures now show the real reason; one stream at a time (a slow earlier stream can never hijack a new song); a hung YouTube transfer times out at any percent; partial files are cleaned on cancel, quit and stream handover; played songs are cached for 14 days.
- Queue and Play next buttons on every online row.
- Album ranking and bitrate display bugs fixed; search retry really retries and a broken video search says so instead of "Nothing found".

## Found and left, with the reason

- Album downloads are all-or-nothing: one failed file strands the rest (needs a redesign of album retry).
- Very large libraries can still stall a page request for a few seconds (SQLite work runs on the UI thread; moving it off is a big change).
- Downloads from YouTube fallback still lack the original Soulseek tags (tagging pipeline not wired).

## State

- 168 self-tests pass. Build installed and running.
- Commits: 3c5ce8a (night shift), plus the duplicate-row fix.
- Repo history was rewritten by another agent thread mid-shift; I re-based my work on top and did not touch their commits.
- 96 old backup files moved into _old/baks-20261215.
- The branch fix/duplicate-song-start was applied by hand (its row-picked fix) instead of a conflicting merge.
