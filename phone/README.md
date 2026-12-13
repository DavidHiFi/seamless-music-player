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
`%LOCALAPPDATA%\music-search-phone\settings.json` (overridable with `--config` or
`MSP_CONFIG`, or by setting `MSP_DATA_DIR`), made with the defaults on first run.
Environment variables (`MSP_*`) override the file, and CLI flags override both.

| Key | Default | Env / CLI | What it is |
|---|---|---|---|
| `listen` | `127.0.0.1:8332` | `MSP_LISTEN` / `--listen` | The address the page listens on |
| `tower_host` | `127.0.0.1` | `MSP_TOWER_HOST` / `--tower-host` | The tower IP or hostname on your network |
| `ssh_user` | `""` | `MSP_SSH_USER` / `--ssh-user` | SSH user on the tower (blank uses ssh config / current user) |
| `ssh_exe` | `C:\Windows\System32\OpenSSH\ssh.exe` | `MSP_SSH_EXE` / `--ssh-exe` | The ssh program |
| `yt_dlp` | `yt-dlp.exe` | `MSP_YT_DLP` / `--yt-dlp` | yt-dlp command or full path on the tower |
| `yt_folder` | `Music\Downloads\YouTube` | `MSP_YT_FOLDER` / `--yt-folder` | Where finished downloads land, on the tower |
| `yt_temp` | `Music\Downloads\Incomplete` | `MSP_YT_TEMP` / `--yt-temp` | yt-dlp's temporary folder, on the tower |
| `slskd_port` | `5030` | `MSP_SLSKD_PORT` / `--slskd-port` | slskd's port on the tower |
| `slskd_user` | `music` | `MSP_SLSKD_USER` / `--slskd-user` | slskd login username |
| `wake_url` | `http://127.0.0.1:8899/wake?machine=tower` | `MSP_WAKE_URL` / `--wake-url` | The tower's wake relay (blank disables wake calls) |
| `navidrome` | `http://127.0.0.1:4533/rest` | `MSP_NAVIDROME` / `--navidrome` | Navidrome's API base URL |
| `navidrome_user` | `music` | `MSP_NAVIDROME_USER` / `--navidrome-user` | Navidrome login username |

A missing file or key uses the default. A bad value keeps its default and the app still
starts. Run `music-search-phone --reset-settings` (or delete the file) to go back to every
default, or `--print-settings` to inspect the active config. Restart the program after
editing `settings.json`.

## Build

```
cargo build --release
```

Run the build on the tower, then copy `music-search-phone.exe` to the laptop.
