//! Keys that work while another program is in front, because that is when most clips are made.

use std::sync::mpsc::{Receiver, channel};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, VK_F9, VK_F10,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetMessageW, MSG, PostThreadMessageW, WM_HOTKEY, WM_QUIT,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressed {
    Record,
    SaveLast,
}

/// What people have to press, in words.
pub const RECORD: &str = "Ctrl+Shift+F9";
pub const SAVE_LAST: &str = "Ctrl+Shift+F10";

pub struct Hotkeys {
    pressed: Receiver<Pressed>,
    thread: u32,
    handle: Option<JoinHandle<()>>,
}

impl Hotkeys {
    /// `wake` is called whenever one of the keys is pressed. A key that another program has already
    /// taken does nothing here.
    pub fn start(wake: impl Fn() + Send + 'static) -> Self {
        let ((press, pressed), (started, start)) = (channel(), channel());
        let handle = thread::spawn(move || unsafe {
            let keys = [(Pressed::Record, VK_F9), (Pressed::SaveLast, VK_F10)];
            for (id, (_, key)) in keys.iter().enumerate() {
                let with = MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT;
                let _ = RegisterHotKey(None, id as i32, with, u32::from(key.0));
            }
            let _ = started.send(GetCurrentThreadId());
            let mut message = MSG::default();
            // Windows takes the keys back when this thread ends.
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                if message.message == WM_HOTKEY
                    && let Some((what, _)) = keys.get(message.wParam.0)
                {
                    let _ = press.send(*what);
                    wake();
                }
            }
        });
        Self { pressed, thread: start.recv().unwrap_or_default(), handle: Some(handle) }
    }

    /// The keys that were pressed since the last call.
    pub fn pressed(&self) -> Vec<Pressed> {
        self.pressed.try_iter().collect()
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        let sent = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let (Ok(()), Some(handle)) = (sent, self.handle.take()) {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn keys_are_passed_on_until_the_app_closes() {
        let (wake, woken) = channel();
        let hotkeys = Hotkeys::start(move || wake.send(()).unwrap());
        // What Windows sends when somebody presses the keys.
        for id in [1, 0, 7] {
            unsafe { PostThreadMessageW(hotkeys.thread, WM_HOTKEY, WPARAM(id), LPARAM(0)) }
                .unwrap();
        }
        for _ in 0..2 {
            woken.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        assert_eq!(hotkeys.pressed(), [Pressed::SaveLast, Pressed::Record]);
        assert_eq!(hotkeys.pressed(), []);
        drop(hotkeys);
        assert!(woken.recv_timeout(Duration::from_secs(5)).is_err());
    }
}
