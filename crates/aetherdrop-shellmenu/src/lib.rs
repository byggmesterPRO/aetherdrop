//! Native Windows File Explorer context menu COM DLL (`IExplorerCommand`)
//! matching AetherDrop's `AetherDropShell.dll` (`CLSID {EF221BF9-D0CA-4698-95F2-5452942E7A5E}`).

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::Duration;

use windows::core::{implement, w, Error, GUID, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CLASS_E_CLASSNOTAVAILABLE, E_POINTER, S_FALSE, S_OK};
use windows::Win32::System::Com::{CoTaskMemAlloc, IBindCtx, IClassFactory, IClassFactory_Impl};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Shell::{
    IExplorerCommand, IExplorerCommand_Impl, IShellItemArray, ECS_ENABLED, ECS_HIDDEN,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SendMessageW, WM_COPYDATA};

/// CLSID `{EF221BF9-D0CA-4698-95F2-5452942E7A5E}` matching AetherDrop's registered Explorer command.
pub const CLSID_AETHERDROP_COMMAND: GUID = GUID::from_u128(0xEF221BF9_D0CA_4698_95F2_5452942E7A5E);
const COPYDATA_CONTEXT_MENU: usize = 0x0D0F;

static LOCK_COUNT: AtomicU32 = AtomicU32::new(0);

#[implement(IExplorerCommand)]
struct AetherDropCommand;

impl IExplorerCommand_Impl for AetherDropCommand_Impl {
    fn GetTitle(&self, _psiitemarray: Option<&IShellItemArray>) -> windows::core::Result<PWSTR> {
        alloc_co_str("AetherDrop")
    }

    fn GetIcon(&self, _psiitemarray: Option<&IShellItemArray>) -> windows::core::Result<PWSTR> {
        Err(Error::from(HRESULT(0x80004001u32 as i32))) // E_NOTIMPL
    }

    fn GetToolTip(&self, _psiitemarray: Option<&IShellItemArray>) -> windows::core::Result<PWSTR> {
        alloc_co_str("Convert, edit and act on selected files with AetherDrop")
    }

    fn GetCanonicalName(&self) -> windows::core::Result<GUID> {
        Ok(CLSID_AETHERDROP_COMMAND)
    }

    fn GetState(
        &self,
        _psiitemarray: Option<&IShellItemArray>,
        _foktobeslow: windows::Win32::Foundation::BOOL,
    ) -> windows::core::Result<u32> {
        if is_context_menu_enabled() {
            Ok(ECS_ENABLED.0 as u32)
        } else {
            Ok(ECS_HIDDEN.0 as u32)
        }
    }

    fn Invoke(
        &self,
        psiitemarray: Option<&IShellItemArray>,
        _pbc: Option<&IBindCtx>,
    ) -> windows::core::Result<()> {
        let Some(arr) = psiitemarray else {
            return Ok(());
        };
        let count = unsafe { arr.GetCount().unwrap_or(0) }.min(500);
        let mut paths = Vec::with_capacity(count as usize);
        for i in 0..count {
            if let Ok(item) = unsafe { arr.GetItemAt(i) } {
                if let Ok(pwstr) = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) } {
                    if let Ok(s) = unsafe { pwstr.to_string() } {
                        paths.push(s);
                    }
                    unsafe {
                        windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0 as *const c_void));
                    }
                }
            }
        }
        if !paths.is_empty() {
            thread::spawn(move || deliver_paths_to_app(paths));
        }
        Ok(())
    }

    fn GetFlags(&self) -> windows::core::Result<u32> {
        Ok(0)
    }

    fn EnumSubCommands(
        &self,
    ) -> windows::core::Result<windows::Win32::UI::Shell::IEnumExplorerCommand> {
        Err(Error::from(HRESULT(0x80004001u32 as i32)))
    }
}

#[implement(IClassFactory)]
struct CommandFactory;

impl IClassFactory_Impl for CommandFactory_Impl {
    fn CreateInstance(
        &self,
        punkouter: Option<&windows::core::IUnknown>,
        riid: *const GUID,
        ppvobject: *mut *mut c_void,
    ) -> windows::core::Result<()> {
        if punkouter.is_some() {
            return Err(Error::from(HRESULT(0x80040110u32 as i32))); // CLASS_E_NOAGGREGATION
        }
        if ppvobject.is_null() {
            return Err(Error::from(E_POINTER));
        }
        let cmd: IExplorerCommand = AetherDropCommand.into();
        unsafe { windows_core::Interface::query(&cmd, riid, ppvobject).ok() }
    }

    fn LockServer(&self, flock: windows::Win32::Foundation::BOOL) -> windows::core::Result<()> {
        if flock.as_bool() {
            LOCK_COUNT.fetch_add(1, Ordering::SeqCst);
        } else {
            LOCK_COUNT.fetch_sub(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    rclsid: *const GUID,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    if *rclsid != CLSID_AETHERDROP_COMMAND {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    let factory: IClassFactory = CommandFactory.into();
    windows_core::Interface::query(&factory, riid, ppv)
}

#[no_mangle]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    if LOCK_COUNT.load(Ordering::SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

fn is_context_menu_enabled() -> bool {
    let mut val: u32 = 1;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\AetherDrop"),
            w!("ContextMenu"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut val as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    status.is_err() || val != 0
}

fn deliver_paths_to_app(paths: Vec<String>) {
    let mut payload: Vec<u16> = Vec::new();
    for p in paths {
        payload.extend(p.encode_utf16());
        payload.push(0);
    }
    payload.push(0);

    for _ in 0..30 {
        let hwnd = unsafe { FindWindowW(PCWSTR::null(), w!("AetherDrop.MessageWindow")) };
        if let Ok(hwnd) = hwnd {
            if !hwnd.is_invalid() {
                let cds = COPYDATASTRUCT {
                    dwData: COPYDATA_CONTEXT_MENU,
                    cbData: (payload.len() * size_of::<u16>()) as u32,
                    lpData: payload.as_ptr() as *mut c_void,
                };
                unsafe {
                    let _ = SendMessageW(
                        hwnd,
                        WM_COPYDATA,
                        windows::Win32::Foundation::WPARAM(0),
                        windows::Win32::Foundation::LPARAM(&cds as *const COPYDATASTRUCT as isize),
                    );
                }
                return;
            }
        }
        thread::sleep(Duration::from_millis(250));
    }
}

fn alloc_co_str(text: &str) -> windows::core::Result<PWSTR> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * size_of::<u16>();
    unsafe {
        let ptr = CoTaskMemAlloc(bytes) as *mut u16;
        if ptr.is_null() {
            return Err(Error::from(HRESULT(0x8007000Eu32 as i32)));
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        Ok(PWSTR(ptr))
    }
}
