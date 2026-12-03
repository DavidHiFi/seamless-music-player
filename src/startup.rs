//! "Start with Windows": one value under the user's Run key that starts the
//! player hidden in the tray.

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_SZ,
};

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: PCWSTR = w!("Seamless Music Player");

pub fn is_on() -> bool {
    let mut n = 0u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, NAME, RRF_RT_REG_SZ, None, None, Some(&mut n)).is_ok() }
}

pub fn set(on: bool) -> Result<(), String> {
    let mut key = HKEY::default();
    unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, RUN, 0, KEY_SET_VALUE, &mut key)
            .ok()
            .map_err(|e| e.to_string())?;
        let r = if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let cmd = HSTRING::from(format!("\"{}\" --hidden", exe.display()));
            let bytes = std::slice::from_raw_parts(cmd.as_ptr() as *const u8, (cmd.len() + 1) * 2);
            RegSetValueExW(key, NAME, 0, REG_SZ, Some(bytes)).ok().map_err(|e| e.to_string())
        } else {
            let e = RegDeleteValueW(key, NAME);
            if e.is_ok() || e.0 == 2 { Ok(()) } else { Err(format!("registry error {}", e.0)) }
        };
        let _ = RegCloseKey(key);
        r
    }
}
