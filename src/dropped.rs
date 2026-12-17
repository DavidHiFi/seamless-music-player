//! Songs dragged in from Explorer. A page never learns where a dropped file
//! lives, so it hands the files to the web view, which tells us the paths.
//! wry's own drop handler is not used: it turns off dragging inside the page,
//! and the queue and playlists need that.

use crate::UserEvent;
use std::path::PathBuf;
use tao::event_loop::EventLoopProxy;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2File, ICoreWebView2WebMessageReceivedEventArgs, ICoreWebView2WebMessageReceivedEventArgs2,
};
use webview2_com::{take_pwstr, WebMessageReceivedEventHandler};
use webview2_core::{Interface, PWSTR};
use wry::WebViewExtWindows;

pub fn listen(webview: &wry::WebView, proxy: EventLoopProxy<UserEvent>) -> webview2_core::Result<()> {
    let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
        let paths = args.map(|a| paths_in(&a)).unwrap_or_default();
        if !paths.is_empty() {
            eprintln!("dropped: {} paths", paths.len());
            let _ = proxy.send_event(UserEvent::DroppedFiles(paths));
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe { webview.webview().add_WebMessageReceived(&handler, &mut token) }
}

/// The files sent along with a page message; none for an ordinary request.
fn paths_in(args: &ICoreWebView2WebMessageReceivedEventArgs) -> Vec<PathBuf> {
    let mut out = Vec::new();
    unsafe {
        let Ok(objects) = args.cast::<ICoreWebView2WebMessageReceivedEventArgs2>().and_then(|a| a.AdditionalObjects())
        else {
            return out;
        };
        let mut n = 0u32;
        let _ = objects.Count(&mut n);
        for i in 0..n {
            let Ok(file) = objects.GetValueAtIndex(i).and_then(|o| o.cast::<ICoreWebView2File>()) else { continue };
            let mut path = PWSTR::null();
            if file.Path(&mut path).is_ok() {
                let path = take_pwstr(path);
                if !path.is_empty() {
                    out.push(PathBuf::from(path));
                }
            }
        }
    }
    out
}
