//! Keys that work while another program is in front, because that is when most clips are made.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_APP, WM_HOTKEY, WM_QUIT,
};

use crate::keys::{Action, Shortcut};

type Wanted = Vec<(Action, Shortcut)>;

pub struct Hotkeys {
    /// What was last asked for.
    keys: Wanted,
    wanted: Sender<Wanted>,
    pressed: Receiver<Action>,
    /// The ones that another program has already taken.
    taken: Arc<Mutex<Vec<Action>>>,
    thread: u32,
    handle: Option<JoinHandle<()>>,
}

impl Hotkeys {
    /// `wake` is called whenever one of the keys is pressed, and when it is known which work.
    pub fn start(wake: impl Fn() + Send + 'static) -> Self {
        let ((press, pressed), (started, start)) = (channel(), channel());
        let (wanted, wishes) = channel::<Wanted>();
        let taken = Arc::<Mutex<Vec<Action>>>::default();
        let not_free = taken.clone();
        let handle = thread::spawn(move || unsafe {
            let mut message = MSG::default();
            // Gives this thread the place where Windows leaves its messages.
            let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
            let _ = started.send(GetCurrentThreadId());
            let mut keys = Wanted::new();
            // Windows takes the keys back when this thread ends.
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                if message.message == WM_HOTKEY
                    && let Some((action, _)) = keys.get(message.wParam.0)
                {
                    let _ = press.send(*action);
                    wake();
                } else if message.message == WM_APP
                    && let Some(new) = wishes.try_iter().last()
                {
                    for id in 0..keys.len() {
                        let _ = UnregisterHotKey(None, id as i32);
                    }
                    keys = new;
                    let failed = keys.iter().enumerate().filter(|(id, (_, key))| !take(*id, *key));
                    *not_free.lock().unwrap() = failed.map(|(_, (action, _))| *action).collect();
                    wake();
                }
            }
        });
        let thread = start.recv().unwrap_or_default();
        Self { keys: Wanted::new(), wanted, pressed, taken, thread, handle: Some(handle) }
    }

    /// Switches to these keys, unless they are the ones there are already.
    pub fn use_keys(&mut self, keys: Wanted) {
        if self.keys != keys {
            self.keys.clone_from(&keys);
            let _ = self.wanted.send(keys);
            unsafe {
                let _ = PostThreadMessageW(self.thread, WM_APP, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// The keys that were pressed since the last call.
    pub fn pressed(&self) -> Vec<Action> {
        self.pressed.try_iter().collect()
    }

    /// Whether another program has this key, so that it does nothing here.
    pub fn is_taken(&self, action: Action) -> bool {
        self.taken.lock().unwrap().contains(&action)
    }
}

/// Asks Windows for a key. Returns whether this app has it now.
fn take(id: usize, shortcut: Shortcut) -> bool {
    let Some(key) = shortcut.windows_key() else { return false };
    let mut with = MOD_NOREPEAT;
    for (held, name) in
        [(shortcut.ctrl, MOD_CONTROL), (shortcut.shift, MOD_SHIFT), (shortcut.alt, MOD_ALT)]
    {
        if held {
            with |= name;
        }
    }
    unsafe { RegisterHotKey(None, id as i32, with, key).is_ok() }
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

    use eframe::egui::Key;

    use super::*;

    #[test]
    fn keys_are_passed_on_until_the_app_closes() {
        let (wake, woken) = channel();
        let mut hotkeys = Hotkeys::start(move || wake.send(()).unwrap());
        let wait = || woken.recv_timeout(Duration::from_secs(5)).unwrap();
        // Keys that no keyboard has any more, so that this cannot disturb anyone.
        let key = |key, alt| Shortcut { key, ctrl: true, shift: true, alt };
        let two = vec![(Action::Record, key(Key::F23, true)), (Action::Mute, key(Key::F24, true))];
        hotkeys.use_keys(two.clone());
        wait();
        assert!(!hotkeys.is_taken(Action::Record) && !hotkeys.is_taken(Action::Mute));
        // The same again changes nothing.
        hotkeys.use_keys(two);
        assert!(woken.recv_timeout(Duration::from_millis(100)).is_err());

        // What Windows sends when somebody presses the keys.
        for id in [1, 0, 7] {
            unsafe { PostThreadMessageW(hotkeys.thread, WM_HOTKEY, WPARAM(id), LPARAM(0)) }
                .unwrap();
        }
        wait();
        wait();
        assert_eq!(hotkeys.pressed(), [Action::Mute, Action::Record]);
        assert_eq!(hotkeys.pressed(), []);

        // Another program with the same key comes too late, until this one gives it back.
        let (told, tell) = channel();
        let mut other = Hotkeys::start(move || told.send(()).unwrap());
        let tell = || tell.recv_timeout(Duration::from_secs(5)).unwrap();
        other.use_keys(vec![(Action::Mute, key(Key::F24, true))]);
        tell();
        assert!(other.is_taken(Action::Mute));
        hotkeys.use_keys(Vec::new());
        wait();
        other.use_keys(Vec::new());
        tell();
        other.use_keys(vec![(Action::Mute, key(Key::F24, true))]);
        tell();
        assert!(!other.is_taken(Action::Mute));

        drop(hotkeys);
        assert!(woken.recv_timeout(Duration::from_secs(5)).is_err());
    }
}
