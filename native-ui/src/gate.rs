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
const EVENT_QUIT_ACK: &str = r"Local\EasyTierNativeUiQuitAck";
const EVENT_TRAY_EXIT: &str = r"Local\EasyTierNativeTrayExit";

const ERROR_ALREADY_EXISTS: u32 = 183;
const EVENT_MODIFY_STATE: u32 = 0x0002;
const SYNCHRONIZE: u32 = 0x0010_0000;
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
    fn SetProcessDpiAwarenessContext(value: isize) -> i32;
}

const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;

/// The tray helper never starts winit, so nothing else declares DPI awareness
/// for the process; without this, Windows bitmap-stretches its native menu on
/// scaled displays (e.g. 125%) and the text looks blurry.
pub fn enable_dpi_awareness() {
    let _ = unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
    };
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
    quit_ack: *mut c_void,
}

impl UiGate {
    pub fn take_show(&self) -> bool {
        self.signalled(self.show)
    }

    pub fn take_quit(&self) -> bool {
        self.signalled(self.quit)
    }

    /// Tells the tray helper that the UI really is about to exit (a quit
    /// request can still be cancelled by the unsaved-config prompt).
    pub fn ack_quit(&self) {
        if !self.quit_ack.is_null() {
            unsafe {
                SetEvent(self.quit_ack);
            }
        }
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
    let quit_ack = unsafe {
        CreateEventW(std::ptr::null(), 0, 0, wide(EVENT_QUIT_ACK).as_ptr())
    };
    Some(UiGate {
        _mutex: mutex,
        show,
        quit,
        quit_ack,
    })
}

/// The auto-reset quit event wakes exactly one waiter, so the apply-update
/// helper signals the tray through this separate event as well.
pub fn signal_tray_exit() -> bool {
    signal(EVENT_TRAY_EXIT)
}

pub fn tray_exit_requested() -> bool {
    wait_event(EVENT_TRAY_EXIT, 0)
}

/// The UI sets this right before it actually closes; a cancelled quit leaves
/// it unset so the tray helper keeps the service running.
pub fn wait_quit_ack(millis: u32) -> bool {
    wait_event(EVENT_QUIT_ACK, millis)
}

fn wait_event(name: &str, millis: u32) -> bool {
    let handle = unsafe { OpenEventW(SYNCHRONIZE, 0, wide(name).as_ptr()) };
    if handle.is_null() {
        return false;
    }
    let hit = unsafe { WaitForSingleObject(handle, millis) == WAIT_OBJECT_0 };
    unsafe {
        CloseHandle(handle);
    }
    hit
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
    // The tray-exit event must exist for the whole helper lifetime; the handle
    // is intentionally leaked so the last process teardown destroys it.
    let _ = unsafe { CreateEventW(std::ptr::null(), 0, 0, wide(EVENT_TRAY_EXIT).as_ptr()) };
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