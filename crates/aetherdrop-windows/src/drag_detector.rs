use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossbeam_channel::Sender;
use once_cell::sync::OnceCell;
use aetherdrop_infrastructure::TriggerKey;
use parking_lot::Mutex;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CAPITAL, VK_CONTROL, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClassNameW, GetMessageW, GetSystemMetrics, GetWindowThreadProcessId,
    PostThreadMessageW, TranslateMessage, EVENT_OBJECT_SHOW, EVENT_SYSTEM_CAPTURESTART, MSG,
    OBJID_WINDOW, SM_SWAPBUTTON, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_QUIT,
};

/// Events emitted by `DragSessionDetector` to the `InteractionController`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragEvent {
    /// User tapped the trigger key (Shift or Ctrl) while an active file drag is latched.
    TriggerPressed { source_is_explorer: bool },
    /// User pressed Escape while armed or while the wheel session is open.
    EscapePressed,
    /// User pressed Caps Lock while the wheel session is open.
    CapsLockPressed,
    /// User released the primary drag mouse button.
    DragButtonReleased,
}

struct SharedState {
    enabled: AtomicBool,
    armed: AtomicBool,
    session_open: AtomicBool,
    click_mode: AtomicBool,
    muted_until_release: AtomicBool,
    source_is_explorer: AtomicBool,
    work_only_in_explorer: AtomicBool,
    trigger_key: AtomicU8, // 0 = Shift, 1 = Ctrl
    tx: Mutex<Option<Sender<DragEvent>>>,
}

static SHARED: OnceCell<Arc<SharedState>> = OnceCell::new();

fn state() -> &'static Arc<SharedState> {
    SHARED.get_or_init(|| {
        Arc::new(SharedState {
            enabled: AtomicBool::new(true),
            armed: AtomicBool::new(false),
            session_open: AtomicBool::new(false),
            click_mode: AtomicBool::new(false),
            muted_until_release: AtomicBool::new(false),
            source_is_explorer: AtomicBool::new(true),
            work_only_in_explorer: AtomicBool::new(false),
            trigger_key: AtomicU8::new(0),
            tx: Mutex::new(None),
        })
    })
}

fn is_drag_button_down() -> bool {
    unsafe {
        let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        let drag_vk = if swapped {
            VK_RBUTTON.0
        } else {
            VK_LBUTTON.0
        } as i32;
        (GetAsyncKeyState(drag_vk) as u16 & 0x8000) != 0
    }
}

fn is_trigger_key_down(code: u8) -> bool {
    let trig_vk = if code == 1 {
        VK_CONTROL.0 as i32
    } else {
        VK_SHIFT.0 as i32
    };
    unsafe { (GetAsyncKeyState(trig_vk) as u16 & 0x8000) != 0 }
}

/// Detects active Windows drag sessions via out-of-context `SetWinEventHook`
/// (`SysDragImage` + `CLIPBRDWNDCLASS`) and polls Shift/Ctrl/Esc/mouse-release
/// at 60 Hz only while armed or open (0% CPU when idle).
pub struct DragSessionDetector {
    hook_thread_id: Arc<Mutex<Option<u32>>>,
    stop: Arc<AtomicBool>,
}

