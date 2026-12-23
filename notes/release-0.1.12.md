## What is new

### Downloading a song you are playing
- Download now works on a YouTube song that is already playing. It used to stop with "Download failed ... Access is denied", because the fetch tried to write over the file the player had open.
- A song you just played is copied straight into your downloads instead of being fetched a second time. The same goes for Add to queue and Play next.
- Two videos with the same title no longer clash.
- Half-made YouTube files from stopped or failed downloads are cleaned up, including old ones when the app opens. Finished songs and Soulseek's unfinished files are left alone.
- Stopping a YouTube download now stops all of it. Part of it could keep running before.
- A failed YouTube download says what happened in plain words instead of showing file names and error codes.

### Soulseek
- A search you replace by typing on is now stopped properly before it is removed, so slskd no longer logs a database error for it.

## Install

Download `SeamlessMusicPlayer-0.1.12-win64.zip`, unzip it anywhere and run `Seamless Music Player.exe`. It is also in Seamless Workshop, which keeps it up to date. Your library and settings stay through installs and uninstalls.
