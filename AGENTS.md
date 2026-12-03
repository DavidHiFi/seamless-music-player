# Seamless Music Player

The owner's own music player, a Rust rewrite of Dopamine Enhanced. Read `SPEC.md` first:
it holds the decisions, the folder ownership, the IPC contract and the speed gate.

- Look and feel follow the `rice` skill (`C:\Users\localuser\.agents\skills\rice\SKILL.md`)
  and its references. Mocha, blue to mauve, FiraCode Nerd Font, real frosted glass.
- Builds only through the load gate (see SPEC.md). Never open windows, click or type.
- Keep search text inside its field and table-header hover fills inside their separators.
- Column headers and every hoverable thing rest on a 2px #45475A edge and hover to the same 2px blue to mauve edge; never a bare grey fill.
- A library refresh must keep unchanged song rows and only move them; never rebuild the list, it flashes blank.
- Every like, rating, playlist or queue action shows a toast naming the song and what happened (Spotify style), through `setLove`, `setRating` and `addToPlaylist`.
- Never touch the installed Dopamine Enhanced or its data folder; read copies only.
