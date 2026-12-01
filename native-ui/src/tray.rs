//! Resident tray helper. Runs without eframe so closing the UI releases its
//! fonts, textures and GL driver memory while the icon stays available.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::json;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};

use crate::gate;
use crate::service;
use crate::settings;

static SHOW: AtomicBool = AtomicBool::new(false);
static TOGGLE: AtomicBool = AtomicBool::new(false);
static QUIT: AtomicBool = AtomicBool::new(false);

struct Waker {
    tx: Mutex<Sender<()>>,
}

static WAKER: OnceLock<Waker> = OnceLock::new();

fn wake() {
    if let Some(waker) = WAKER.get() {
        if let Ok(tx) = waker.tx.lock() {
            let _ = tx.send(());
        }
    }
}

struct TrayMenu {
    icon: TrayIcon,
    status: MenuItem,
    toggle: MenuItem,
    key: String,
}

fn tray_icon() -> Icon {
    let (w, h, rgba) = super::app_icon();
    Icon::from_rgba(rgba, w, h).expect("valid tray icon")
}

fn build_menu() -> Option<TrayMenu> {
    let menu = Menu::new();
    let status = MenuItem::new("EasyTier · 正在读取后台服务", false, None);
    let toggle = MenuItem::new("启动当前网络", false, None);
    let show = MenuItem::new("显示主界面", true, None);
    let quit = MenuItem::new("退出", true, None);
    menu.append(&status).ok()?;
    menu.append(&PredefinedMenuItem::separator()).ok()?;
    menu.append(&toggle).ok()?;
    menu.append(&show).ok()?;
    menu.append(&PredefinedMenuItem::separator()).ok()?;
    menu.append(&quit).ok()?;

    let show_id = show.id().clone();
    let quit_id = quit.id().clone();
    let toggle_id = toggle.id().clone();
    let _ = MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == show_id {
            SHOW.store(true, Ordering::Relaxed);
        } else if event.id == quit_id {
            QUIT.store(true, Ordering::Relaxed);
        } else if event.id == toggle_id {
            TOGGLE.store(true, Ordering::Relaxed);
        }
        wake();
    })));

    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            SHOW.store(true, Ordering::Relaxed);
            wake();
        }
    }));

    let icon = TrayIconBuilder::new()
        .with_tooltip("EasyTier · 原生客户端")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_icon(tray_icon())
        .build()
        .ok()?;
    Some(TrayMenu {
        icon,
        status,
        toggle,
        key: String::new(),
    })
}

/// Entry point for `--tray` / `--minimized` / `--silent`.
pub fn run_helper(open_ui: bool) {
    if !gate::claim_tray() {
        return;
    }
    let (tx, rx) = channel();
    let _ = WAKER.set(Waker { tx: Mutex::new(tx) });
    let Some(mut menu) = build_menu() else {
        return;
    };
    if open_ui {
        gate::spawn_ui();
    }
    refresh(&mut menu);
    let mut last_refresh = Instant::now();
    loop {
        gate::pump_messages();
        if gate::tray_exit_requested() {
            // Update helper: leave the service (and running networks) alone.
            break;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        gate::pump_messages();
        let mut toggled = false;
        if SHOW.swap(false, Ordering::Relaxed) {
            if !gate::signal_show() {
                gate::spawn_ui();
            }
        }
        if TOGGLE.swap(false, Ordering::Relaxed) {
            toggle_current();
            toggled = true;
        }
        if QUIT.swap(false, Ordering::Relaxed) {
            quit();
            break;
        }
        if toggled || last_refresh.elapsed() >= Duration::from_secs(2) {
            refresh(&mut menu);
            last_refresh = Instant::now();
        }
    }
}

fn current_instance(instances: &[service::Instance]) -> Option<&service::Instance> {
    settings::read_active_id()
        .and_then(|id| instances.iter().find(|instance| instance.id == id))
        .or_else(|| instances.first())
}

fn refresh(menu: &mut TrayMenu) {
    let (status, tooltip, toggle_label, enabled) = match service::fetch_instances() {
        Ok(instances) => match current_instance(&instances) {
            Some(instance) => {
                let label = instance.status_label();
                (
                    format!("{} · {}", instance.name, label),
                    format!("EasyTier · {} · {}", instance.name, label),
                    if instance.running() {
                        "停止当前网络"
                    } else {
                        "启动当前网络"
                    },
                    true,
                )
            }
            None => (
                "EasyTier · 未选择网络".to_owned(),
                "EasyTier · 原生客户端".to_owned(),
                "启动当前网络",
                false,
            ),
        },
        Err(_) => (
            "EasyTier · 后台服务未运行".to_owned(),
            "EasyTier · 后台服务未运行".to_owned(),
            "启动当前网络",
            false,
        ),
    };
    let key = format!("{status}|{toggle_label}|{enabled}");
    if menu.key == key {
        return;
    }
    menu.key = key;
    let _ = menu.status.set_text(status);
    let _ = menu.toggle.set_text(toggle_label);
    menu.toggle.set_enabled(enabled);
    let _ = menu.icon.set_tooltip(Some(tooltip));
}

fn toggle_current() {
    let Ok(instances) = service::fetch_instances() else {
        return;
    };
    let Some(instance) = current_instance(&instances).cloned() else {
        return;
    };
    settings::write_active_id(&instance.id);
    let command = if instance.running() {
        "stop_instance"
    } else {
        "start_instance"
    };
    let _ = service::pipe_request(command, &json!({ "instance_id": instance.id }));
}

fn quit() {
    if gate::signal_quit() {
        // The UI may still wait on the unsaved-config prompt; only a committed
        // exit acknowledges, and only then may the shared service stop.
        if !gate::wait_quit_ack(3500) {
            return;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let _ = service::shutdown(Duration::from_millis(1500));
}