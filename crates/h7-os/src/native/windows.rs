//! Windows: a notification-area balloon, which Windows 10 and 11 show as a toast, and the Win32
//! clipboard. Both need a window; a message-only window (no taskbar entry, never shown) is made
//! for each call. Notifications run on their own thread, which keeps the icon until the toast
//! has had time to show, then removes it.

use std::sync::mpsc::Sender;
use std::time::Duration;

use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, IDI_INFORMATION, LoadIconW,
};

use crate::{CLIPBOARD_MAX_BYTES, Notification, OsBackend, OsError};

/// `CF_UNICODETEXT` (WinUser.h). Defined here so that `Win32_System_Ole` is not needed.
const CF_UNICODETEXT: u32 = 13;
/// How long the icon stays for the toast to show; Windows keeps the toast in the Action Center.
const ICON_LIFETIME: Duration = Duration::from_secs(10);

pub(crate) struct WindowsOs;

/// A message-only window, destroyed on drop.
struct MessageWindow(HWND);

impl MessageWindow {
    fn new() -> Result<MessageWindow, OsError> {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        // SAFETY: a null name asks for this executable's module; the call has no other input.
        let module = unsafe { GetModuleHandleW(std::ptr::null()) };
        // SAFETY: `class` is a NUL-terminated UTF-16 string that outlives the call; "STATIC" is
        // a system class, so nothing needs registering; HWND_MESSAGE makes it message-only.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                std::ptr::null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                module,
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err(OsError::Failed(format!(
                "cannot create a window: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(MessageWindow(hwnd))
    }
}

impl Drop for MessageWindow {
    fn drop(&mut self) {
        // SAFETY: the window was created by this thread and is destroyed once.
        unsafe { DestroyWindow(self.0) };
    }
}

/// Copies `text` into a fixed-size UTF-16 field, NUL-terminated, cut to fit.
fn fill(field: &mut [u16], text: &str) {
    let Some(max) = field.len().checked_sub(1) else {
        return;
    };
    let mut n = 0;
    for unit in text.encode_utf16().take(max) {
        field[n] = unit;
        n += 1;
    }
    field[n] = 0;
}

/// A zeroed `NOTIFYICONDATAW` naming this window's icon 1.
fn icon_data(window: &MessageWindow) -> Result<NOTIFYICONDATAW, OsError> {
    // SAFETY: a plain C struct; all zeroes is its documented initial state.
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = u32::try_from(std::mem::size_of::<NOTIFYICONDATAW>())
        .map_err(|e| OsError::Failed(e.to_string()))?;
    data.hWnd = window.0;
    data.uID = 1;
    Ok(data)
}

/// Adds the notification-area icon with the balloon; Windows 10/11 show it as a toast.
fn add_icon(window: &MessageWindow, n: &Notification) -> Result<(), OsError> {
    let mut data = icon_data(window)?;
    data.uFlags = NIF_INFO | NIF_ICON | NIF_TIP;
    // SAFETY: a system icon, loaded with a null module.
    data.hIcon = unsafe { LoadIconW(std::ptr::null_mut(), IDI_INFORMATION) };
    data.dwInfoFlags = NIIF_INFO;
    fill(&mut data.szTip, "H7");
    fill(&mut data.szInfoTitle, &n.title);
    fill(
        &mut data.szInfo,
        if n.body.is_empty() { " " } else { &n.body },
    );
    // SAFETY: `data` is fully initialised and lives across the call.
    if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } == 0 {
        return Err(OsError::Failed("the shell refused the notification".into()));
    }
    Ok(())
}

/// Removes the icon `add_icon` added (the toast stays in the Action Center).
fn remove_icon(window: &MessageWindow) {
    if let Ok(data) = icon_data(window) {
        // SAFETY: `data` names the icon this window added; a failure only means it is gone.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
    }
}

/// Adds the icon and sends the result at once (what `notify` waits for), keeps the icon for
/// `ICON_LIFETIME`, then removes it.
fn balloon(n: Notification, tx: Sender<Result<(), OsError>>) {
    let window = match MessageWindow::new() {
        Ok(window) => window,
        Err(error) => {
            let _ = tx.send(Err(error));
            return;
        }
    };
    let added = add_icon(&window, &n);
    let shown = added.is_ok();
    let _ = tx.send(added);
    if shown {
        std::thread::sleep(ICON_LIFETIME);
        remove_icon(&window);
    }
}

/// The clipboard, open for one call; closed on drop. Retries: another program may hold it.
struct OpenedClipboard;

impl OpenedClipboard {
    fn open(owner: HWND) -> Result<OpenedClipboard, OsError> {
        for _ in 0..20 {
            // SAFETY: `owner` is a live window of this thread.
            if unsafe { OpenClipboard(owner) } != 0 {
                return Ok(OpenedClipboard);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(OsError::Failed(
            "another program holds the clipboard".into(),
        ))
    }
}

impl Drop for OpenedClipboard {
    fn drop(&mut self) {
        // SAFETY: this thread opened the clipboard.
        unsafe { CloseClipboard() };
    }
}

impl OsBackend for WindowsOs {
    fn notify(&self, n: &Notification) -> Result<(), OsError> {
        // The icon must outlive this call for the toast to show: its own thread keeps it.
        let n = n.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("h7-notify".into())
            .spawn(move || balloon(n, tx))
            .map_err(|e| OsError::Failed(format!("cannot start the notification thread: {e}")))?;
        rx.recv_timeout(Duration::from_secs(5)).unwrap_or_else(|_| {
            Err(OsError::Failed(
                "the notification thread did not answer".into(),
            ))
        })
    }

    fn clipboard_get(&self) -> Result<String, OsError> {
        let window = MessageWindow::new()?;
        let _open = OpenedClipboard::open(window.0)?;
        // SAFETY: the clipboard is open on this thread.
        if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) } == 0 {
            return Ok(String::new());
        }
        // SAFETY: as above; the handle belongs to the clipboard and is only read while open.
        let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
        if handle.is_null() {
            return Err(OsError::Failed("the clipboard has no text".into()));
        }
        // SAFETY: a global memory handle from the clipboard; locked for the read below.
        let (ptr, bytes) = unsafe { (GlobalLock(handle).cast::<u16>(), GlobalSize(handle)) };
        if ptr.is_null() {
            return Err(OsError::Failed("cannot read the clipboard".into()));
        }
        let units = bytes / 2;
        // SAFETY: `ptr` points to `units` u16s of the locked block.
        let slice = unsafe { std::slice::from_raw_parts(ptr, units) };
        // Every UTF-16 unit is at least one byte of UTF-8: a text longer than the limit in units
        // is refused before anything is decoded.
        let window = &slice[..units.min(CLIPBOARD_MAX_BYTES + 1)];
        let text = match window.iter().position(|u| *u == 0) {
            Some(end) => Some(String::from_utf16_lossy(&window[..end])),
            None if units <= CLIPBOARD_MAX_BYTES => Some(String::from_utf16_lossy(window)),
            None => None,
        };
        // SAFETY: locked above; `slice` is not used after this.
        unsafe { GlobalUnlock(handle) };
        match text {
            Some(text) if text.len() <= CLIPBOARD_MAX_BYTES => Ok(text),
            _ => Err(OsError::Failed(format!(
                "more than {CLIPBOARD_MAX_BYTES} bytes"
            ))),
        }
    }

    fn clipboard_set(&self, text: &str) -> Result<(), OsError> {
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        // The text is ready before the clipboard is emptied: a failure leaves it as it was.
        let block = TextBlock::new(&units)?;
        let window = MessageWindow::new()?;
        let _open = OpenedClipboard::open(window.0)?;
        // SAFETY: the clipboard is open on this thread with a window as owner.
        unsafe { EmptyClipboard() };
        // SAFETY: on success the clipboard owns the block; on failure it is still ours.
        if unsafe { SetClipboardData(CF_UNICODETEXT, block.0) }.is_null() {
            return Err(OsError::Failed("the clipboard refused the text".into()));
        }
        std::mem::forget(block); // the clipboard owns it now
        Ok(())
    }
}

/// A movable global block holding UTF-16 text; freed on drop unless given to the clipboard.
struct TextBlock(windows_sys::Win32::Foundation::HGLOBAL);

impl TextBlock {
    fn new(units: &[u16]) -> Result<TextBlock, OsError> {
        // SAFETY: a fresh movable block of the right size.
        let block = unsafe { GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(units)) };
        if block.is_null() {
            return Err(OsError::Failed("out of memory".into()));
        }
        let block = TextBlock(block);
        // SAFETY: the block is ours and large enough for `units`.
        let ptr = unsafe { GlobalLock(block.0) }.cast::<u16>();
        if ptr.is_null() {
            return Err(OsError::Failed("cannot write the clipboard".into()));
        }
        // SAFETY: `ptr` is the locked block, `units.len()` u16s long; unlocked right after.
        unsafe {
            std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
            GlobalUnlock(block.0);
        }
        Ok(block)
    }
}

impl Drop for TextBlock {
    fn drop(&mut self) {
        // SAFETY: the block was allocated here and not given to the clipboard.
        unsafe { GlobalFree(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_are_cut_and_terminated() {
        let mut field = [7u16; 4];
        fill(&mut field, "abcdef");
        assert_eq!(field, [97, 98, 99, 0]);
        fill(&mut field, "é");
        assert_eq!(field[..2], [0xe9, 0]);
        fill(&mut [], "x"); // an empty field is left alone
    }
}
