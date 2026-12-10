# Toasts in their own windows, main glass reset after resize (2026-12-10)

Owner report, two screenshots:

1. Two stacked "Added to Likes" toasts: the fill showed past the edge ring, and
   the glass filled the gap between the two toasts.
2. Songs page: a lighter rectangle over the left part of the window (about
   1248 px wide), the right part darker.

## Causes

- Toasts: one native glass window held the whole stack, so the gap between
  toasts was glass too. Each toast also kept a 1 px glass margin outside its
  ring, and the window size was rounded up, which left a sliver of bare glass.
- Light block: the main window's blur-behind sheet stayed at an old size after
  a resize. Seamless Controls' backdrop heal resets it on resize, but the app's
  own `main_glass` never reset blur-behind, and setting it from outside the
  process does not work. Posting the heal message cleared it live (proof).

## Change

- `src/popup.rs`: `fade` / `fade_level` keep one state per window (was one
  global). New `move_no_activate`. `main_glass` turns blur-behind off and on
  over the whole window before the accent.
- `src/main.rs`: three toast windows (`TOAST_SLOTS`), one toast each, stacked
  by `toast_places` (newest at the bottom, 8 px gap). Same key reuses its
  window, else a free one, else the oldest. A `gen` per toast drops a replaced
  toast's late messages. Main glass is set again 250 ms after the last resize.
- `ui/app.js` `bootToast`: one toast per page (`?toast=1&slot=N`), every
  message carries `slot` and `gen`; after measuring, the toast fills its window.
- `ui/app.css`: toast ring at the very edge (3 px, window radius), as the menus;
  no transparent border.

Old: one toast window for the stack, ring inset 1 px, main glass accent only.
New: as above.

## Rollback

Backups beside each file: `src/popup.rs`, `src/main.rs`, `ui/app.js`,
`ui/app.css` with `.bak-20261210-1921`. Copy them back and rebuild, or put the
installed exe's `.old-<stamp>` copy back in
`%LOCALAPPDATA%\Programs\Seamless Music Player\`.

## Same day, later: loop one, focus frame, shuffle edge

- Loop one only repeated once. Cause: when the engine handed over to the
  preloaded song, the player always moved its queue place forward by one,
  even when the "next" song was the same one on loop. The second time round
  it worked out the next song from the new place and moved on.
  Fix (`src/player.rs`): one helper, `next_index_after`, decides the next
  place for off, all and one; the hand-over uses it, so loop one stays put
  and loop all wraps to the top. A natural end with loop one and no
  hand-over ready restarts the same song. Unit test `loop_one_never_walks_off_the_song`.
- Main area focus frame was flat blue. Now a fixed layer pinned over the
  page draws the 2px blue to mauve edge (`ui/app.css`, `#page:focus-visible`).
- Shuffle and loop (and the other on/off play-bar buttons) showed "on" with a
  light fill. Now the fill stays and a 2px blue to mauve edge shows it.
- Old: `.iconbtn.on { background: rgba(137,180,250,0.12) }`, focus ring
  `inset 0 0 0 2px rgba(137,180,250,0.75)` on the page.
- Rollback: `src/player.rs.bak-20261210-1944`, `ui/app.css.bak-20261210-1944`,
  or the installed `.old-<stamp>` exe.

## Same day, 8:50 pm: light block after a resize, frame selector

- A lighter Mocha block (exactly the caption colour) stayed on the window at
  its old size after the window shrank. Windows kept the old frame sheet.
  Fix (`src/popup.rs` `main_glass`): reset the frame to zero and the caption
  colour to default, flush, extend the frame again, set the caption colour,
  then force a frame redraw (`SWP_FRAMECHANGED`). `src/main.rs` now rebuilds
  the glass only when the size really changed.
  Old: blur reset plus accent reapply only. Rollback: `src/popup.rs.bak-20261210-2045`,
  `src/main.rs.bak-20261210-2045`.
- The gradient main-area frame never drew: the rule asked for the page as a
  direct child of the body, and it sits one level deeper.
  Old: `body:has(> #page:focus-visible)::after`. New: `body:has(#page:focus-visible)::after`.
  Rollback: `ui/app.css.bak-20261210-2050`.

## Same day, 9:45 pm: the real cause of the light block

- The frame reset above did not fix it (checked on the 9:09 pm build). The
  real cause: the window's own drawing surface starts with a light fill.
  After a shrink and regrow, the old area keeps that fill and the new area is
  clear, so the glass shows a lighter rectangle at the old size. Measured
  edge at x=947, the old width. Light (63,64,96) against (33,33,49).
- Ruled out on a test window: frame extension, blur-behind, accent, caption
  colour, backdrop type, frame redraw, the Look mod's heal message.
- Fix (`src/popup.rs` `main_glass`): the frame-reset and frame-redraw steps are
  gone, and the glass rebuild now ends by filling the window's surface with
  black (clear under the glass). `main.rs` still rebuilds the glass 250 ms after
  a real size change.
  Old: frame reset plus `SWP_FRAMECHANGED`. New: black fill of the client area.
  Rollback: `src/popup.rs.bak-20261210-2140`.
