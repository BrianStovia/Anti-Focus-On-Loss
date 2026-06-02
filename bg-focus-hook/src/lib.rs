use std::ffi::c_void;
use std::mem::transmute;
use minhook::MinHook;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, EnumWindows, GetWindowThreadProcessId, IsWindowVisible,
    SetWindowLongPtrW, GWLP_WNDPROC, WNDPROC, WNDENUMPROC,
    WM_ACTIVATE, WM_ACTIVATEAPP, WM_KILLFOCUS, WM_NCACTIVATE, WA_ACTIVE, WA_INACTIVE,
};
use windows::core::{PCSTR, w};

// Type definitions for our hooked APIs
type GetForegroundWindowFn = unsafe extern "system" fn() -> HWND;
type SetCursorPosFn = unsafe extern "system" fn(i32, i32) -> BOOL;
type IsIconicFn = unsafe extern "system" fn(HWND) -> BOOL;

// Statics for storing original functions and subclassing state
static mut ORIGINAL_GET_FOREGROUND_WINDOW: Option<GetForegroundWindowFn> = None;
static mut ORIGINAL_SET_CURSOR_POS: Option<SetCursorPosFn> = None;
static mut ORIGINAL_IS_ICONIC: Option<IsIconicFn> = None;

static mut GAME_HWND: HWND = HWND(std::ptr::null_mut());
static mut OLD_WNDPROC: Option<WNDPROC> = None;

/// Helper function to write to Windows Debug Output (viewable with DebugView or visualizers)
fn debug_log(msg: &str) {
    let wide: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        windows::Win32::System::Diagnostics::Debug::OutputDebugStringW(windows::core::PCWSTR(wide.as_ptr()));
    }
}

// Window enumeration struct
struct EnumData {
    pid: u32,
    hwnd: HWND,
}

unsafe extern "system" fn enum_windows_callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let data = &mut *(lparam.0 as *mut EnumData);
    let mut process_id = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut process_id));
    if process_id == data.pid && IsWindowVisible(hwnd).as_bool() {
        data.hwnd = hwnd;
        return BOOL(0); // Stop enumeration
    }
    BOOL(1) // Continue enumeration
}

fn get_process_window() -> Option<HWND> {
    let pid = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
    let mut data = EnumData { pid, hwnd: HWND(std::ptr::null_mut()) };
    unsafe {
        let callback: WNDENUMPROC = Some(enum_windows_callback);
        let _ = EnumWindows(callback, LPARAM(&mut data as *mut EnumData as isize));
    }
    if data.hwnd.0.is_null() {
        None
    } else {
        Some(data.hwnd)
    }
}

// Detoured GetForegroundWindow: always reports that the game is focused
unsafe extern "system" fn hooked_get_foreground_window() -> HWND {
    if !GAME_HWND.0.is_null() {
        GAME_HWND
    } else if let Some(orig) = ORIGINAL_GET_FOREGROUND_WINDOW {
        orig()
    } else {
        HWND(std::ptr::null_mut())
    }
}

// Detoured SetCursorPos: blocks mouse snapping to center when running in the background
unsafe extern "system" fn hooked_set_cursor_pos(x: i32, y: i32) -> BOOL {
    if let Some(orig_gfw) = ORIGINAL_GET_FOREGROUND_WINDOW {
        let real_foreground = orig_gfw();
        if !GAME_HWND.0.is_null() && real_foreground == GAME_HWND {
            // Game is actually focused, permit mouse warping
            if let Some(orig_scp) = ORIGINAL_SET_CURSOR_POS {
                return orig_scp(x, y);
            }
        }
    }
    // Block warping when running in background, return success (TRUE) to game
    BOOL(1)
}

// Detoured IsIconic: prevents the game from realizing it is minimized
unsafe extern "system" fn hooked_is_iconic(hwnd: HWND) -> BOOL {
    if !GAME_HWND.0.is_null() && hwnd == GAME_HWND {
        BOOL(0) // Return false (not minimized)
    } else if let Some(orig) = ORIGINAL_IS_ICONIC {
        orig(hwnd)
    } else {
        BOOL(0)
    }
}

