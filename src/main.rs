#![cfg_attr(
    all(windows, not(all(debug_assertions, feature = "hot-reload"))),
    windows_subsystem = "windows"
)]

mod audio;
#[cfg(windows)]
mod com;
#[cfg(all(debug_assertions, feature = "hot-reload"))]
mod hmr;
mod import;
#[cfg(windows)]
mod mp3;
mod recording;
mod ui;
mod update;
mod wav;
use gpui::{prelude::*, *};

const LOGO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sonovek.png"));

gpui_kit_assets::icon_assets!(
    Icons,
    [
        ArrowLeft,
        ArrowRight,
        ArrowUpRight,
        AudioLines,
        ChevronLeft,
        ChevronRight,
        CircleAlert,
        Copy,
        Download,
        FilePlus,
        FolderOpen,
        FolderPlus,
        Info,
        LoaderCircle,
        Mic,
        Minus,
        MoveHorizontal,
        Pause,
        Play,
        Plus,
        Redo2,
        RefreshCw,
        Save,
        Scissors,
        Settings,
        SkipBack,
        SlidersHorizontal,
        Square,
        Trash,
        Undo2,
        Volume2,
        VolumeX,
        X,
    ]
);

fn main() {
    update::cleanup();
    gpui_platform::application()
        .with_assets(Icons)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(|cx| {
            cx.set_app_identity("com.sonovek.studio", "Sonovek");
            let bounds = WindowBounds::centered(None, size(px(1120.), px(750.)), cx);
            #[cfg(all(debug_assertions, feature = "hot-reload"))]
            let bounds = hmr::window_bounds(cx).unwrap_or(bounds);
            let opening = cx.open_window(
                WindowOptions {
                    window_bounds: Some(bounds),
                    window_min_size: Some(size(px(940.), px(660.))),
                    // Keep the playhead and recording meters smooth when focus moves elsewhere.
                    inactive_frame_interval: None,
                    app_owns_titlebar_drag: cfg!(target_os = "macos"),
                    #[cfg(target_os = "linux")]
                    icon: Some(image::load_from_memory(LOGO).unwrap().into_rgba8().into()),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Sonovek".into()),
                        appears_transparent: cfg!(any(windows, target_os = "macos")),
                        traffic_light_position: cfg!(target_os = "macos")
                            .then(|| point(px(16.), px(19.))),
                    }),
                    ..Default::default()
                },
                |window, cx| {
                    let studio = cx.new(|cx| ui::Studio::new(window, cx));
                    #[cfg(all(debug_assertions, feature = "hot-reload"))]
                    hmr::init(cx, window, studio.downgrade());
                    studio
                },
            );
            cx.spawn(async move |cx| {
                if let Err(error) = opening.await {
                    eprintln!("{error:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
    #[cfg(all(debug_assertions, feature = "hot-reload"))]
    if hmr::restart_requested() {
        std::process::exit(75);
    }
}
