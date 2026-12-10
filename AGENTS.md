# Seamless Music Player

The owner's own music player, a Rust rewrite of Dopamine Enhanced. Read `SPEC.md` first:
it holds the decisions, the folder ownership, the IPC contract and the speed gate.

- Look and feel follow the `rice` skill (`C:\Users\localuser\.agents\skills\rice\SKILL.md`)
  and its references. Mocha, blue to mauve, FiraCode Nerd Font, real frosted glass.
- Builds only through the load gate (see SPEC.md). Never open windows, click or type.
- Keep search text inside its field.
- Column headers get no per-column box or edge; on hover the label turns blue to mauve with a 2px blue to mauve line under it, and the fill never changes.
- Every other hoverable thing rests on a 2px #45475A edge and hovers to the same 2px blue to mauve edge; never a bare grey fill.
- The songs sort is saved (`behaviour.songsSort`) and comes back after a restart.
- Toast and pop-up rings are an even 2px all the way round, drawn on the window's live corner radius; check all four corners at 4x before calling it done.
- The toast window fades with its words; its glass never shows as an empty box before or after.
- Keep the final peak guard on the audio output (`clip_guard`) and the audio thread's pro-audio class; they stop crackle.
- A rescan keeps every song's id, like, rating and play count: match paths in lower case and never re-insert a known path.
- A library refresh must keep unchanged song rows and only move them; never rebuild the list, it flashes blank.
- Every like, rating, playlist or queue action shows a toast naming the song and what happened (Spotify style), through `setLove`, `setRating` and `addToPlaylist`.
- Never touch the installed Dopamine Enhanced or its data folder; read copies only.
- Settings boxes flow in two CSS columns (one under 1040px wide) so no box leaves a hole. Rows have no fill, radius or hover; rows are split by a straight 1px line. Every control uses a real 2px border (padding-box over border-box), never a masked ring or inset shadow.
- Every setting on the page writes a real backend field; never show a switch that does nothing. Secrets (the ListenBrainz token) are never sent to the page or shown, only "Saved".
- The output device shows "System default (name)" when the saved id matches no device; never show a raw id.
- Tooltips go through the one styled `.tip` (app.js `tooltips()`); never leave a `title` attribute, WebView2 draws it as a stock grey tooltip.
- No fill, knob, glow or line pokes past an edge: inner fills sit at `inset` equal to the edge width with a smaller radius, the toggle knob keeps an even 2px gap, header hover lines run divider to divider. The harness edge audit must find nothing.
- Downloads save into the library's `Downloads` folder and are added to Songs the moment they finish; a download folder outside the library is added to the library.
