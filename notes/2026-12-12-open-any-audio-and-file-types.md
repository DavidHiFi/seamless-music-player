# Opening any audio file, and owning every audio type (2026-12-12)

## Opening files

- `smp.exe <file>...` now plays files (the same call Explorer makes for
  "Open with"). A file inside a library folder plays as a library track; one
  from outside plays as itself with its tag title, artist, album, length and
  cover (lofty through `library::external_track`).
- A second launch hands its files to the running copy over the named pipe
  `\\.\pipe\<instance>.Open` (`src/instance.rs`) and exits. The running copy
  shows its window (unless it was launched `--hidden`) and plays them. Older
  running builds have no pipe, so the sender falls back to the old
  "bring the window forward" event after 1.5 s instead of hanging.
- `SMP_INSTANCE` renames the mutex, show event and pipe, so a test copy runs
  beside the real app with its own `SMP_DATA_DIR` profile.
- The rest of an opened list queues in `Player::opened` and plays in order;
  `next` and the end of a song step through it. `OpenFiles` lines land in
  `open.log` in the app folder.

## Decoding

- `src/audio/decode.rs` is now a front that tries symphonia first and Media
  Foundation second (`src/audio/mf.rs`) and exposes one `Decoder` to the
  engine, so gapless, crossfade, EQ and ReplayGain are unchanged.
- Symphonia features added: `aiff`, `caf`, `mp1`, `mp2` (`ogg` and `mkv`
  were already on through its defaults). Symphonia 0.5 has no Opus or WMA
  decoder.
- Media Foundation covers what symphonia cannot: the Source Reader is asked
  for 32-bit float PCM, then 16-bit PCM, and its samples are converted to
  interleaved f32. It handles Opus, WMA and whatever else this Windows has a
  decoder for.
- `smp.exe --decode-test <file>...` decodes two seconds of each file through
  the app's own decoder and prints `OK <file> backend=... rate=... channels=...
  frames=... peak=...`. `scripts\audio-formats-test.ps1` makes a real 3 s
  file of each format with ffmpeg and runs it.

## File types

- `SeamlessMusicPlayer.<ext>` ProgIds under HKCU for every audio extension,
  `Applications\Seamless Music Player.exe` with `SupportedTypes`, and a
  `RegisteredApplications` entry with `Capabilities` so Settings > Default
  apps lists the app.
- UserChoice is set with the hash Windows validates (a Rust port of the
  PS-SFTA algorithm, checked against its output in a unit test). The key is
  deleted and recreated because its ACL refuses in-place writes; the hash
  covers the key's own last-write minute. `UserChoiceLatest` is removed when
  its ACL allows, so the classic key is the one read.
- `src/filetypes.rs` does all of it: `--register-file-types` registers and
  sets the defaults, `--verify-file-types` resolves every extension with
  `AssocQueryString(ASSOCSTR_EXECUTABLE)` and fails unless it is us.
  `scripts\register-file-types.ps1` is the thin wrapper.

## Notes

- AssocQueryString resolves nothing for a bare extension on this build; it
  needs a file path and a verb ("open"). The verify command must pass a path.
- The UserChoice hash from the reference PS-SFTA script does work on this
  build (proved on .tta), so no UserChoiceLatest hash was needed.
