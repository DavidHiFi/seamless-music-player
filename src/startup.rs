//! "Start with Windows": one value under the user's Run key that starts the
//! player hidden in the tray. The value used to be named "Seamless Music
//! Player". It is now "Vinyl", and an existing entry is moved across so the
//! switch stays on.

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ,
};

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("Vinyl");
const OLD_NAME: PCWSTR = w!("Seamless Music Player");

fn exists(name: PCWSTR) -> bool {
    let mut n = 0u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, name, RRF_RT_REG_SZ, None, None, Some(&mut n)).is_ok() }
}

fn read_value(name: PCWSTR) -> Option<Vec<u8>> {
    let mut n = 0u32;
    unsafe {
        if RegGetValueW(HKEY_CURRENT_USER, RUN, name, RRF_RT_REG_SZ, None, None, Some(&mut n)).is_err() || n == 0 {
            return None;
        }
        let mut buf = vec![0u8; n as usize];
        if RegGetValueW(
            HKEY_CURRENT_USER,
            RUN,
            name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
            Some(&mut n),
        )
        .is_err()
        {
            return None;
        }
        buf.truncate(n as usize);
        Some(buf)
    }
}

fn open_run() -> Option<HKEY> {
    let mut key = HKEY::default();
    let ok = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN, 0, KEY_SET_VALUE, &mut key).is_ok() };
    if ok { Some(key) } else { None }
}

fn delete_named(name: PCWSTR) {
    let Some(key) = open_run() else { return };
    unsafe {
        let _ = RegDeleteValueW(key, name);
        let _ = RegCloseKey(key);
    }
}

/// Move an existing "start with Windows" entry onto the new name. Safe to call
/// on every start: it does nothing once the old name is gone.
pub fn migrate() {
    if std::env::var_os("SMP_INSTANCE").is_some() || std::env::var_os("SMP_DATA_DIR").is_some() {
        return;
    }
    let legacy_path = read_value(NAME).is_some_and(|v| {
        let wide: Vec<_> = v.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        String::from_utf16_lossy(&wide).to_lowercase().contains("seamless music player.exe")
    });
    if legacy_path || (exists(OLD_NAME) && !exists(NAME)) {
        let _ = set(true);
    } else if exists(OLD_NAME) {
        delete_named(OLD_NAME);
    }
}

pub fn is_on() -> bool {
    exists(NAME) || exists(OLD_NAME)
}

pub fn set(on: bool) -> Result<(), String> {
    let Some(key) = open_run() else {
        return Err("the Run key could not be opened".into());
    };
    unsafe {
        let r = if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let cmd = HSTRING::from(format!("\"{}\" --hidden", exe.display()));
            let bytes = std::slice::from_raw_parts(cmd.as_ptr() as *const u8, (cmd.len() + 1) * 2);
            RegSetValueExW(key, NAME, 0, REG_SZ, Some(bytes)).ok().map_err(|e| e.to_string())
        } else {
            let e = RegDeleteValueW(key, NAME);
            if e.is_ok() || e.0 == 2 { Ok(()) } else { Err(format!("registry error {}", e.0)) }
        };
        if r.is_ok() {
            let _ = RegDeleteValueW(key, OLD_NAME);
        }
        let _ = RegCloseKey(key);
        r
    }
}
