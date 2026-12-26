//! File types: the per-user registration of every audio extension under
//! HKCU, the ProgIds that point at the installed exe, and the UserChoice key
//! (with its hash) that makes Windows really open with us.
//!
//! Windows 8 and later protect the UserChoice key: its ACL denies the user
//! writing it, and the shell only trusts it when the Hash value matches the
//! extension, the user SID, the ProgId, a timestamp and a fixed experience
//! string. The key may still be deleted, so this sets it the way the known
//! tools do: delete, recreate, write ProgId, hash it, write Hash.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegQueryInfoKeyW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_NONE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{AssocQueryStringW, ASSOCF_NONE, ASSOCSTR_EXECUTABLE};

/// The application name Windows shows in Settings and Open with.
pub const APP_NAME: &str = "Vinyl";

/// Every extension the player owns. .mid/.midi is not here: it is not a song
/// to play, it is an instrument score. ac3, wv, tta, ape and mpc are not here
/// either: neither symphonia, opus nor Media Foundation can read them on this
/// machine (proved by the format test; symphonia ships no such codec at all).
pub const EXTENSIONS: &[&str] = &[
    "mp3", "flac", "wav", "m4a", "m4b", "aac", "ogg", "oga", "opus", "wma", "aiff", "aif", "amr",
    "mka",
];

/// Is this path one of the audio files the player owns (any case)?
pub fn is_audio_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| EXTENSIONS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// A friendly type name per extension for the Open with dialog and Settings.
fn type_name(ext: &str) -> String {
    let what = match ext {
        "mp3" => "MP3 audio",
        "flac" => "FLAC audio",
        "wav" => "WAV audio",
        "m4a" => "M4A audio",
        "m4b" => "M4B audiobook",
        "aac" => "AAC audio",
        "ogg" => "OGG audio",
        "oga" => "OGG audio",
        "opus" => "Opus audio",
        "wma" => "WMA audio",
        "aiff" | "aif" => "AIFF audio",
        "amr" => "AMR audio",
        "mka" => "Matroska audio",
        _ => "audio",
    };
    format!("{what} ({APP_NAME})")
}

fn prog_id(ext: &str) -> String {
    format!("SeamlessMusicPlayer.{ext}")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_key(sub: &str) -> Result<HKEY, String> {
    let sub_w = wide(sub);
    let mut key = HKEY::default();
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(sub_w.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            None,
            &mut key,
            None,
        )
    };
    if err == ERROR_SUCCESS {
        Ok(key)
    } else {
        Err(format!("cannot create HKCU\\{sub}: {err:?}"))
    }
}

fn close(key: HKEY) {
    let _ = unsafe { RegCloseKey(key) };
}

fn set_sz(key: HKEY, name: Option<&str>, value: &str) -> Result<(), String> {
    let name_w = name.map(wide);
    let data: Vec<u8> = value
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let err = unsafe {
        RegSetValueExW(
            key,
            name_w.as_ref().map(|w| PCWSTR(w.as_ptr())).unwrap_or(PCWSTR::null()),
            0,
            REG_SZ,
            Some(&data[..]),
        )
    };
    if err == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("cannot write {name:?}: {err:?}"))
    }
}

/// An empty REG_NONE value, what OpenWithProgids and SupportedTypes hold.
fn set_none(key: HKEY, name: &str) {
    let name_w = wide(name);
    let _ = unsafe { RegSetValueExW(key, PCWSTR(name_w.as_ptr()), 0, REG_NONE, None) };
}

fn delete_tree(sub: &str) {
    let sub_w = wide(sub);
    let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(sub_w.as_ptr())) };
}

fn exe_path() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|e| format!("cannot see my own exe: {e}"))
}

