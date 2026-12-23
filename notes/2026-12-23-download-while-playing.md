# Download a song while it plays (0.1.12), 23 December 2026

- Fault: Download on a playing YouTube song ended in `[WinError 5] Access is denied`. The fetch tried to replace the cache file the player had open.
- Fix: a3f3d54, released as Stable v0.1.12.
- Real-app proof on a temporary GitHub Windows machine (run 51137237387, real YouTube): 0.1.11 showed the owner's error and left a `.temp.m4a`; the new build said "Added to your songs" and left nothing behind.
- Not proved: the exact song in the owner's screenshot. YouTube asked this PC to sign in ("not a bot") when it was last tried. The app now says YouTube is refusing downloads.
- Installed player: the release exe was put in place beside the open 0.1.11 (renamed to `.exe.old`, which the next start removes). The open copy stays 0.1.11 until it is quit and opened again. Rollback: the v0.1.11 zip on GitHub.
- After the release: icon-only buttons now keep an `aria-label` when the tooltip code takes their `title`. UI check 123 of 123; the new check fails without the fix. Not in 0.1.12, first in the next Nightly.
- `git push` hung on Warden this night (no helper process ever started, cause not found, machine overloaded). `gh api` worked, so the tag was made with `POST /git/refs`.

## Review loop (0.1.13)

- Asked for: a review loop. Nine read-only passes over everything since v0.1.11, fixing and testing after each. Pass 9 found nothing.
- Runs on a temporary branch (tests, build, real app old and new): 51255402859, 51294914837, 51302377273, 51303798413, 51305751353, 51307812443, 51308690133.
- Real app with YouTube cut off: 0.1.12 blamed Windows, the new build says YouTube could not be reached. Only the 20-day-old play copy was removed.
- Left on purpose: slskd's incomplete folder is not swept, because it holds real songs. The 0.1.12 notes claimed more than that and were corrected.
- Left on purpose: `copy_ready` copies a few MB while holding its lock. It is short, and it keeps two downloads from clashing.
- Queue rule: `index` is the playing library song, or with `ahead` the next one to come. `last_ahead` keeps that through a restart.
- Open: one moderate Dependabot alert (`glib` below 0.20.0), not looked into this time.
