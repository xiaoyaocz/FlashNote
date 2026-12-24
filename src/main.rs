#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(non_snake_case)]

mod app;
mod commands;
mod csv_view;
mod elevate;
mod eval;
mod files;
mod find;
mod fluent;
mod fluent_icons;
mod i18n;
mod image_view;
mod markup;
mod material;
mod office;
mod pdf;
mod platform;
mod presentation;
mod preview;
mod reader;
mod remote;
mod residency;
mod services;
mod settings_tab;
mod shortcuts;
mod svg;
mod syntax;
mod system_color;
mod text;
mod tray;
#[cfg(test)]
mod ui_tests;
mod view;

use anyhow::Result as Fallible;
use app::Desk;
use gpui_kit::{component::TitleBar, *};
use platform::{Incoming, Launch};

fn main() -> std::process::ExitCode {
    if let Some(code) = elevate::maybe_run_from_args() {
        return code;
    }
    if let Err(err) = run() {
        let message = i18n::message(&format!("{err:#}"));
        eprintln!("{message}");
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(i18n::tr("FlashNote · 无法启动"))
            .set_description(message)
            .show();
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

// A panic inside a native callback can trigger a second panic at the FFI
// boundary. Preserve the first location without capturing user data.
#[cfg(not(test))]
fn install_panic_report(data: &std::path::Path) {
    use std::{
        sync::atomic::{AtomicBool, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };
    let path = data.join("last-panic.txt");
    let reported = AtomicBool::new(false);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(loc) = info.location()
            && !reported.swap(true, Ordering::Relaxed)
        {
            let time = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let file = loc.file().rsplit(['/', '\\']).next().unwrap_or("unknown");
            let _ = std::fs::write(
                &path,
                format!("{time} {file}:{}:{}\n", loc.line(), loc.column()),
            );
        }
        previous(info);
    }));
}

fn run() -> Fallible<()> {
    flash_windows::catalog::init_helper();
    // Check portable launches too, before claiming the IPC endpoint, creating
    // a data directory or initializing the graphics backend.
    anyhow::ensure!(
        flash_windows::supports_desktop(),
        flash_windows::DESKTOP_REQUIREMENT
    );
    let launch = Launch::parse()?;
    let silent_start = launch.is_silent_only();
    let (incoming, requests) = async_channel::unbounded();
    let Some(_owner) = platform::primary(&launch, incoming.clone())? else {
        return Ok(());
    };
    let (data, root) = platform::storage()?;
    #[cfg(not(test))]
    install_panic_report(&data);
    let settings = app::Settings::load(&data, root)?;
    flash_windows::catalog::set(&settings.locale);
    // The primary owns the data directory now. Start SQLite recovery, tab index
    // reads and grammar registration while GPUI sets up DirectWrite and D3D.
    // Neither the activation listener nor an empty editor can write a session
    // before this completes, even when the disk is slower than the graphics stack.
    let (prepared, startup) = async_channel::bounded(1);
    platform::schedule(move || {
        let result = settings.open_store(&data).map(|store| {
            let metadata = app::Session::read(&store);
            syntax::register();
            (settings, store, metadata)
        });
        let _ = prepared.try_send(result);
    });
    let failure = std::rc::Rc::new(std::cell::Cell::new(None));
    let failed = failure.clone();
    let app = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    app.run(move |cx| {
        gpui_kit::init(cx);
        let size = if launch.quick {
            size(px(580.), px(360.))
        } else {
            size(px(1110.), px(738.))
        };
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size, cx))),
            window_min_size: Some(gpui_kit::size(px(480.), px(300.))),
            // Desk::new chooses the native material after checking the HWND,
            // the user's contrast setting and the actual graphics backend.
            window_background: WindowBackgroundAppearance::Opaque,
            // On Windows the activation task submits the initial scene
            // before revealing the native window, even without a vsync.
            show: false,
            ..TitleBar::window_options()
        };
        let open = async move |cx: &mut AsyncApp| -> Fallible<()> {
            let (settings, store, metadata) = startup.recv().await??;
            let (handle, _desk) = cx
                .update(|cx| {
                    i18n::set(&settings.locale);
                    gpui_kit::open_window(options, cx, move |window, cx| {
                        let desk =
                            cx.new(|cx| Desk::new(store, settings, incoming, requests, window, cx));
                        let weak = desk.downgrade();
                        window.on_window_should_close(cx, move |window, cx| {
                            // Keep the HWND valid for pending AccessKit/UIA coordinate
                            // requests until GPUI shuts down its event loop. Returning
                            // true here would let WM_CLOSE destroy it immediately.
                            if weak
                                .update(cx, |this, cx| this.window_should_close(window, cx))
                                .unwrap_or(true)
                            {
                                cx.quit();
                            }
                            false
                        });
                        desk.update(cx, |desk, cx| {
                            desk.start(Incoming { launch, wait: None }, metadata, window, cx);
                            desk.init_tray_for_launch(silent_start, window, cx);
                            desk.init_hotkeys();
                        });
                        desk
                    })
                })
                .await?;
            if !silent_start {
                handle.update(cx, |_, w, _| w.activate_window())?;
            }
            Ok(())
        };
        cx.spawn(async move |cx| {
            if let Err(err) = open(cx).await {
                failed.set(Some(err));
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    failure.take().map_or(Ok(()), Err)
}