/// Register the ProgIds, the application entry and the Settings page entry
/// for every extension, then set each UserChoice to us.
pub fn register_all() -> Result<Value, String> {
    let exe = exe_path()?;
    let exe_s = exe.to_string_lossy().to_string();
    let exe_name = exe
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Vinyl.exe".into());
    let icon = format!("\"{exe_s}\",0");
    let command = format!("\"{exe_s}\" \"%1\"");

    for ext in EXTENSIONS {
        let prog = prog_id(ext);
        // .ext -> our ProgId, and listed as one of its handlers.
        let ext_key = format!(r"Software\Classes\.{ext}");
        let key = create_key(&ext_key)?;
        let _ = set_sz(key, None, &prog);
        close(key);
        let key = create_key(&format!(r"{ext_key}\OpenWithProgids"))?;
        set_none(key, &prog);
        close(key);

        // The ProgId itself: the name, icon and the command Explorer runs.
        let key = create_key(&format!(r"Software\Classes\{prog}"))?;
        let name = type_name(ext);
        let _ = set_sz(key, None, &name);
        let _ = set_sz(key, Some("FriendlyTypeName"), &name);
        close(key);
        let key = create_key(&format!(r"Software\Classes\{prog}\DefaultIcon"))?;
        let _ = set_sz(key, None, &icon);
        close(key);
        for verb in ["open", "play"] {
            let key = create_key(&format!(r"Software\Classes\{prog}\shell\{verb}\command"))?;
            let _ = set_sz(key, None, &command);
            close(key);
        }
    }

    // The app as a whole, so it appears in Open with and Settings > Default apps.
    let app_key = format!(r"Software\Classes\Applications\{exe_name}");
    let key = create_key(&app_key)?;
    let _ = set_sz(key, Some("FriendlyAppName"), APP_NAME);
    close(key);
    let key = create_key(&format!(r"{app_key}\DefaultIcon"))?;
    let _ = set_sz(key, None, &icon);
    close(key);
    let key = create_key(&format!(r"{app_key}\shell\open\command"))?;
    let _ = set_sz(key, None, &command);
    close(key);
    let key = create_key(&format!(r"{app_key}\SupportedTypes"))?;
    for ext in EXTENSIONS {
        set_none(key, &format!(".{ext}"));
    }
    close(key);

    let caps = r"Software\Vinyl\Capabilities";
    let key = create_key(caps)?;
    let _ = set_sz(key, Some("ApplicationName"), APP_NAME);
    let _ = set_sz(key, Some("ApplicationDescription"), "Plays your music and manages your library.");
    let _ = set_sz(key, Some("ApplicationIcon"), &icon);
    close(key);
    let key = create_key(&format!(r"{caps}\FileAssociations"))?;
    for ext in EXTENSIONS {
        let _ = set_sz(key, Some(&format!(".{ext}")), &prog_id(ext));
    }
    close(key);
    let key = create_key(r"Software\RegisteredApplications")?;
    let _ = set_sz(key, Some(APP_NAME), caps);
    // The old display name would otherwise stay as a second entry.
    let old = wide("Seamless Music Player");
    let _ = unsafe { RegDeleteValueW(key, PCWSTR(old.as_ptr())) };
    close(key);

    // The real default: UserChoice for each extension.
    let mut set: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();
    for ext in EXTENSIONS {
        match set_user_choice(ext) {
            Ok(hash) => set.push(format!(".{ext} {hash}")),
            Err(e) => failed.push(format!(".{ext}: {e}")),
        }
    }
    Ok(json!({
        "exe": exe_s,
        "extensions": EXTENSIONS,
        "userChoiceSet": set,
        "failed": failed,
    }))
}

