use std::collections::HashMap;

use aetherdrop_infrastructure::KeyCombo;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
};

pub const HOTKEY_WHEEL_ID: i32 = 1;
pub const HOTKEY_SCREEN_TEXT_ID: i32 = 2;
pub const HOTKEY_INPUT_LOCK_ID: i32 = 3;
pub const HOTKEY_PASTE_AS_FILE_ID: i32 = 4;

/// Manages Win32 `RegisterHotKey` registrations bound to the hidden `MessageWindow`.
pub struct GlobalHotkeyManager {
    hwnd: HWND,
    registered: HashMap<i32, KeyCombo>,
}

impl GlobalHotkeyManager {
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            registered: HashMap::new(),
        }
    }

    pub fn register(&mut self, id: i32, combo_str: &str) -> Result<(), String> {
        self.unregister(id);
        let combo = KeyCombo::parse(combo_str)
            .ok_or_else(|| format!("Invalid shortcut: {combo_str}"))?;
        if combo.mouse.is_some() {
            // Mouse shortcuts are handled via WH_MOUSE_LL rather than RegisterHotKey.
            self.registered.insert(id, combo);
            return Ok(());
        }
        unsafe {
            RegisterHotKey(
                self.hwnd,
                id,
                HOT_KEY_MODIFIERS(combo.win32_modifiers()),
                combo.vk,
            )
            .map_err(|e| format!("Could not register {combo_str}: {e}"))?;
        }
        self.registered.insert(id, combo);
        Ok(())
    }

    pub fn unregister(&mut self, id: i32) {
        if let Some(combo) = self.registered.remove(&id) {
            if combo.mouse.is_none() {
                unsafe {
                    let _ = UnregisterHotKey(self.hwnd, id);
                }
            }
        }
    }

    pub fn unregister_all(&mut self) {
        let ids: Vec<i32> = self.registered.keys().copied().collect();
        for id in ids {
            self.unregister(id);
        }
    }
}

impl Drop for GlobalHotkeyManager {
    fn drop(&mut self) {
        self.unregister_all();
    }
}