// Subclassed WndProc: catches deactivation window messages and alters/discards them
unsafe extern "system" fn subclassed_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ACTIVATE => {
            let active_state = wparam.0 & 0xFFFF;
            if active_state == WA_INACTIVE as usize {
                debug_log("[Anti-Pause DLL] Intercepted WM_ACTIVATE (deactivate) -> Faking active!");
                // Rewrite WA_INACTIVE to WA_ACTIVE (1)
                let new_wparam = WPARAM((wparam.0 & !0xFFFF) | WA_ACTIVE as usize);
                if let Some(old) = OLD_WNDPROC {
                    return CallWindowProcW(old, hwnd, msg, new_wparam, lparam);
                }
            }
        }
        WM_ACTIVATEAPP => {
            if wparam.0 == 0 { // 0 = False (deactivating)
                debug_log("[Anti-Pause DLL] Intercepted WM_ACTIVATEAPP (deactivate) -> Faking active!");
                // Rewrite to TRUE (1)
                if let Some(old) = OLD_WNDPROC {
                    return CallWindowProcW(old, hwnd, msg, WPARAM(1), lparam);
                }
            }
        }
        WM_NCACTIVATE => {
            if wparam.0 == 0 { // 0 = False (active status lost)
                debug_log("[Anti-Pause DLL] Intercepted WM_NCACTIVATE (unfocus) -> Faking active frame!");
                // Rewrite to TRUE (1) to keep title bar looking active
                if let Some(old) = OLD_WNDPROC {
                    return CallWindowProcW(old, hwnd, msg, WPARAM(1), lparam);
                }
            }
        }
        WM_KILLFOCUS => {
            debug_log("[Anti-Pause DLL] Intercepted WM_KILLFOCUS -> Discarding to retain focus!");
            // Simply consume the message and return success (0)
            return LRESULT(0);
        }
        _ => {}
    }

    if let Some(old) = OLD_WNDPROC {
        CallWindowProcW(old, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

// Background thread that sets up the hooks once the process is ready
unsafe extern "system" fn init_thread(_param: *mut c_void) -> u32 {
    debug_log("[Anti-Pause DLL] Hook thread spawned. Waiting for game window...");

    // Wait up to 5 seconds for the window to emerge
    let mut hwnd = HWND(std::ptr::null_mut());
    for _ in 0..25 {
        if let Some(h) = get_process_window() {
            hwnd = h;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    if hwnd.0.is_null() {
        debug_log("[Anti-Pause DLL] Error: Could not locate a valid game window!");
        return 1;
    }

    GAME_HWND = hwnd;
    debug_log(&format!("[Anti-Pause DLL] Found game window: {:?}", hwnd));

    // 1. Subclass the WndProc
    OLD_WNDPROC = Some(std::mem::transmute(SetWindowLongPtrW(
        hwnd,
        GWLP_WNDPROC,
        subclassed_wndproc as *const () as isize,
    )));
    debug_log("[Anti-Pause DLL] Window subclassed successfully!");

    // 2. Initialize MinHook detours
    let user32 = GetModuleHandleW(w!("user32.dll")).unwrap();

    // Hook GetForegroundWindow
    let gfw_addr = GetProcAddress(user32, PCSTR(b"GetForegroundWindow\0".as_ptr())).unwrap();
    let original_gfw = MinHook::create_hook(
        gfw_addr as *mut _,
        hooked_get_foreground_window as *mut _,
    ).unwrap();
    ORIGINAL_GET_FOREGROUND_WINDOW = Some(transmute::<*mut c_void, GetForegroundWindowFn>(original_gfw));

    // Hook SetCursorPos
    let scp_addr = GetProcAddress(user32, PCSTR(b"SetCursorPos\0".as_ptr())).unwrap();
    let original_scp = MinHook::create_hook(
        scp_addr as *mut _,
        hooked_set_cursor_pos as *mut _,
    ).unwrap();
    ORIGINAL_SET_CURSOR_POS = Some(transmute::<*mut c_void, SetCursorPosFn>(original_scp));

    // Hook IsIconic
    let ii_addr = GetProcAddress(user32, PCSTR(b"IsIconic\0".as_ptr())).unwrap();
    let original_ii = MinHook::create_hook(
        ii_addr as *mut _,
        hooked_is_iconic as *mut _,
    ).unwrap();
    ORIGINAL_IS_ICONIC = Some(transmute::<*mut c_void, IsIconicFn>(original_ii));

    // Enable all detours
    MinHook::enable_all_hooks().unwrap();
    debug_log("[Anti-Pause DLL] All Win32 API hooks successfully initialized and enabled!");

    0
}

#[no_mangle]
#[allow(non_snake_case)]
unsafe extern "system" fn DllMain(
    _hmodule: windows::Win32::Foundation::HINSTANCE,
    reason: u32,
    _reserved: *mut c_void,
) -> BOOL {
    if reason == DLL_PROCESS_ATTACH {
        let _ = windows::Win32::System::Threading::CreateThread(
            None,
            0,
            Some(init_thread),
            None,
            windows::Win32::System::Threading::THREAD_CREATION_FLAGS(0),
            None,
        );
    }
    BOOL(1)
}
