use crate::{PORT, api::Shared};
use anyhow::Result;
use std::{net::Ipv4Addr, ptr::null_mut};
use tray_icon::{Icon, TrayIconBuilder, menu::*};
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use winreg::{RegKey, enums::*};

pub fn message(text: &str) {
    let title: Vec<u16> = "AI Gateway\0".encode_utf16().collect();
    let body: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            null_mut(),
            body.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_SETFOREGROUND,
        );
    }
}
fn dark() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
        .unwrap_or(0)
        == 0
}
// Three monochrome faces of a portal. Supersample edges at tray sizes.
fn icon(dark: bool) -> Result<Icon> {
    let shades = if dark { [255, 211, 157] } else { [24, 71, 120] };
    let mut rgba = Vec::new();
    for y in 0..32 {
        for x in 0..32 {
            let (mut sum, mut n) = (0, 0);
            for j in 0..4 {
                for i in 0..4 {
                    let x = (x * 4 + i) as f32 / 4. - 15.875;
                    let y = (y * 4 + j) as f32 / 4. + 0.125;
                    let a = x.abs();
                    let top = 1.5 + a * 0.49;
                    if a > 14. || y < top || y > 30.5 - (14. - a) * 0.49 {
                        continue;
                    }
                    let face = if y < 15.2 - a * 0.49 {
                        0
                    } else if a < 5.8 {
                        continue;
                    } else if x < 0. {
                        1
                    } else {
                        2
                    };
                    sum += shades[face];
                    n += 1;
                }
            }
            let gray = (sum / n.max(1)) as u8;
            rgba.extend([gray, gray, gray, (255 * n / 16) as u8]);
        }
    }
    Ok(Icon::from_rgba(rgba, 32, 32)?)
}
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
fn autostart(change: bool) -> Result<bool> {
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN)?;
    let name = "AI Gateway";
    let enabled = key.get_value::<String, _>(name).is_ok();
    if change {
        if enabled {
            key.delete_value(name)?
        } else {
            key.set_value(name, &format!("\"{}\"", std::env::current_exe()?.display()))?
        }
    }
    Ok(enabled ^ change)
}
fn menu(s: &Shared, ip: Option<Ipv4Addr>) -> Result<Menu> {
    let m = Menu::new();
    let d = s.lock().unwrap();
    let (running, queued) = d.counts();
    let state = if d.paused { "Paused" } else { "Online" };
    m.append(&MenuItem::new(
        format!("{state}    ·    {running} running    ·    {queued} queued"),
        false,
        None,
    ))?;
    m.append(&MenuItem::new(
        format!("{}:{PORT}", ip.unwrap_or(Ipv4Addr::LOCALHOST)),
        false,
        None,
    ))?;
    m.append(&PredefinedMenuItem::separator())?;
    m.append(&MenuItem::with_id(
        "lan",
        "Copy LAN pairing code",
        !d.paused && ip.is_some(),
        None,
    ))?;
    m.append(&MenuItem::with_id(
        "local",
        "Copy local pairing code",
        !d.paused,
        None,
    ))?;
    let clients = Submenu::new("Paired applications", true);
    let mut rows =
        d.db.prepare("SELECT key,name,images,files FROM clients ORDER BY rowid")?;
    for row in rows.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, bool>(2)?,
            r.get::<_, bool>(3)?,
        ))
    })? {
        let (k, name, images, files) = row?;
        let app = Submenu::new(format!("{name}    ·    {}", &k[..6]), true);
        app.append(&CheckMenuItem::with_id(
            format!("images:{k}"),
            "Generate images",
            true,
            images,
            None,
        ))?;
        app.append(&CheckMenuItem::with_id(
            format!("files:{k}"),
            "Attach references",
            true,
            files,
            None,
        ))?;
        app.append(&MenuItem::with_id(
            format!("revoke:{k}"),
            "Revoke access",
            true,
            None,
        ))?;
        clients.append(&app)?;
    }
    if clients.items().is_empty() {
        clients.append(&MenuItem::new("No paired applications", false, None))?;
    }
    m.append(&clients)?;
    m.append(&PredefinedMenuItem::separator())?;
    m.append(&CheckMenuItem::with_id(
        "start",
        "Start at sign-in",
        true,
        autostart(false)?,
        None,
    ))?;
    m.append(&MenuItem::with_id(
        "pause",
        if d.paused {
            "Resume"
        } else {
            "Pause and cancel requests"
        },
        true,
        None,
    ))?;
    m.append(&MenuItem::with_id("exit", "Exit", true, None))?;
    Ok(m)
}
fn action(id: &str, s: &Shared, ip: Option<Ipv4Addr>, pin: &str) -> Result<()> {
    match id {
        "local" | "lan" => {
            let host = if id == "local" {
                Ipv4Addr::LOCALHOST
            } else {
                ip.unwrap()
            };
            let secret = s.lock().unwrap().issue();
            arboard::Clipboard::new()?.set_text(format!("https://{host}:{PORT}#{pin}#{secret}"))?;
        }
        "pause" => s.lock().unwrap().pause(),
        "start" => {
            autostart(true)?;
        }
        _ => {
            if let Some((op, key)) = id.split_once(':') {
                let mut d = s.lock().unwrap();
                match op {
                    "revoke" => d.revoke(key)?,
                    "images" => {
                        d.db.execute("UPDATE clients SET images=NOT images WHERE key=?", [key])?;
                    }
                    "files" => {
                        d.db.execute("UPDATE clients SET files=NOT files WHERE key=?", [key])?;
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
pub fn run(s: Shared, ip: Option<Ipv4Addr>, pin: &str) -> Result<()> {
    let mut theme = dark();
    let tray = TrayIconBuilder::new()
        .with_tooltip("AI Gateway")
        .with_icon(icon(theme)?)
        .with_menu(Box::new(menu(&s, ip)?))
        .build()?;
    let mut previous = None;
    unsafe {
        let mut msg = std::mem::zeroed();
        SetTimer(null_mut(), 0, 500, None);
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                let id = event.id.0.as_str();
                if id == "exit" {
                    return Ok(());
                }
                if let Err(e) = action(id, &s, ip, pin) {
                    message(&e.to_string());
                }
                previous = None;
            }
            if msg.message == WM_TIMER || previous.is_none() {
                let now = {
                    let d = s.lock().unwrap();
                    (d.counts(), d.db.total_changes(), d.paused)
                };
                if previous != Some(now) {
                    tray.set_menu(Some(Box::new(menu(&s, ip)?)));
                    previous = Some(now);
                }
                if theme != dark() {
                    theme = !theme;
                    tray.set_icon(Some(icon(theme)?))?;
                }
            }
        }
    }
    Ok(())
}
