// One set of commands for the native application menu and frameless window menu. The
// page can request a popup, never specify an item, a destination URL or an executable.
use crate::{MAIN, Shell, lock, show_main, updates};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::{AppHandle, Emitter, Manager, State};

const SETTINGS: &str = "app-settings";
const TRANSFER: &str = "app-transfer";
const UPDATES: &str = "app-updates";
const HELP: &str = "app-help";
const SHOW: &str = "app-show";
const QUIT: &str = "app-quit";

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Section {
    Desktop,
    Sync,
    Information,
    Updates,
}

fn section(id: &str) -> Option<Section> {
    match id {
        SETTINGS => Some(Section::Desktop),
        TRANSFER => Some(Section::Sync),
        HELP => Some(Section::Information),
        UPDATES => Some(Section::Updates),
        _ => None,
    }
}

// The chooser can be used before the first webview exists, e.g. after server-only login.
// Only the most recent navigation is relevant. The event itself carries no authority.
#[tauri::command]
pub fn take_menu_section(shell: State<'_, Shell>) -> Option<Section> {
    lock(&shell.menu_section).take()
}

fn pick(app: &AppHandle, id: &str) {
    if let Some(destination) = section(id) {
        *lock(&app.state::<Shell>().menu_section) = Some(destination);
        show_main(app);
        let _ = app.emit_to(MAIN, "menu-section", ());
        if matches!(destination, Section::Updates) {
            updates::check_if_idle(app);
        }
        return;
    }
    match id {
        SHOW => show_main(app),
        QUIT => crate::desktop::request_quit(app),
        _ => {}
    }
}

pub fn init(app: &AppHandle) -> tauri::Result<()> {
    let item = |id, text| MenuItem::with_id(app, id, text, true, None::<&str>);
    let settings = MenuItem::with_id(
        app,
        SETTINGS,
        "Desktop settings…",
        true,
        cfg!(target_os = "macos").then_some("CmdOrCtrl+Comma"),
    )?;
    let transfer = item(TRANSFER, "Import or export settings…")?;
    let updates = item(UPDATES, "Check for updates…")?;
    let help = item(HELP, "About and help")?;
    let separator = PredefinedMenuItem::separator(app)?;
    #[cfg(target_os = "macos")]
    {
        // Keep the system edit, services, hide, window and quit commands intact.
        let menu = Menu::default(app)?;
        let items = menu.items()?;
        if let Some(application) = items.first().and_then(|item| item.as_submenu()) {
            let show = item(SHOW, "Show window")?;
            application.insert_items(&[&show, &settings, &transfer, &updates, &separator], 2)?;
        }
        if let Some(help_menu) = items.last().and_then(|item| item.as_submenu()) {
            help_menu.append(&help)?;
        }
        app.set_menu(menu)?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        let quit = item(QUIT, "Quit")?;
        let menu = Menu::with_items(
            app,
            &[&settings, &transfer, &updates, &help, &separator, &quit],
        )?;
        // GTK presents the popup asynchronously. Keep it alive across invocations.
        app.manage(menu);
    }
    app.on_menu_event(|app, event| pick(app, event.id().as_ref()));
    Ok(())
}

#[cfg(not(target_os = "macos"))]
#[tauri::command]
pub fn app_menu(
    window: tauri::WebviewWindow,
    menu: State<'_, Menu<tauri::Wry>>,
    x: u32,
    y: u32,
) -> Result<(), &'static str> {
    if window.label() != MAIN
        || !window.is_focused().unwrap_or(false)
        || !window.is_visible().unwrap_or(false)
    {
        return Err("Focus the main window to open the menu.");
    }
    // Anchor to the title bar even when opened with the keyboard.
    let point = tauri::LogicalPosition::new(x.min(256) as f64, y.min(128) as f64);
    window
        .popup_menu_at(menu.inner(), point)
        .map_err(|_| "Couldn’t open the app menu.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_navigation_items_can_open_a_settings_page() {
        assert!(matches!(section(SETTINGS), Some(Section::Desktop)));
        assert!(matches!(section(TRANSFER), Some(Section::Sync)));
        assert!(matches!(section(HELP), Some(Section::Information)));
        assert!(matches!(section(UPDATES), Some(Section::Updates)));
        for id in [QUIT, SHOW, "tray-open", "https://example.com", ""] {
            assert!(section(id).is_none());
        }
    }
}
