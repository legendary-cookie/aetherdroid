//! Native Windows 11 Desktop Window Manager (DWM) integration via zero-extra-dependency FFI.
//! Applies authentic Windows 11 rounded outer corners (`DWMWCP_ROUND`), OS drop shadow,
//! immersive dark-mode chrome synchronization, and subtle theme-matched 1px window border
//! across both the main Device Manager window and every independent Emulator OS window.

use egui::Color32;

#[cfg(windows)]
pub fn apply_windows11_chrome(dark_mode: bool, border_color: Color32) {
    use std::ffi::c_void;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWCP_ROUND: u32 = 2;

    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(
            enum_func: unsafe extern "system" fn(isize, isize) -> i32,
            lparam: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, process_id: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: isize) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcessId() -> u32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attribute: u32,
            pv_attribute: *const c_void,
            cb_attribute: u32,
        ) -> i32;
    }

    struct Ctx {
        pid: u32,
        dark: u32,
        corner: u32,
        colorref: u32,
    }

    unsafe extern "system" fn callback(hwnd: isize, lparam: isize) -> i32 {
        let ctx = &*(lparam as *const Ctx);
        let mut win_pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut win_pid);
        if win_pid == ctx.pid && IsWindowVisible(hwnd) != 0 {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&ctx.dark as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&ctx.corner as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&ctx.colorref as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            );
        }
        1
    }

    // COLORREF is 0x00BBGGRR
    let colorref = (border_color.r() as u32)
        | ((border_color.g() as u32) << 8)
        | ((border_color.b() as u32) << 16);

    unsafe {
        let ctx = Ctx {
            pid: GetCurrentProcessId(),
            dark: u32::from(dark_mode),
            corner: DWMWCP_ROUND,
            colorref,
        };
        let _ = EnumWindows(callback, (&ctx as *const Ctx) as isize);
    }
}

#[cfg(not(windows))]
pub fn apply_windows11_chrome(_dark_mode: bool, _border_color: Color32) {}
