//! This app's own slider in the Windows volume mixer. Windows remembers one
//! per output, so a slider left low on one output makes the player quiet
//! there for good, even at 100% in its own window.

use windows::core::Interface;
use windows::Win32::Media::Audio::{
    eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, ISimpleAudioVolume,
    MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED};

/// Put this app's mixer slider at full on whichever output it plays to. A
/// mute is left alone: that is always a choice. Runs on its own short
/// thread, since asking every output can take a moment.
pub fn raise_to_full() {
    let _ = std::thread::Builder::new().name("app-volume".into()).spawn(|| {
        for wait in [0u64, 400, 1500] {
            std::thread::sleep(std::time::Duration::from_millis(wait));
            match unsafe { raise() } {
                // Windows can take a moment to list a stream that just opened.
                Ok(0) => continue,
                Ok(_) => return,
                Err(e) => {
                    eprintln!("windows app volume: {e}");
                    return;
                }
            }
        }
    });
}

/// Returns how many of this app's sliders Windows listed.
unsafe fn raise() -> windows::core::Result<usize> {
    let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
    let found = raise_sessions();
    if com {
        CoUninitialize();
    }
    found
}

unsafe fn raise_sessions() -> windows::core::Result<usize> {
    let me = std::process::id();
    let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let outputs = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
    let mut found = 0;
    for i in 0..outputs.GetCount()? {
        // One output that will not answer must not stop the others.
        let Ok(device) = outputs.Item(i) else { continue };
        let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
        let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
        for s in 0..sessions.GetCount().unwrap_or(0) {
            let Ok(control) = sessions.GetSession(s) else { continue };
            let Ok(owner) = control.cast::<IAudioSessionControl2>() else { continue };
            if owner.GetProcessId().unwrap_or(0) != me {
                continue;
            }
            found += 1;
            let Ok(volume) = control.cast::<ISimpleAudioVolume>() else { continue };
            if volume.GetMasterVolume().is_ok_and(|v| v < 0.999) {
                volume.SetMasterVolume(1.0, std::ptr::null())?;
            }
        }
    }
    Ok(found)
}
