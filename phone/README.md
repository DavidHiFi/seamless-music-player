# Music Search for the phone

A small page for adding music from the phone, the same way the PC player does it:
search, tap Add, and the song shows up in the library a minute later.

- Searches people on Soulseek first, and YouTube at the same time.
- Songs come first, then albums with an "Add album" button, then YouTube results.
- Add tries the best few people at once and keeps whichever starts sending. If nobody
  starts within about 12 seconds it gets the song from YouTube instead.
- When the library has picked the song up, the page says so and Amperfy can play it.
- If the tower is asleep it gets woken, and the search runs again by itself.

## How it runs

- One small program on the always-on laptop, listening only on itself (port 8332).
  Tailscale serve puts it on the private network at the Music Search address.
- Soulseek runs on the tower. YouTube downloads run on the tower too, over ssh, and
  land in the same music folder the library reads.
- Logins are read at run time from the laptop's key folder and never reach the page.

## Settings

Everything that differs between machines is in
`%LOCALAPPDATA%\music-search-phone\settings.json`, made with the defaults on first run:

| Key | Default | What it is |
|---|---|---|
| `listen` | `127.0.0.1:8332` | The address the page listens on |
| `tower_host` | `192.168.0.11` | The tower on the home network |
| `ssh_user` | `localuser` | The Windows user ssh logs in as on the tower |
| `ssh_exe` | `C:\Windows\System32\OpenSSH\ssh.exe` | The ssh program |
| `yt_dlp` | `C:\Users\localuser\AppData\Local\Programs\Python\Python313\Scripts\yt-dlp.exe` | yt-dlp on the tower |
| `yt_folder` | `G:\Music\Downloads\YouTube` | Where finished downloads land, on the tower |
| `yt_temp` | `G:\Music Downloads\Incomplete` | yt-dlp's temporary folder, on the tower |
| `slskd_port` | `5030` | slskd's port on the tower |
| `wake_url` | `http://127.0.0.1:8899/wake?machine=tower` | The tower's wake relay, on this laptop |
| `navidrome` | `http://127.0.0.1:4533/rest` | Navidrome's API, on this laptop |

A missing file or key uses the default. A bad value keeps its default and the app still
starts. Delete the file to go back to every default. Restart the program after editing.

## Build

```
cargo build --release
```

Run the build on the tower, then copy `music-search-phone.exe` to the laptop.
