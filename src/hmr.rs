//! HMR из YetAnotherSSHClient и Бляма (scripts/LICENSE-Blyam) для GPUI 0.3.
mod compatibility;

use crate::ui::Studio;
use dioxus_devtools_types::DevserverMsg;
use futures::{StreamExt, channel::mpsc};
use gpui::{App, Bounds, Context, Pixels, WeakEntity, Window, WindowBounds, px};
use std::sync::atomic::{AtomicBool, Ordering};
use subsecond::{HotFn, JumpTable};
use tungstenite::Message;

static RESTART: AtomicBool = AtomicBool::new(false);

pub(super) fn restart_requested() -> bool {
    RESTART.load(Ordering::Relaxed)
}

#[cfg(windows)]
fn set_window_icon(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ptr::null;
    use windows_sys::Win32::{
        Foundation::HWND,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            WindowsAndMessaging::{
                ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_SHARED, LoadImageW, SM_CXICON, SM_CXSMICON,
                SM_CYICON, SM_CYSMICON, SendMessageW, WM_SETICON,
            },
        },
    };

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    let hwnd = handle.hwnd.get() as HWND;

    // dx 0.7.12 добавляет значок с ID 32512, а GPUI ищет ресурс с ID 1.
    // SAFETY: HWND получен от живого окна. LR_SHARED оставляет владение
    // загруженными из ресурсов EXE значками у Windows.
    unsafe {
        let module = GetModuleHandleW(null());
        let dpi = GetDpiForWindow(hwnd);
        for (kind, width, height) in [
            (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
            (ICON_BIG, SM_CXICON, SM_CYICON),
        ] {
            let icon = LoadImageW(
                module,
                32512usize as *const u16,
                IMAGE_ICON,
                GetSystemMetricsForDpi(width, dpi),
                GetSystemMetricsForDpi(height, dpi),
                LR_SHARED,
            );
            if !icon.is_null() {
                SendMessageW(hwnd, WM_SETICON, kind as usize, icon as isize);
            }
        }
    }
}

pub(super) fn render<T: 'static, R>(
    content: fn(&mut T, &mut Window, &mut Context<T>) -> R,
    view: &mut T,
    window: &mut Window,
    cx: &mut Context<T>,
) -> R {
    HotFn::current(content).call((view, window, cx))
}

const WINDOW_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/target/hmr-window.json");

pub(super) fn window_bounds(cx: &App) -> Option<WindowBounds> {
    let (bounds, maximized): (Bounds<Pixels>, bool) =
        serde_json::from_slice(&std::fs::read(WINDOW_FILE).ok()?).ok()?;
    if bounds.size.width < px(940.)
        || bounds.size.height < px(660.)
        || !cx
            .displays()
            .iter()
            .any(|d| d.bounds().contains(&bounds.center()))
    {
        return None;
    }
    Some(if maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    })
}

pub(super) fn save_window(window: &Window) {
    if window.is_fullscreen() || window.bounds().origin.y * window.scale_factor() < px(-30000.) {
        return;
    }
    let state = window.window_bounds();
    let data = (
        state.get_bounds(),
        matches!(state, WindowBounds::Maximized(_)),
    );
    if let Ok(bytes) = serde_json::to_vec(&data)
        && let Err(error) = std::fs::write(WINDOW_FILE, bytes)
    {
        eprintln!("[hmr] {error}");
    }
}

enum Event {
    SaveWindow,
    Patch(JumpTable),
    Restart(String),
}

