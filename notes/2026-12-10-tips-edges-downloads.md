# Styled tooltips, clean edges, downloads straight into Songs (2026-12-10)

Asked: style the tooltips and every other pop-up, make sure no fill pokes past a border,
check the rice recipe is not teaching wrong borders, centre the toggle knob, make
downloaded tracks show in Songs at once, and make the column header hover line span the
whole column.

## Changes

| Part | Old | New |
|---|---|---|
| Tooltips | Native Windows tooltips from `title` (grey, square, 1px) plus a CSS `[data-tip]::after` tip with no edge | One styled `.tip` for every window: opaque Mocha base, 2px #45475A edge, pill radius, 12px text, below the target and flipped above when there is no room, kept inside the window, open and close motion following the motion settings. A watcher moves every `title` into `data-tip`, including ones added later. |
| Toggle knob | 12px knob at uneven gap, glow spilling past the track | 12x12 at 2px from every side, on state slides 20px, no glow |
| Column header line | `left: 8px; right: 12px`, stopped short of the column | Divider to divider (`left: 0; right: 1px`), only the first and last columns pull in 8px to clear the rounded corner |
| Search box | Masked ring on a fill that ran under it, hover changed the fill | Real 2px border: fill on padding-box, edge on border-box; hover, focus and typed text swap the edge to blue to mauve |
| Row hover fills | `.row::before` and first-cell fill at `inset: 0`, corners over the ring | `inset` = edge width, radius 6px and 4px, inside the ring |
| Downloads | Saved to the app's own data folder, which nothing watches, so they never reached Songs | Saved to the first library folder's `Downloads` (or the folder set in settings, which is added to the library if it is outside it). Each finished download is added to the library the moment it lands, and Songs refreshes. Toast now says "Added to your songs". |
| Stranded files | Three downloads stuck in `%APPDATA%\Seamless Music Player\Downloads` | Moved into `G:\Music\Downloads`; library went from 707 to 710 songs |

Rice recipe fixed at the same time (`agent-tools\skills\rice`): defects 87 and the
offset-shadow item no longer teach an inset-shadow or masked ring; new defects 130 (fill
or knob past an edge) and 131 (stock `title` tooltips in a web view); `ui-audit.mjs` gained
the `protrude` and `nativeTitle` checks.

## Checks

`tests/ui/ui_check.js` gained an edge audit on five pages, tooltip checks (no `title`
left, shows, edge colour and width, fill, stays in view, hides) and a knob gap check.

## Backups and rollback

- `ui/app.css.bak-20261210-tip`, `ui/app.js.bak-20261210-tip`
- `src/online.rs.bak-20261210-dl`, `src/library.rs.bak-20261210-dl`, `src/main.rs.bak-20261210-dl`
- `tests/ui/ui_check.js.bak-20261210-edge`
- Installed exe: `Seamless Music Player.exe.old-20261210` beside the live one
- Rollback: copy the backups back and rebuild, or put the old exe back. The three moved
  songs can stay where they are.