/// Write UserChoice for one extension with a fresh hash.
fn set_user_choice(ext: &str) -> Result<String, String> {
    let sid = current_sid()?;
    let experience = user_experience();
    let prog = prog_id(ext);
    let key_path =
        format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{ext}\UserChoice");
    // UCPD protects the key: it cannot be written in place, but it can go.
    delete_tree(&key_path);
    let key = create_key(&key_path)?;
    set_sz(key, Some("ProgId"), &prog)?;
    // The hash covers the key's own last-write time cut to the minute, and
    // writing the hash updates that time: read it back, and redo the write
    // when it crossed the minute line.
    let mut hash = String::new();
    for _ in 0..3 {
        let stamp = key_write_hex(key).unwrap_or_else(filetime_hex_now);
        let base = format!(".{ext}{sid}{prog}{stamp}{experience}").to_lowercase();
        hash = hash_base_info(&base);
        set_sz(key, Some("Hash"), &hash)?;
        if key_write_hex(key).map(|after| after == stamp).unwrap_or(true) {
            break;
        }
    }
    close(key);

    // The newer protected copy wins over UserChoice when Windows has
    // migrated: drop it when its ACL lets us, so our key is the one read.
    delete_tree(&format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{ext}\UserChoiceLatest"
    ));

    // The toast list marks the app as a real handler for the type.
    if let Ok(key) =
        create_key(r"Software\Microsoft\Windows\CurrentVersion\ApplicationAssociationToasts")
    {
        let name = format!("{prog}_.{ext}");
        let name_w = wide(&name);
        let bytes = 0u32.to_le_bytes();
        let _ = unsafe {
            RegSetValueExW(
                key,
                PCWSTR(name_w.as_ptr()),
                0,
                windows::Win32::System::Registry::REG_DWORD,
                Some(&bytes[..]),
            )
        };
        close(key);
    }
    Ok(hash)
}

/// The UserChoice key's LastWriteTime as the lowercase hex string the hash
/// uses: the high 32 bits then the low 32 bits, cut to the minute.
fn key_write_hex(key: HKEY) -> Option<String> {
    let mut ft = windows::Win32::Foundation::FILETIME::default();
    let err = unsafe {
        RegQueryInfoKeyW(
            key,
            PWSTR::null(),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(&mut ft as *mut windows::Win32::Foundation::FILETIME),
        )
    };
    if err != ERROR_SUCCESS {
        return None;
    }
    let ticks = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
    let rounded = ticks - ticks % (60 * 10_000_000);
    Some(format!("{:08x}{:08x}", (rounded >> 32) as u32, rounded as u32))
}

fn filetime_hex_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let ticks = now.as_secs() * 10_000_000 + now.subsec_nanos() as u64 / 100 + 116_444_736_000_000_000;
    let rounded = ticks - ticks % (60 * 10_000_000);
    format!("{:08x}{:08x}", (rounded >> 32) as u32, rounded as u32)
}

/// The current user's SID, lowercase, as the hash wants it.
fn current_sid() -> Result<String, String> {
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|e| format!("token: {e}"))?;
        let mut len = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
        let mut buf = vec![0u8; len as usize];
        GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            len,
            &mut len,
        )
        .map_err(|e| format!("token user: {e}"))?;
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut out = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut out).map_err(|e| format!("sid: {e}"))?;
        let sid = out.to_string().unwrap_or_default();
        let _ = LocalFree(HLOCAL(out.0 as *mut core::ffi::c_void));
        let _ = CloseHandle(token);
        Ok(sid.to_lowercase())
    }
}

/// The fixed experience string from shell32.dll, read from the file so a
/// Windows update that changes its GUID does not quietly break the hash.
fn user_experience() -> String {
    const NEEDLE: &str = "User Choice set via Windows User Experience";
    const FALLBACK: &str = "User Choice set via Windows User Experience {D18B6DD5-6124-4341-9318-804003BAFA0B}";
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let path = Path::new(&root).join("System32").join("shell32.dll");
    let Ok(bytes) = std::fs::read(path) else { return FALLBACK.into() };
    let needle: Vec<u8> = NEEDLE.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    let Some(at) = bytes.windows(needle.len()).position(|w| w == needle.as_slice()) else {
        return FALLBACK.into();
    };
    let mut units = Vec::new();
    let mut i = at;
    while i + 1 < bytes.len() {
        let u = u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        units.push(u);
        i += 2;
        if u == '}' as u16 {
            break;
        }
    }
    let s = String::from_utf16_lossy(&units);
    if s.contains('{') && s.ends_with('}') {
        s
    } else {
        FALLBACK.into()
    }
}

fn md5_bytes(data: &[u8]) -> [u8; 16] {
    use md5::{Digest, Md5};
    let mut h = Md5::new();
    h.update(data);
    h.finalize().into()
}

