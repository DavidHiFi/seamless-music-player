//! Stable and Nightly updates. The app asks GitHub for the release on its
//! channel, checks the published SHA-256, and stages the zip. The staged zip
//! is unpacked over the app's own folder on the next open, so a running
//! player is never replaced under the owner's feet.
//!
//! The page contract is in notes/2026-12-21-finish.md (frozen):
//!   updates.status -> { channel, version, latest, pending }
//!   updates.check  -> the same, plus message

use crate::settings::{app_dir, Settings};
use serde_json::{json, Value};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const REPO: &str = "DavidHiFi/seamless-music-player";
const AGENT: &str = concat!("Vinyl/", env!("CARGO_PKG_VERSION"));

/// The build's own tag: v0.1.11 on a stable build, or the nightly tag the
/// release workflow compiled in (SMP_BUILD_TAG).
pub fn build_tag() -> String {
    match option_env!("SMP_BUILD_TAG") {
        Some(t) if !t.trim().is_empty() => t.trim().to_string(),
        _ => format!("v{}", env!("CARGO_PKG_VERSION")),
    }
}

pub fn channel(s: &Settings) -> String {
    match s
        .extra
        .get("updates")
        .and_then(|u| u.get("channel"))
        .and_then(Value::as_str)
    {
        Some("nightly") => "nightly".into(),
        _ => "stable".into(),
    }
}

fn updates_dir() -> PathBuf {
    app_dir().join("updates")
}

fn staged_path() -> PathBuf {
    updates_dir().join("staged.json")
}

fn cache_path() -> PathBuf {
    updates_dir().join("latest.json")
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn write_json(path: &Path, v: &Value) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_vec_pretty(v) {
        let _ = fs::write(path, text);
    }
}

/// What is staged, as its tag, when a checked download is waiting.
fn staged_tag() -> Option<String> {
    read_json(&staged_path())?
        .get("tag")?
        .as_str()
        .map(String::from)
}

fn cached_latest(channel: &str) -> String {
    read_json(&cache_path())
        .and_then(|v| v.get(channel).and_then(Value::as_str).map(String::from))
        .unwrap_or_default()
}

fn remember_latest(channel: &str, tag: &str) {
    let mut v = read_json(&cache_path()).unwrap_or_else(|| json!({}));
    if !v.is_object() {
        v = json!({});
    }
    v[channel] = json!(tag);
    write_json(&cache_path(), &v);
}

/// The shape the page reads, without asking GitHub (fast and offline-safe).
pub fn status(s: &Settings) -> Value {
    let channel = channel(s);
    let version = build_tag();
    let pending = staged_tag().map(|t| t != version).unwrap_or(false);
    json!({
        "channel": channel,
        "version": version,
        "latest": cached_latest(&channel),
        "pending": pending,
    })
}

fn semver(v: &str) -> Vec<u64> {
    v.trim_start_matches('v')
        .split('-')
        .next()
        .unwrap_or("")
        .split('.')
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

/// Is `latest` a different, newer build than `current`? A nightly of the
/// same base version counts, and so does a switch to the other channel.
fn is_newer(latest: &str, current: &str) -> bool {
    if latest.is_empty() || latest == current {
        return false;
    }
    let (a, b) = (semver(latest), semver(current));
    if a != b {
        return a > b;
    }
    true
}

#[derive(Clone)]
struct Release {
    tag: String,
    asset: String,
    zip_url: String,
    sums_url: String,
}

fn get_json(url: &str) -> Result<Value, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(20))
        .user_agent(AGENT)
        .build();
    let res = agent
        .get(url)
        .call()
        .map_err(|e| format!("GitHub could not be reached ({e})."))?;
    res.into_json::<Value>()
        .map_err(|e| format!("GitHub sent something odd ({e})."))
}

fn release_from(v: &Value, tag: &str) -> Result<Release, String> {
    let assets = v["assets"].as_array().cloned().unwrap_or_default();
    let wanted = format!("Vinyl-{}-win64.zip", tag.trim_start_matches('v'));
    let pick = |test: &dyn Fn(&str) -> bool| -> Option<String> {
        assets
            .iter()
            .filter_map(|a| a["name"].as_str())
            .find(|n| test(n))
            .map(String::from)
    };
    let asset = pick(&|n| n == wanted)
        .or_else(|| pick(&|n| n == wanted.replacen("Vinyl-", "SeamlessMusicPlayer-", 1)))
        .ok_or_else(|| format!("{tag} has no Windows zip yet."))?;
    let url_of = |name: &str| {
        assets
            .iter()
            .find(|a| a["name"].as_str() == Some(name))
            .and_then(|a| a["browser_download_url"].as_str())
            .map(String::from)
    };
    let zip_url = url_of(&asset).ok_or("The release has no download link.")?;
    let sums_url = url_of("SHA256SUMS")
        .ok_or("This release has no SHA256SUMS, so it cannot be checked and was not used.")?;
    Ok(Release { tag: tag.to_string(), asset, zip_url, sums_url })
}

