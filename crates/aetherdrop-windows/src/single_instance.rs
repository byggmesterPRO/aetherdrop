use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
    INFINITE,
};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

/// Ensures only one AetherDrop process runs per user session.
/// A second launch signals the running instance to surface its UI and exits.
pub struct SingleInstance {
    mutex: HANDLE,
    event: HANDLE,
    stop: Arc<AtomicBool>,
}

unsafe impl Send for SingleInstance {}
unsafe impl Sync for SingleInstance {}

impl SingleInstance {
    pub fn acquire<F>(on_activate: F) -> Option<Self>
    where
        F: Fn() + Send + 'static,
    {
        unsafe {
            let mutex = CreateMutexW(None, true, w!("AetherDrop.Running")).ok()?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, w!("AetherDrop.Activate")) {
                    let _ = SetEvent(ev);
                    let _ = CloseHandle(ev);
                }
                let _ = CloseHandle(mutex);
                return None;
            }

            let event = CreateEventW(None, false, false, w!("AetherDrop.Activate")).ok()?;
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let raw_event = event.0 as usize;

            thread::Builder::new()
                .name("aetherdrop-single-instance".into())
                .spawn(move || {
                    let ev = HANDLE(raw_event as *mut core::ffi::c_void);
                    while !stop_bg.load(Ordering::Relaxed) {
                        if WaitForSingleObject(ev, INFINITE) == WAIT_OBJECT_0 {
                            if stop_bg.load(Ordering::Relaxed) {
                                break;
                            }
                            on_activate();
                        }
                    }
                })
                .ok();

            Some(Self { mutex, event, stop })
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        unsafe {
            let _ = SetEvent(self.event);
            let _ = CloseHandle(self.event);
            let _ = CloseHandle(self.mutex);
        }
    }
}
