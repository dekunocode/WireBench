use std::ffi::c_void;
use std::num::NonZeroIsize;
use std::os::windows::ffi::OsStrExt;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, Win32WindowHandle, WindowHandle, WindowsDisplayHandle,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    MB_ICONERROR, MB_OK, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, MessageBoxW,
};
use windows::core::PCWSTR;

#[derive(Clone, Copy)]
pub struct HwndHandle(pub usize);

impl HwndHandle {
    pub fn as_hwnd(self) -> HWND {
        HWND(self.0 as *mut c_void)
    }
}

impl HasWindowHandle for HwndHandle {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let Some(hwnd) = NonZeroIsize::new(self.0 as isize) else {
            return Err(HandleError::Unavailable);
        };
        let handle = Win32WindowHandle::new(hwnd);
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
    }
}

impl HasDisplayHandle for HwndHandle {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(unsafe {
            DisplayHandle::borrow_raw(RawDisplayHandle::Windows(WindowsDisplayHandle::new()))
        })
    }
}

pub fn extract_hwnd(window: &gpui::Window) -> Option<HwndHandle> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(HwndHandle(win32.hwnd.get() as usize)),
        _ => None,
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn run_message_box(
    parent: Option<HwndHandle>,
    title: String,
    message: String,
    flags: MESSAGEBOX_STYLE,
) -> MESSAGEBOX_RESULT {
    let title_w = to_wide_null(&title);
    let body_w = to_wide_null(&message);
    unsafe {
        MessageBoxW(
            parent.map(|h| h.as_hwnd()),
            PCWSTR(body_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            flags,
        )
    }
}

/// Shows an error dialog off the GPUI UI thread to avoid RefCell re-entrancy (0xc0000409).
#[allow(dead_code)]
pub fn show_error_dialog_async(
    parent: Option<HwndHandle>,
    title: impl Into<String>,
    message: impl Into<String>,
) -> async_channel::Receiver<()> {
    let title = title.into();
    let message = message.into();
    let (tx, rx) = async_channel::bounded(1);
    let _ = std::thread::Builder::new()
        .name("win32-message-box".into())
        .spawn(move || {
            run_message_box(parent, title, message, MB_OK | MB_ICONERROR);
            let _ = tx.send_blocking(());
        });
    rx
}