impl DragSessionDetector {
    pub fn start(tx: Sender<DragEvent>) -> Self {
        let s = state();
        *s.tx.lock() = Some(tx);

        let hook_thread_id = Arc::new(Mutex::new(None));
        let tid_ref = Arc::clone(&hook_thread_id);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_poll = Arc::clone(&stop);

        // WinEventHook message-pump thread
        thread::Builder::new()
            .name("aetherdrop-winevent".into())
            .spawn(move || unsafe {
                let tid = windows::Win32::System::Threading::GetCurrentThreadId();
                *tid_ref.lock() = Some(tid);

                let h1 = SetWinEventHook(
                    EVENT_OBJECT_SHOW,
                    EVENT_OBJECT_SHOW,
                    None,
                    Some(win_event_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                );
                let h2 = SetWinEventHook(
                    EVENT_SYSTEM_CAPTURESTART,
                    EVENT_SYSTEM_CAPTURESTART,
                    None,
                    Some(win_event_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                );

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                if !h1.is_invalid() {
                    let _ = UnhookWinEvent(h1);
                }
                if !h2.is_invalid() {
                    let _ = UnhookWinEvent(h2);
                }
            })
            .ok();

        // Trigger/Esc/Mouse-up poller (sleeps gently when idle, 15ms while armed/open)
        thread::Builder::new()
            .name("aetherdrop-drag-poll".into())
            .spawn(move || {
                let mut was_active = false;
                let mut prev_trigger = false;
                let mut prev_esc = false;
                let mut prev_caps = false;

                while !stop_poll.load(Ordering::Relaxed) {
                    let s = state();
                    let armed = s.armed.load(Ordering::Relaxed);
                    let open = s.session_open.load(Ordering::Relaxed);
                    let click_mode = s.click_mode.load(Ordering::Relaxed);

                    if !armed && !open {
                        was_active = false;
                        prev_trigger = false;
                        prev_esc = false;
                        prev_caps = false;
                        thread::sleep(Duration::from_millis(50));
                        continue;
                    }

                    let drag_down = is_drag_button_down();
                    let trig_down = is_trigger_key_down(s.trigger_key.load(Ordering::Relaxed));
                    let esc_down =
                        unsafe { (GetAsyncKeyState(VK_ESCAPE.0 as i32) as u16 & 0x8000) != 0 };
                    let caps_down =
                        unsafe { (GetAsyncKeyState(VK_CAPITAL.0 as i32) as u16 & 0x8000) != 0 };

                    // Snapshot baseline key states on the first active tick so holding Shift
                    // BEFORE starting a drag (e.g. Shift+click selection) never triggers the wheel.
                    if !was_active {
                        was_active = true;
                        prev_trigger = trig_down;
                        prev_esc = esc_down;
                        prev_caps = caps_down;
                        if !drag_down && armed && !open {
                            s.armed.store(false, Ordering::Relaxed);
                            s.muted_until_release.store(false, Ordering::Relaxed);
                        }
                        thread::sleep(Duration::from_millis(15));
                        continue;
                    }

                    // Always handle mouse button release FIRST so an ended drag can never fire a trigger
                    // or leave a drag-mode wheel stuck open.
                    if !drag_down {
                        let was_armed = s.armed.swap(false, Ordering::Relaxed);
                        s.muted_until_release.store(false, Ordering::Relaxed);
                        if was_armed || (open && !click_mode) {
                            emit(DragEvent::DragButtonReleased);
                        }
                    }

                    if esc_down && !prev_esc && open {
                        emit(DragEvent::EscapePressed);
                    }

                    if caps_down && !prev_caps && open {
                        emit(DragEvent::CapsLockPressed);
                    }

                    // Rising-edge trigger tap: requires either an already-open wheel (mode cycling)
                    // OR an actively latched drag with the drag mouse button physically held down.
                    let can_trigger = open
                        || (s.armed.load(Ordering::Relaxed)
                            && drag_down
                            && !s.muted_until_release.load(Ordering::Relaxed));
                    if trig_down && !prev_trigger && s.enabled.load(Ordering::Relaxed) && can_trigger
                    {
                        let is_exp = s.source_is_explorer.load(Ordering::Relaxed);
                        if open || !s.work_only_in_explorer.load(Ordering::Relaxed) || is_exp {
                            emit(DragEvent::TriggerPressed {
                                source_is_explorer: is_exp,
                            });
                        }
                    }

                    prev_trigger = trig_down;
                    prev_esc = esc_down;
                    prev_caps = caps_down;
                    thread::sleep(Duration::from_millis(15));
                }
            })
            .ok();

        Self {
            hook_thread_id,
            stop,
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        state().enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn set_trigger_key(&self, key: TriggerKey) {
        let code = match key {
            TriggerKey::Shift => 0,
            TriggerKey::Ctrl => 1,
        };
        state().trigger_key.store(code, Ordering::Relaxed);
    }

    pub fn set_work_only_in_explorer(&self, only_explorer: bool) {
        state()
            .work_only_in_explorer
            .store(only_explorer, Ordering::Relaxed);
    }

    pub fn set_session_open(&self, open: bool) {
        state().session_open.store(open, Ordering::Relaxed);
        if !open {
            state().click_mode.store(false, Ordering::Relaxed);
        }
    }

    pub fn set_session_state(&self, open: bool, click_mode: bool) {
        let s = state();
        s.session_open.store(open, Ordering::Relaxed);
        s.click_mode.store(open && click_mode, Ordering::Relaxed);
    }

    /// Arms an internal drag (used by Onboarding practice tile and Float shelf).
    pub fn arm_internal(&self) {
        let s = state();
        s.source_is_explorer.store(true, Ordering::Relaxed);
        s.muted_until_release.store(false, Ordering::Relaxed);
        s.armed.store(true, Ordering::Relaxed);
    }

    /// Mutes trigger detection for the remainder of the current drag (non-file drags).
    pub fn mute_until_release(&self) {
        state().muted_until_release.store(true, Ordering::Relaxed);
    }
}

impl Drop for DragSessionDetector {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(tid) = *self.hook_thread_id.lock() {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

fn emit(ev: DragEvent) {
    if let Some(ref tx) = *state().tx.lock() {
        let _ = tx.send(ev);
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    id_object: i32,
    id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    if hwnd.is_invalid() {
        return;
    }
    let s = state();
    if !s.enabled.load(Ordering::Relaxed) {
        return;
    }

    // Only arm if the primary drag mouse button is physically held down right now.
    if !is_drag_button_down() {
        return;
    }

    let class_name = class_name_of(hwnd);
    let is_drag_signal = (event == EVENT_OBJECT_SHOW
        && id_object == OBJID_WINDOW.0
        && id_child == 0
        && class_name.eq_ignore_ascii_case("SysDragImage"))
        || (event == EVENT_SYSTEM_CAPTURESTART
            && class_name.eq_ignore_ascii_case("CLIPBRDWNDCLASS"));

    if is_drag_signal {
        let is_explorer = process_name_of(hwnd)
            .map(|p| p.eq_ignore_ascii_case("explorer"))
            .unwrap_or(false);
        if s.work_only_in_explorer.load(Ordering::Relaxed) && !is_explorer {
            return;
        }
        if s.armed.load(Ordering::Relaxed) {
            if is_explorer {
                s.source_is_explorer.store(true, Ordering::Relaxed);
            }
        } else {
            s.source_is_explorer.store(is_explorer, Ordering::Relaxed);
            s.muted_until_release.store(false, Ordering::Relaxed);
            s.armed.store(true, Ordering::Relaxed);
        }
    }
}

pub(crate) fn class_name_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

pub(crate) fn process_name_of(hwnd: HWND) -> Option<String> {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return None;
    }
    unsafe {
        let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc_handle,
            PROCESS_NAME_WIN32,
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(proc_handle);
        if ok.is_err() || len == 0 {
            return None;
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        let stem = std::path::Path::new(&full)
            .file_stem()
            .and_then(|s| s.to_str())?
            .to_lowercase();
        Some(stem)
    }
}