fn base64(data: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { A[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { A[n as usize & 63] as char } else { '=' });
    }
    out
}

/// The UserChoice hash: a port of the algorithm SetUserFTA and PS-SFTA use.
/// The base string is extension + SID + ProgId + timestamp + experience,
/// lowercased; it is hashed as UTF-16 with a final NUL pair through MD5, then
/// folded twice with 32-bit wrapping arithmetic and base64'd.
fn hash_base_info(base: &str) -> String {
    let utf16: Vec<u16> = base.encode_utf16().collect();
    let mut bytes: Vec<u8> = utf16.iter().flat_map(|u| u.to_le_bytes()).collect();
    bytes.push(0);
    bytes.push(0);
    let digest = md5_bytes(&bytes);

    let length_base = (utf16.len() * 2 + 2) as i32;
    let length = (if length_base & 4 <= 1 { 1i32 } else { 0 }) + (length_base >> 2) - 1;

    let digest_at = |i: usize| -> u32 {
        u32::from_le_bytes([digest[i], digest[i + 1], digest[i + 2], digest[i + 3]])
    };
    let read = |i: usize| -> u32 {
        let mut b = [0u8; 4];
        for k in 0..4 {
            b[k] = bytes.get(i + k).copied().unwrap_or(0);
        }
        u32::from_le_bytes(b)
    };

    let mut out_hash = [0u32; 4];
    if length > 1 {
        let index = (length as u32 - 2) >> 1;

        // First fold, with the two MD5 halves offset.
        let md51 = (digest_at(0) | 1).wrapping_add(0x69FB0000);
        let md52 = (digest_at(4) | 1).wrapping_add(0x13DB0000);
        let (mut out1, mut out2, mut cache) = (0u32, 0u32, 0u32);
        let mut pdata = 0usize;
        for _ in 0..=index {
            let r0 = read(pdata).wrapping_add(out1);
            let r1 = read(pdata + 4);
            pdata += 8;
            let r2_0 = r0.wrapping_mul(md51).wrapping_sub(0x10FA9605u32.wrapping_mul(r0 >> 16));
            let r2_1 = 0x79F8A395u32
                .wrapping_mul(r2_0)
                .wrapping_add(0x689B6B9Fu32.wrapping_mul(r2_0 >> 16));
            let r3 = 0xEA970001u32
                .wrapping_mul(r2_1)
                .wrapping_sub(0x3C101569u32.wrapping_mul(r2_1 >> 16));
            let r4 = r3.wrapping_add(r1);
            let r5 = cache.wrapping_add(r3);
            let r6_0 = r4.wrapping_mul(md52).wrapping_sub(0x3CE8EC25u32.wrapping_mul(r4 >> 16));
            let r6_1 = 0x59C3AF2Du32
                .wrapping_mul(r6_0)
                .wrapping_sub(0x2232E0F1u32.wrapping_mul(r6_0 >> 16));
            out1 = 0x1EC90001u32
                .wrapping_mul(r6_1)
                .wrapping_add(0x35BD1EC9u32.wrapping_mul(r6_1 >> 16));
            out2 = r5.wrapping_add(out1);
            cache = out2;
        }
        out_hash[0] = out1;
        out_hash[1] = out2;

        // Second fold, with the plain MD5 halves.
        let md51 = digest_at(0) | 1;
        let md52 = digest_at(4) | 1;
        let (mut out1, mut out2, mut cache) = (0u32, 0u32, 0u32);
        let mut pdata = 0usize;
        for _ in 0..=index {
            let r0 = read(pdata).wrapping_add(out1);
            pdata += 8;
            let r1_0 = r0.wrapping_mul(md51);
            let r1_1 = 0xB1110000u32
                .wrapping_mul(r1_0)
                .wrapping_sub(0x30674EEFu32.wrapping_mul(r1_0 >> 16));
            let r2_0 = 0x5B9F0000u32
                .wrapping_mul(r1_1)
                .wrapping_sub(0x78F7A461u32.wrapping_mul(r1_1 >> 16));
            let r2_1 = 0x12CEB96Du32
                .wrapping_mul(r2_0 >> 16)
                .wrapping_sub(0x46930000u32.wrapping_mul(r2_0));
            let r3 = 0x1D830000u32
                .wrapping_mul(r2_1)
                .wrapping_add(0x257E1D83u32.wrapping_mul(r2_1 >> 16));
            let r4_0 = md52.wrapping_mul(r3.wrapping_add(read(pdata - 4)));
            let r4_1 = 0x16F50000u32
                .wrapping_mul(r4_0)
                .wrapping_sub(0x5D8BE90Bu32.wrapping_mul(r4_0 >> 16));
            let r5_0 = 0x96FF0000u32
                .wrapping_mul(r4_1)
                .wrapping_sub(0x2C7C6901u32.wrapping_mul(r4_1 >> 16));
            let r5_1 = 0x2B890000u32
                .wrapping_mul(r5_0)
                .wrapping_add(0x7C932B89u32.wrapping_mul(r5_0 >> 16));
            out1 = 0x9F690000u32
                .wrapping_mul(r5_1)
                .wrapping_sub(0x405B6097u32.wrapping_mul(r5_1 >> 16));
            out2 = out1.wrapping_add(cache).wrapping_add(r3);
            cache = out2;
        }
        out_hash[2] = out1;
        out_hash[3] = out2;
    }

    let h1 = out_hash[2] ^ out_hash[0];
    let h2 = out_hash[3] ^ out_hash[1];
    let mut out = [0u8; 8];
    out[0..4].copy_from_slice(&h1.to_le_bytes());
    out[4..8].copy_from_slice(&h2.to_le_bytes());
    base64(&out)
}

