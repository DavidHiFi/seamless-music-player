## What is new

This version comes from going over everything changed since 0.1.11 again and again until a pass found nothing.

### Playing
- Play always makes a sound: after a restart, after the queue has ended, and when only an online song is waiting. It could show as playing with nothing to hear.
- An online song you add to the queue plays in its place, and the album carries on after it.
- Moving or removing songs while an online song plays no longer skips a song or brings back one that has been.
- Taking the last song out of the queue while it plays stops there. It used to start the song before it.
- A song that is gone from your library is passed over. If nothing in the queue opens, the player stops.
- A song that plays to its end counts as one play. It was counted, and sent to your scrobbler, twice.
- With crossfade on, changing the queue in the middle of a fade no longer leaves the player silent.
- An online song that takes a while to fetch no longer cuts off something you picked after it.

### Downloading
- When YouTube cannot be reached, the message says so. It used to blame Windows.
- A song that was fetched but could not be moved to your downloads is kept, so trying again does not fetch it again.
- Songs kept only for playing online are removed after 14 days. Your library and downloads are not touched.
- Problems are written to `download.log` in the player's data folder.

## Install

Download `SeamlessMusicPlayer-0.1.13-win64.zip`, unzip it anywhere and run `Seamless Music Player.exe`. It is also in Seamless Workshop, which keeps it up to date. Your library and settings stay through installs and uninstalls.
