//! Session-local Windows objects shared by the UI and the tray helper.
//!
//! The UI owns a named mutex plus two auto-reset events; the helper signals
//! them instead of posting messages so eframe does not need a custom WndProc.

use std::ffi::c_void;
use std::process::Command;

const MUTEX_UI: &str = r"Local\EasyTierNativeUi";
const MUTEX_TRAY: &str = r"Local\EasyTierNativeTray";
const EVENT_SHOW: &str = r"Local\EasyTierNativeUiShow";
const EVENT_QUIT: &str = r"Local\EasyTierNativeUiQuit";

const ERROR_ALREADY_EXISTS: u32 = 183;
const EVENT_MODIFY_STATE: u32 = 0x0002;
const WAIT_OBJECT_0: u32 = 0;
const PM_REMOVE: u32 = 0x0001;

#[repr(C)]
#[allow(dead_code)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    w_param: usize,
    l_param: isize,
    time: u32,
    point: [i32; 2],
}

#[link(name = "user32")]
extern "system" {
    fn PeekMessageW(
        msg: *mut Msg,
        hwnd: *mut c_void,
        filter_min: u32,
        filter_max: u32,
        remove: u32,
    ) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attrs: *const c_void, initial_owner: i32, name: *const u16) -> *mut c_void;
    fn CreateEventW(
        attrs: *const c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> *mut c_void;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn SetEvent(handle: *mut c_void) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn GetLastError() -> u32;
}

fn wide(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

pub struct UiGate {
    _mutex: *mut c_void,
    show: *mut c_void,
    quit: *mut c_void,
}

impl UiGate {
    pub fn take_show(&self) -> bool {
        self.signalled(self.show)
    }

    pub fn take_quit(&self) -> bool {
        self.signalled(self.quit)
    }

    fn signalled(&self, handle: *mut c_void) -> bool {
        if handle.is_null() {
            return false;
        }
        unsafe { WaitForSingleObject(handle, 0) == WAIT_OBJECT_0 }
    }
}

/// Claims the single UI instance. Returns `None` when one is already running;
/// the running instance is asked to show itself before we bow out.
pub fn claim_ui() -> Option<UiGate> {
    let name = wide(MUTEX_UI);
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if exists {
        signal_show();
        if !mutex.is_null() {
            unsafe { CloseHandle(mutex) };
        }
        return None;
    }
    let show = unsafe {
        CreateEventW(std::ptr::null(), 0, 0, wide(EVENT_SHOW).as_ptr())
    };
    let quit = unsafe {
        CreateEventW(std::ptr::null(), 0, 0, wide(EVENT_QUIT).as_ptr())
    };
    Some(UiGate {
        _mutex: mutex,
        show,
        quit,
    })
}

pub fn signal_show() -> bool {
    signal(EVENT_SHOW)
}

pub fn signal_quit() -> bool {
    signal(EVENT_QUIT)
}

fn signal(name: &str) -> bool {
    let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, wide(name).as_ptr()) };
    if handle.is_null() {
        return false;
    }
    unsafe {
        SetEvent(handle);
        CloseHandle(handle);
    }
    true
}

/// Returns false when another tray helper already owns the icon.
pub fn claim_tray() -> bool {
    let name = wide(MUTEX_TRAY);
    let mutex = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if !mutex.is_null() {
            unsafe { CloseHandle(mutex) };
        }
        return false;
    }
    let _ = mutex;
    true
}

/// Drains this thread's Win32 queue. muda installs its menu hook on the thread
/// that created the menu and tray-icon delivers clicks through that queue, so
/// the helper's blocking loop must pump or the tray stops responding.
pub fn pump_messages() {
    let mut msg = Msg {
        hwnd: std::ptr::null_mut(),
        message: 0,
        w_param: 0,
        l_param: 0,
        time: 0,
        point: [0, 0],
    };
    while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

pub fn spawn_ui() {
    spawn(&[]);
}

pub fn spawn_tray_helper() {
    spawn(&["--tray"]);
}

fn spawn(args: &[&str]) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let _ = Command::new(&exe).args(args).spawn();
}