pub(super) fn init(cx: &App, window: &Window, studio: WeakEntity<Studio>) {
    #[cfg(windows)]
    set_window_icon(window);
    let handle = window.window_handle();
    let save = move |cx: &mut App| {
        let _ = handle.update(cx, |_, w, _| save_window(w));
    };
    cx.on_app_quit(move |cx| {
        save(cx);
        std::future::ready(())
    })
    .detach();
    let Some(address) = dioxus_cli_config::devserver_raw_addr() else {
        eprintln!("[hmr] no dx server, hot reload disabled");
        return;
    };
    if !address.ip().is_loopback() {
        eprintln!("[hmr] refusing non-local dx server {address}");
        return;
    }
    let build = dioxus_cli_config::build_id();
    let pid = std::process::id();
    // Subsecond caches this address on first use. Resolve it on the UI thread.
    let anchor = subsecond::aslr_reference();
    let url = format!("ws://{address}/_dioxus?aslr_reference={anchor}&build_id={build}&pid={pid}");
    let (tx, mut rx) = mpsc::unbounded();
    // Sonovek has no Tokio runtime. Keep blocking WebSocket I/O and source
    // parsing off the GPUI thread, and load patches only from the foreground.
    std::thread::spawn(move || {
        if let Err(error) = receive(url, build, pid, &tx) {
            let _ = tx.unbounded_send(Event::Restart(format!("{error:#}")));
        }
    });
    cx.spawn(async move |cx| {
        while let Some(event) = rx.next().await {
            let stop = cx.update(|cx| {
                let reason = match event {
                    Event::SaveWindow => {
                        save(cx);
                        return false;
                    }
                    Event::Patch(table) => match apply(table, cx) {
                        Ok(()) => return false,
                        Err(error) => error.to_string(),
                    },
                    Event::Restart(reason) => reason,
                };
                if studio.upgrade().is_some_and(|s| s.read(cx).can_restart()) {
                    eprintln!("[hmr] full restart: {reason}");
                    RESTART.store(true, Ordering::Relaxed);
                    cx.quit();
                } else {
                    eprintln!("[hmr] {reason}. Завершите запись или обработку, сохраните работу и перезапустите HMR вручную.");
                }
                true
            });
            if stop {
                break;
            }
        }
    })
    .detach();
}

fn apply(table: JumpTable, cx: &mut App) -> gpui::Result<()> {
    let root = Studio::render_content as *const () as u64;
    let offset = (subsecond::aslr_reference() as u64)
        .checked_sub(table.aslr_reference)
        .ok_or_else(|| anyhow::anyhow!("invalid executable anchor"))?;
    anyhow::ensure!(
        table.map.contains_key(&root.wrapping_sub(offset)),
        "patch has no Studio render entry"
    );
    // SAFETY: local dx build targeted to this process and checked against
    // the base declarations. GPUI serializes foreground updates and rendering.
    unsafe { subsecond::apply_patch(table) }?;
    cx.refresh_windows();
    println!("[hmr] applied");
    Ok(())
}

fn targeted(msg: DevserverMsg, build: u64, pid: u32) -> Option<JumpTable> {
    match msg {
        DevserverMsg::HotReload(msg)
            if msg.for_build_id == Some(build) && msg.for_pid == Some(pid) =>
        {
            msg.jump_table
        }
        _ => None,
    }
}

fn receive(
    url: String,
    build: u64,
    pid: u32,
    tx: &mpsc::UnboundedSender<Event>,
) -> gpui::Result<()> {
    let (mut socket, _) = tungstenite::connect(url)?;
    println!("[hmr] connected pid={pid} build={build}");
    let sources = compatibility::snapshot()?;
    let mut pending = None;
    loop {
        let Message::Text(text) = socket.read()? else {
            continue;
        };
        match serde_json::from_str::<DevserverMsg>(&text)? {
            DevserverMsg::HotPatchStart => pending = Some(compatibility::snapshot()?),
            DevserverMsg::FullReloadFailed => {
                pending = None;
                eprintln!("[hmr] compilation failed, keeping current UI")
            }
            // dx может заменить процесс без вызова on_app_quit.
            DevserverMsg::FullReloadStart | DevserverMsg::FullReloadCommand => {
                if tx.unbounded_send(Event::SaveWindow).is_err() {
                    return Ok(());
                }
            }
            DevserverMsg::Shutdown => break,
            msg => {
                if let Some(table) = targeted(msg, build, pid) {
                    let candidate = match pending.take() {
                        Some(candidate) => candidate,
                        None => compatibility::snapshot()?,
                    };
                    compatibility::check(&sources, &candidate)?;
                    if tx.unbounded_send(Event::Patch(table)).is_err() {
                        return Ok(());
                    }
                }
            }
        }
    }
    Err(std::io::Error::other("dx websocket closed").into())
}

// dx 0.7.12 resolves undefined symbols against the EXE. Its x64 jump
// stub overwrites RAX (the size argument of __chkstk), and its absolute
// _tls_index points outside the DLL. Mark both as COFF common so dx
// skips them, then force the strong definitions from the MSVC CRT into
// every image. _alloca_probe is the CRT alias in the __chkstk object.
#[cfg(all(target_os = "windows", target_arch = "x86_64", target_env = "msvc"))]
core::arch::global_asm!(
    ".section .drectve,\"yn\"",
    ".ascii \" /include:_tls_used /include:_alloca_probe \"",
    ".comm _tls_index,4,2",
    ".comm __chkstk,1,0",
    ".text",
);
