# Download a song while it plays (0.1.12), 23 December 2026

- Fault: Download on a playing YouTube song ended in `[WinError 5] Access is denied`. The fetch tried to replace the cache file the player had open.
- Fix: a3f3d54, released as Stable v0.1.12.
- Real-app proof on a temporary GitHub Windows machine (run 51137237387, real YouTube): 0.1.11 showed the owner's error and left a `.temp.m4a`; the new build said "Added to your songs" and left nothing behind.
- Not proved: the exact song in the owner's screenshot. YouTube asked this PC to sign in ("not a bot") when it was last tried. The app now says YouTube is refusing downloads.
- Installed player: the release exe was put in place beside the open 0.1.11 (renamed to `.exe.old`, which the next start removes). The open copy stays 0.1.11 until it is quit and opened again. Rollback: the v0.1.11 zip on GitHub.
- After the release: icon-only buttons now keep an `aria-label` when the tooltip code takes their `title`. UI check 123 of 123; the new check fails without the fix. Not in 0.1.12, first in the next Nightly.
- `git push` hung on Warden this night (no helper process ever started, cause not found, machine overloaded). `gh api` worked, so the tag was made with `POST /git/refs`.