fn latest_release(channel: &str) -> Result<Release, String> {
    if channel == "nightly" {
        let list = get_json(&format!("https://api.github.com/repos/{REPO}/releases?per_page=40"))?;
        let arr = list.as_array().ok_or("GitHub sent something odd.")?;
        for r in arr {
            let tag = r["tag_name"].as_str().unwrap_or("");
            if !r["prerelease"].as_bool().unwrap_or(false) {
                continue;
            }
            if tag.starts_with('v') && tag.to_lowercase().contains("nightly") {
                return release_from(r, tag);
            }
        }
        Err("There is no Nightly build yet.".into())
    } else {
        let r = get_json(&format!("https://api.github.com/repos/{REPO}/releases/latest"))?;
        let tag = r["tag_name"].as_str().unwrap_or("").to_string();
        if tag.is_empty() {
            return Err("GitHub has no release yet.".into());
        }
        release_from(&r, &tag)
    }
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(300))
        .user_agent(AGENT)
        .build();
    let res = agent
        .get(url)
        .call()
        .map_err(|e| format!("The download failed ({e})."))?;
    let mut bytes = Vec::new();
    res.into_reader()
        .read_to_end(&mut bytes)
        .map_err(|e| format!("The download stopped early ({e})."))?;
    Ok(bytes)
}

/// The hash beside one asset in a SHA256SUMS listing.
fn sums_hash(sums: &str, asset: &str) -> Option<String> {
    for line in sums.lines() {
        let mut parts = line.split_whitespace();
        let (Some(hash), Some(name)) = (parts.next(), parts.next()) else {
            continue;
        };
        if name.trim_start_matches('*') == asset && hash.len() == 64 {
            return Some(hash.to_lowercase());
        }
    }
    None
}

/// Ask GitHub for the channel's release and stage a newer one.
pub fn check(s: &Settings) -> Value {
    let channel = channel(s);
    let mut out = status(s);
    let release = match latest_release(&channel) {
        Ok(r) => r,
        Err(e) => {
            out["message"] = json!(e);
            return out;
        }
    };
    remember_latest(&channel, &release.tag);
    out["latest"] = json!(release.tag);
    if !is_newer(&release.tag, &build_tag()) {
        out["message"] = json!("You are on the newest version.");
        return out;
    }
    match stage(&release) {
        Ok(()) => {
            out["pending"] = json!(true);
            out["message"] = json!(format!("{} is ready. It installs the next time the app opens.", release.tag));
        }
        Err(e) => out["message"] = json!(e),
    }
    out
}

fn stage(r: &Release) -> Result<(), String> {
    let dir = updates_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("The update folder could not be made ({e})."))?;
    let sums = download(&r.sums_url)?;
    let sums = String::from_utf8_lossy(&sums);
    let want = sums_hash(&sums, &r.asset)
        .ok_or("SHA256SUMS has no line for this download, so it was not used.")?;
    let bytes = download(&r.zip_url)?;
    let have = hex(&sha256(&bytes));
    if have != want {
        return Err("The download did not match the checksum DavidHiFi published, so it was not used.".into());
    }
    let zip = dir.join(&r.asset);
    fs::write(&zip, &bytes).map_err(|e| format!("The update could not be saved ({e})."))?;
    write_json(
        &staged_path(),
        &json!({ "tag": r.tag, "asset": r.asset, "channel": channel_from_tag(&r.tag) }),
    );
    Ok(())
}

fn channel_from_tag(tag: &str) -> &'static str {
    if tag.to_lowercase().contains("nightly") {
        "nightly"
    } else {
        "stable"
    }
}

