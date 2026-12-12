# Phone settings file, and finishing the file-types pass

Date: 2026-12-12

## The phone app reads its addresses from a settings file

`phone/src/main.rs` had the tower's home address, the ssh user and every other
machine detail as constants, so moving it to another laptop or tower meant editing
code and rebuilding. Now:

- `%LOCALAPPDATA%\music-search-phone\settings.json` holds `listen`, `tower_host`,
  `ssh_user`, `ssh_exe`, `yt_dlp`, `yt_folder`, `yt_temp`, `slskd_port`, `wake_url`
  and `navidrome`. The defaults are the values the code used to hard-code.
- First run writes the file with every default, so it can be edited; a missing file
  or key uses the default, a bad value keeps its default, and a corrupt file is kept
  (not overwritten) while the app runs on the defaults. Delete the file to reset.
- `phone/README.md` documents every key.
- Four unit tests cover the defaults, a partial file, bad values and changing
  every value.

## The uncommitted file-types / instance / decoder pass

This pass was left in the working tree by the previous session: per-user file type
registration (`src/filetypes.rs`), single-instance hand-off of opened files
(`src/instance.rs`), a Media Foundation fallback decoder (`src/audio/mf.rs`), the
"Add opened files to the library" setting, and the `--decode-test`,
`--register-file-types` and `--verify-file-types` flags.

- Fixed: `external_track` was pasted twice in `src/library.rs` (a compile error);
  one copy remains.
- Build and tests re-run in this pass; results in the commit.

## Rollback

- Phone: `git checkout HEAD -- phone`.
- Main app: the previous release exe is kept in the install folder as
  `.old-<stamp>`, and `git checkout HEAD -- src ui Cargo.toml`.