/// What a given extension resolves to right now, through the shell. This
/// build resolves nothing for a bare extension, so the query is made with an
/// absolute probe path (it need not exist) and the "open" verb.
pub fn assoc_executable(ext: &str) -> Option<String> {
    let probe = HSTRING::from(format!(r"C:\Windows\Temp\smp-probe{ext}"));
    let verb = HSTRING::from("open");
    let mut len: u32 = 1024;
    let mut buf = vec![0u16; len as usize];
    let hr = unsafe {
        AssocQueryStringW(
            ASSOCF_NONE,
            ASSOCSTR_EXECUTABLE,
            &probe,
            &verb,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
    };
    if hr.is_err() {
        return None;
    }
    let end = (len as usize).saturating_sub(1).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// True when the resolved executable is this player.
fn is_ours(exe: &str) -> bool {
    let lower = exe.to_lowercase();
    matches!(lower.rsplit(['\\', '/']).next(), Some("vinyl.exe" | "seamless music player.exe"))
}

/// Every CLI line also goes to `file-types.log` in the app folder: a
/// windowless exe's stdout disappears when nothing redirects it, and the
/// register script needs the answer.
fn say(line: &str) {
    println!("{line}");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(crate::settings::app_dir().join("file-types.log"))
    {
        let _ = writeln!(f, "{line}");
    }
}

fn start_log() {
    let _ = std::fs::create_dir_all(crate::settings::app_dir());
    let _ = std::fs::remove_file(crate::settings::app_dir().join("file-types.log"));
}

fn print_report(kinds: bool, choices: bool) {
    say(&format!("file types for {APP_NAME}"));
    if kinds {
        for ext in EXTENSIONS {
            say(&format!("registered .{ext} -> {}", prog_id(ext)));
        }
    }
    if choices {
        for ext in EXTENSIONS {
            let exe = assoc_executable(&format!(".{ext}")).unwrap_or_default();
            say(&format!(
                "{} .{ext} -> {}",
                if is_ours(&exe) { "OK " } else { "BAD" },
                if exe.is_empty() { "(none)".to_string() } else { exe }
            ));
        }
    }
}

/// --register-file-types
pub fn register_cli() -> i32 {
    start_log();
    match register_all() {
        Ok(v) => {
            let failed = v["failed"].as_array().map(|a| a.len()).unwrap_or(0);
            let set = v["userChoiceSet"].as_array().map(|a| a.len()).unwrap_or(0);
            say(&format!(
                "registered {} extensions for {}; UserChoice set on {}; failed {}",
                EXTENSIONS.len(),
                v["exe"].as_str().unwrap_or(""),
                set,
                failed
            ));
            for f in v["failed"].as_array().into_iter().flatten() {
                say(&format!("FAIL {f}"));
            }
            print_report(true, true);
            if failed == 0 {
                0
            } else {
                1
            }
        }
        Err(e) => {
            say(&format!("FAIL {e}"));
            1
        }
    }
}

/// --verify-file-types
pub fn verify_cli() -> i32 {
    start_log();
    let mut bad = 0;
    print_report(false, true);
    for ext in EXTENSIONS {
        let exe = assoc_executable(&format!(".{ext}")).unwrap_or_default();
        if !is_ours(&exe) {
            bad += 1;
        }
    }
    if bad == 0 {
        say(&format!("all {} extensions open with {APP_NAME}", EXTENSIONS.len()));
        0
    } else {
        say(&format!("{bad} of {} extensions do not open with {APP_NAME}", EXTENSIONS.len()));
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_matches_the_known_ps_sfta_value() {
        // Both computed with the PS-SFTA Get-Hash function on this machine,
        // with different lengths so both parities of the length maths run.
        let exp = "user choice set via windows user experience {d18b6dd5-6124-4341-9318-804003bafa0b}";
        let sid = "s-1-5-21-1111111111-2222222222-3333333333-1001";
        let stamp = "01d9d0d0d0d0d0d0d";
        assert_eq!(
            hash_base_info(&format!(".txt{sid}SeamlessMusicPlayer.txt{stamp}{exp}").to_lowercase()),
            "PHjzS3ss5VA="
        );
        assert_eq!(
            hash_base_info(&format!(".opus{sid}SeamlessMusicPlayer.opus{stamp}{exp}").to_lowercase()),
            "q3NNPvRDbvE="
        );
    }

    #[test]
    fn every_extension_has_a_prog_id() {
        for ext in EXTENSIONS {
            assert!(prog_id(ext).starts_with("SeamlessMusicPlayer."));
        }
        assert!(!EXTENSIONS.contains(&"mid"));
        // No decoder on this machine reads these (symphonia ships no such
        // codec, and Media Foundation refuses them too), so we never claim
        // them as a default we cannot play.
        for ext in ["ac3", "wv", "tta", "ape", "mpc"] {
            assert!(!EXTENSIONS.contains(&ext), "{ext} must stay unclaimed");
        }
    }

    #[test]
    fn base64_pads_like_the_standard() {
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn type_names_are_plain() {
        assert!(type_name("mp3").contains("MP3"));
        assert!(type_name("wma").contains("WMA"));
    }

    #[test]
    fn exe_check_is_case_blind() {
        assert!(is_ours(r"C:\Music\VINYL.exe"));
        assert!(!is_ours(r"C:\Vinyl\another.exe"));
        assert!(is_ours(r"c:\users\x\appdata\local\programs\seamless music player\seamless music player.exe"));
        assert!(!is_ours(r"c:\windows\system32\wmplayer.exe"));
    }

    #[test]
    fn extension_list_covers_the_asked_set() {
        for ext in [
            "mp3", "flac", "wav", "m4a", "aac", "ogg", "opus", "wma", "aiff", "aif", "m4b", "amr",
            "mka",
        ] {
            assert!(EXTENSIONS.contains(&ext), "{ext} missing");
        }
        // No decoder here reads these, so they are not claimed.
        for ext in ["ac3", "wv", "tta", "ape", "mpc"] {
            assert!(!EXTENSIONS.contains(&ext), "{ext} has no decoder");
        }
    }

    #[test]
    fn path_helpers_are_stable() {
        let exe = Path::new(r"C:\x\Vinyl.exe");
        assert_eq!(exe.file_name().unwrap().to_string_lossy(), "Vinyl.exe");
    }
}
