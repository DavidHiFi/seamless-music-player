//! One copy of the app, and the hand-off of opened files to it. The running
//! copy listens on a named pipe; a second launch sends it the files it was
//! asked to open (Explorer's "Open with" starts one process per file) and
//! exits, so there is one player, one queue and one window.
//!
//! SMP_INSTANCE renames the mutex, the show event and the pipe, so a test
//! copy can run beside the real app without touching it.

use std::path::PathBuf;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::Storage::FileSystem::{ReadFile, PIPE_ACCESS_INBOUND};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};

/// The name suffix: "Smp" for the real app, anything else for a test copy.
fn suffix() -> String {
    std::env::var("SMP_INSTANCE").unwrap_or_else(|_| "Smp".into())
}

pub fn mutex_name() -> HSTRING {
    HSTRING::from(format!("Local\\{}.App", suffix()))
}

pub fn show_event_name() -> HSTRING {
    HSTRING::from(format!("Local\\{}.Show", suffix()))
}

fn pipe_name() -> HSTRING {
    HSTRING::from(format!(r"\\.\pipe\{}.Open", suffix()))
}

/// Hand the files to the running copy. False when nothing is listening
/// (the app is not running, or it is an older build).
pub fn send_files(paths: &[PathBuf]) -> bool {
    use std::io::Write;
    let name = pipe_name();
    // A running copy of an older build never opens the pipe: do not hang on
    // it, just give up after a short wait and let the caller fall back.
    unsafe {
        if !WaitNamedPipeW(PCWSTR(name.as_ptr()), 8000).as_bool() {
            return false;
        }
    }
    let Ok(mut pipe) = std::fs::OpenOptions::new().write(true).open(name.to_string()) else {
        return false;
    };
    let mut body = String::new();
    for p in paths {
        body.push_str(&p.to_string_lossy());
        body.push('\n');
    }
    pipe.write_all(body.as_bytes()).is_ok()
}

/// Listen for opened file lists, forever, one connection at a time, and
/// hand each list to `on_files`. Every connection is a whole list, sent as
/// one path per line in UTF-8.
pub fn serve<F>(on_files: F)
where
    F: Fn(Vec<PathBuf>) + Send,
{
    let name = pipe_name();
    loop {
        unsafe {
            let pipe = CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_INBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                64 * 1024,
                64 * 1024,
                0,
                None,
            );
            if pipe.is_invalid() {
                return;
            }
            // Blocks until a launch connects.
            let _ = ConnectNamedPipe(pipe, None);
            let mut data: Vec<u8> = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let mut read = 0u32;
                if ReadFile(pipe, Some(&mut buf[..]), Some(&mut read as *mut u32), None).is_err() || read == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..read as usize]);
            }
            let _ = DisconnectNamedPipe(pipe);
            let _ = CloseHandle(pipe);
            let paths: Vec<PathBuf> = String::from_utf8_lossy(&data)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(PathBuf::from)
                .collect();
            if !paths.is_empty() {
                on_files(paths);
            }
        }
    }
}
