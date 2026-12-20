use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMSBT_TRANSIENTWINDOW,
};
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

#[derive(Debug, Clone, Copy)]
pub struct SystemThemeInfo {
    pub is_dark: bool,
    pub high_contrast: bool,
    pub animations_enabled: bool,
    /// Windows accent color as `(r, g, b)` if available.
    pub accent_rgb: Option<(u8, u8, u8)>,
}

pub struct WindowsTheme;

impl WindowsTheme {
    pub fn query() -> SystemThemeInfo {
        SystemThemeInfo {
            is_dark: Self::is_apps_dark(),
            high_contrast: Self::is_high_contrast(),
            animations_enabled: Self::are_animations_enabled(),
            accent_rgb: Self::accent_color(),
        }
    }

    pub fn is_apps_dark() -> bool {
        let mut val: u32 = 1;
        let mut size = size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut val as *mut u32 as *mut core::ffi::c_void),
                Some(&mut size),
            )
        };
        if status.is_ok() {
            val == 0
        } else {
            false
        }
    }

    pub fn accent_color() -> Option<(u8, u8, u8)> {
        let mut abgr: u32 = 0;
        let mut size = size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\DWM"),
                w!("AccentColor"),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut abgr as *mut u32 as *mut core::ffi::c_void),
                Some(&mut size),
            )
        };
        if status.is_ok() && abgr != 0 {
            let r = (abgr & 0xFF) as u8;
            let g = ((abgr >> 8) & 0xFF) as u8;
            let b = ((abgr >> 16) & 0xFF) as u8;
            Some((r, g, b))
        } else {
            None
        }
    }

    pub fn is_high_contrast() -> bool {
        let mut hc = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                hc.cbSize,
                Some(&mut hc as *mut HIGHCONTRASTW as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        ok.is_ok() && (hc.dwFlags & HCF_HIGHCONTRASTON) != Default::default()
    }

    pub fn are_animations_enabled() -> bool {
        let mut enabled = BOOL(1);
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some(&mut enabled as *mut BOOL as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        ok.is_err() || enabled.as_bool()
    }

    /// Applies Windows 11 Acrylic backdrop + immersive dark mode to an ordinary window.
    pub fn apply_window_backdrop(hwnd: HWND, dark: bool, glass: bool) {
        unsafe {
            let dark_val = BOOL(if dark { 1 } else { 0 });
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_val as *const BOOL as *const core::ffi::c_void,
                size_of::<BOOL>() as u32,
            );
            if glass {
                let backdrop = DWMSBT_TRANSIENTWINDOW.0;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    &backdrop as *const i32 as *const core::ffi::c_void,
                    size_of::<i32>() as u32,
                );
                let margins = MARGINS {
                    cxLeftWidth: -1,
                    cxRightWidth: -1,
                    cyTopHeight: -1,
                    cyBottomHeight: -1,
                };
                let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
            }
        }
    }
}
