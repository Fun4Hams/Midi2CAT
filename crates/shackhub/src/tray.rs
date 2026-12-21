// SPDX-License-Identifier: GPL-3.0-or-later
//! Tray icon (menu bar on macOS) with "Open ShackHub" and "Quit".
//!
//! Windows and macOS need the tray's event loop on the main thread, so the
//! bridge runs on a thread of its own there. Linux uses the D-Bus tray
//! protocol, which runs beside the bridge; without a desktop (a Raspberry Pi
//! without a screen) there is no tray and the bridge runs as before.

use anyhow::Result;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// A 32×32 icon drawn here: three fader knobs on the accent colour.
fn icon() -> Icon {
    const N: u32 = 32;
    let mut rgba = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Rounded square, corner radius 7.
            let (dx, dy) = (
                (7.0 - fx).max(fx - 25.0).max(0.0),
                (7.0 - fy).max(fy - 25.0).max(0.0),
            );
            let inside = (dx * dx + dy * dy).sqrt() <= 7.0;
            // Three fader tracks with knobs at different heights.
            let track = [9.0f32, 16.0, 23.0]
                .iter()
                .any(|&tx| (fx - tx).abs() < 1.0 && (6.0..26.0).contains(&fy));
            let knob = [(9.0f32, 20.0f32), (16.0, 11.0), (23.0, 16.0)]
                .iter()
                .any(|&(kx, ky)| (fx - kx).abs() < 3.0 && (fy - ky).abs() < 2.0);
            let px = if !inside {
                [0, 0, 0, 0]
            } else if knob {
                [0xff, 0xff, 0xff, 0xff]
            } else if track {
                [0x1a, 0x12, 0x04, 0xff]
            } else {
                [0xf0, 0xa3, 0x30, 0xff]
            };
            rgba.extend_from_slice(&px);
        }
    }
    Icon::from_rgba(rgba, N, N).expect("icon size")
}

struct Items {
    menu: Menu,
    ids: Ids,
}

/// The menu entries' ids, which (unlike the menu) can go to another thread.
struct Ids {
    open: MenuId,
    quit: MenuId,
}

fn items(url: &Option<String>) -> Result<Items> {
    let menu = Menu::new();
    let open = MenuItem::new("Open ShackHub", url.is_some(), None);
    let quit = MenuItem::new("Quit ShackHub", true, None);
    menu.append_items(&[&open, &PredefinedMenuItem::separator(), &quit])?;
    Ok(Items {
        ids: Ids {
            open: open.id().clone(),
            quit: quit.id().clone(),
        },
        menu,
    })
}

fn build(menu: Menu) -> Result<TrayIcon> {
    Ok(TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("ShackHub: click to open, right-click for the menu")
        // A left click opens the web UI; macOS shows the menu as usual.
        .with_menu_on_left_click(cfg!(target_os = "macos"))
        .with_icon(icon())
        .build()?)
}

/// Handle one menu click.
fn on_click(id: &MenuId, ids: &Ids, url: &Option<String>) {
    if *id == ids.open {
        if let Some(u) = url {
            crate::default_profile::open_browser_now(u);
        }
    } else if *id == ids.quit {
        crate::runtime::request_quit();
    }
}

/// A left click on the icon opens the web UI (not on macOS, where a click
/// shows the menu).
fn on_icon(e: &TrayIconEvent, url: &Option<String>) {
    if let TrayIconEvent::Click {
        button: MouseButton::Left,
        button_state: MouseButtonState::Up,
        ..
    } = e
    {
        if let (false, Some(u)) = (cfg!(target_os = "macos"), url) {
            crate::default_profile::open_browser_now(u);
        }
    }
}

/// Run the bridge with a tray icon.
#[cfg(any(windows, target_os = "macos"))]
pub fn run(
    url: Option<String>,
    bridge: impl FnOnce() -> Result<()> + Send + 'static,
) -> Result<()> {
    use std::time::{Duration, Instant};
    use tao::event::{Event, StartCause};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};

    let mut handle = Some(std::thread::spawn(bridge));
    #[allow(unused_mut)]
    let mut event_loop = EventLoopBuilder::new().build();
    #[cfg(target_os = "macos")]
    {
        // A menu bar item only, no Dock icon.
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
    }
    let items = items(&url)?;
    let mut tray = None;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(200));
        if let Event::NewEvents(StartCause::Init) = event {
            // The tray needs the running event loop (macOS).
            match build(items.menu.clone()) {
                Ok(t) => tray = Some(t),
                Err(e) => eprintln!("no tray icon: {e}"),
            }
        }
        while let Ok(e) = MenuEvent::receiver().try_recv() {
            on_click(&e.id, &items.ids, &url);
        }
        while let Ok(e) = TrayIconEvent::receiver().try_recv() {
            on_icon(&e, &url);
        }
        if handle.as_ref().is_some_and(|h| h.is_finished()) {
            let r = handle.take().unwrap().join();
            tray.take();
            let code = match r {
                Ok(Ok(())) => 0,
                Ok(Err(e)) => {
                    eprintln!("Error: {e:#}");
                    1
                }
                Err(_) => 1,
            };
            std::process::exit(code);
        }
    })
}

/// Run the bridge with a tray icon.
#[cfg(target_os = "linux")]
pub fn run(
    url: Option<String>,
    bridge: impl FnOnce() -> Result<()> + Send + 'static,
) -> Result<()> {
    let Items { menu, ids } = items(&url)?;
    // Without a desktop session there is nothing to show it in.
    let tray = match build(menu) {
        Ok(t) => Some(t),
        Err(e) => {
            eprintln!("no tray icon ({e}); running without one");
            None
        }
    };
    if tray.is_some() {
        let u = url.clone();
        std::thread::spawn(move || {
            while let Ok(e) = TrayIconEvent::receiver().recv() {
                on_icon(&e, &u);
            }
        });
        std::thread::spawn(move || {
            while let Ok(e) = MenuEvent::receiver().recv() {
                on_click(&e.id, &ids, &url);
            }
        });
    }
    let r = bridge();
    drop(tray);
    r
}