/// On open: if a checked zip is waiting, unpack it over this app's folder.
/// The running exe is renamed first (Windows allows that), so the new files
/// are in place for the next start and nothing is replaced mid-song.
pub fn apply_staged_on_start() {
    // Leftovers from an update that ran a moment ago.
    if let Ok(exe) = std::env::current_exe() {
        let old = exe.with_extension("exe.old");
        if old.exists() {
            let _ = fs::remove_file(old);
        }
    }
    let Some(staged) = read_json(&staged_path()) else { return };
    let Some(asset) = staged["asset"].as_str() else { return };
    let tag = staged["tag"].as_str().unwrap_or("");
    if tag == build_tag().as_str() {
        // This build already is what was staged (the zip went in last time).
        let _ = fs::remove_file(staged_path());
        let _ = fs::remove_file(updates_dir().join(asset));
        return;
    }
    let zip = updates_dir().join(asset);
    if !zip.is_file() {
        let _ = fs::remove_file(staged_path());
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let Some(dir) = exe.parent() else { return };
    let unpack = updates_dir().join("unpack");
    let _ = fs::remove_dir_all(&unpack);
    if expand(&zip, &unpack).is_err() {
        let _ = fs::remove_dir_all(&unpack);
        return;
    }
    let Some(new_exe) = find_exe(&unpack) else {
        let _ = fs::remove_dir_all(&unpack);
        return;
    };
    let old = exe.with_extension("exe.old");
    let _ = fs::remove_file(&old);
    // Keep the running file addressable; the new one takes its name.
    if fs::rename(&exe, &old).is_err() {
        let _ = fs::remove_dir_all(&unpack);
        return;
    }
    if fs::copy(&new_exe, &exe).is_err() {
        let _ = fs::rename(&old, &exe);
        let _ = fs::remove_dir_all(&unpack);
        return;
    }
    if let Some(lic) = find_file(&unpack, "LICENSE") {
        let _ = fs::copy(lic, dir.join("LICENSE"));
    }
    let _ = fs::remove_file(&zip);
    let _ = fs::remove_file(staged_path());
    let _ = fs::remove_dir_all(&unpack);
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in fs::read_dir(dir).ok()? {
        let p = entry.ok()?.path();
        if p.is_file() && p.file_name()?.to_string_lossy().eq_ignore_ascii_case(name) {
            return Some(p);
        }
        if p.is_dir() {
            if let Some(found) = find_file(&p, name) {
                return Some(found);
            }
        }
    }
    None
}

fn find_exe(dir: &Path) -> Option<PathBuf> {
    find_file(dir, "Vinyl.exe").or_else(|| find_file(dir, "Seamless Music Player.exe"))
}

#[cfg(windows)]
fn expand(zip: &Path, into: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    fs::create_dir_all(into).map_err(|e| e.to_string())?;
    let q = |p: &Path| p.display().to_string().replace('\'', "''");
    let script = format!(
        "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
        q(zip),
        q(into)
    );
    let out = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/* ---------- SHA-256, checked against the standard test vectors ---------- */

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bitlen = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh) =
            (h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (i, v) in [a, b, c, d, e, f, g, hh].iter().enumerate() {
            h[i] = h[i].wrapping_add(*v);
        }
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn newer_versions_read_in_plain_order() {
        assert!(is_newer("v0.1.12", "v0.1.11"));
        assert!(!is_newer("v0.1.10", "v0.1.11"));
        assert!(!is_newer("v0.1.11", "v0.1.11"));
        assert!(is_newer("v0.1.12-nightly.20261221", "v0.1.11"));
        assert!(is_newer("v0.1.12", "v0.1.12-nightly.20261221"), "a channel switch counts");
        assert!(!is_newer("v0.1.11-nightly.20261221", "v0.1.12"));
    }

    #[test]
    fn vinyl_download_wins_and_old_releases_still_work() {
        let mut release = json!({"assets":[
            {"name":"SHA256SUMS","browser_download_url":"sums"},
            {"name":"SeamlessMusicPlayer-1.2.3-win64.zip","browser_download_url":"old"}
        ]});
        assert_eq!(release_from(&release, "v1.2.3").unwrap().zip_url, "old");
        release["assets"].as_array_mut().unwrap().push(json!({
            "name":"Vinyl-1.2.3-win64.zip","browser_download_url":"new"
        }));
        assert_eq!(release_from(&release, "v1.2.3").unwrap().zip_url, "new");
        assert!(release_from(&release, "v1.2.4").is_err());
    }

    #[test]
    fn sums_lines_are_matched_by_name() {
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let sums = format!("{a}  SeamlessMusicPlayer-0.1.2-win64.zip\n{b} *SeamlessMusicPlayer-0.1.3-win64.zip\n");
        assert_eq!(sums_hash(&sums, "SeamlessMusicPlayer-0.1.3-win64.zip"), Some(b));
        assert_eq!(sums_hash(&sums, "missing.zip"), None);
    }

    #[test]
    fn a_missing_channel_setting_means_stable() {
        let mut s = Settings::default();
        assert_eq!(channel(&s), "stable");
        s.set_key("updates.channel", json!("nightly"));
        assert_eq!(channel(&s), "nightly");
        s.set_key("updates.channel", json!("sideways"));
        assert_eq!(channel(&s), "stable");
    }
}
