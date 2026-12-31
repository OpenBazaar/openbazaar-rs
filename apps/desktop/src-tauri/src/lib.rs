/// Desktop shell. The shop screens live in the Expo web export, not here.
///
/// Opening the app starts its own `ob-node` on a loopback port it keeps across
/// launches, with `--local-shop` pointing at the bundled web export, then opens
/// the shop window on that loopback origin. The page is the node's local shop
/// (`ob-local-shop`), so it offers Continue on this computer instead of a pairing
/// code; the pairing token stays in this process. A menu-bar icon stays up with
/// the process: choosing Open shows this same shop window, Open in browser signs
/// a browser on this machine into that same shop, and Quit stops the node.
/// Closing the shop window hides it and leaves the node running. A second launch
/// focuses the first window.
///
/// `OB_DESKTOP_DATA_DIR=<absolute path>` runs a separate, disposable instance
/// instead: its own data folder and webview storage, its node's keys in a file
/// vault rather than the OS keychain, and no hand-off to an app already open.
mod build;
mod deep_link;
mod node;
mod tray;
mod updates;

use std::path::PathBuf;
use std::sync::Mutex;

use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

const MAIN_WINDOW: &str = "main";

struct NodeState(Mutex<Option<node::Sidecar>>);

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut builder = tauri::Builder::default();
    // Single-instance must register before deep-link so a second launch's
    // openbazaar:// URL is forwarded into this process.
    if separate_profile().is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            focus_main_window(app);
            if let Some(url) = deep_link::from_args(args) {
                deliver_deep_link(app, &url);
            }
        }));
    }
    let app = builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(NodeState(Mutex::new(None)))
        .invoke_handler(tauri::generate_handler![
            home_node_mode,
            set_home_node_mode,
            set_theme,
            desktop_bitcoin,
            set_desktop_network,
            set_desktop_esplora,
            restart_desktop_node,
            update_status,
            check_for_updates,
            install_available_update,
            cancel_update_download,
            set_automatic_updates,
            open_external_url
        ])
        .menu(build::menu)
        .on_menu_event(|app, event| {
            if event.id().as_ref() == build::CHECK_UPDATES {
                updates::check_now(app);
            }
        })
        .on_window_event(|window, event| {
            if window.label() == MAIN_WINDOW {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .setup(|app| {
            app.manage(updates::UpdaterState::for_app(app.handle()));
            tray::install(app.handle())?;
            updates::start_schedule(app.handle().clone());
            wire_deep_links(app)?;
            let handle = app.handle().clone();
            std::thread::spawn(move || start(handle));
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building OpenBazaar desktop");

    app.run(|app, event| match event {
        RunEvent::Exit => stop_node(app),
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => focus_main_window(app),
        // macOS `RunEvent::Opened` (custom URL schemes) is handled by
        // tauri-plugin-deep-link, which emits `deep-link://new-url` into
        // `on_open_url` above — no second deliver here.
        _ => {}
    });
}

/// Register `openbazaar://` (config + runtime on Linux/Windows) and route opens
/// into the shop webview on cold launch and while already running.
fn wire_deep_links(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri_plugin_deep_link::DeepLinkExt;

    // Linux/Windows: associate the scheme with this executable (dev + AppImage).
    // macOS registers schemes from tauri.conf.json into Info.plist at build time
    // (CFBundleURLTypes); runtime register() is unsupported there.
    #[cfg(any(target_os = "linux", windows))]
    {
        if let Err(err) = app.deep_link().register_all() {
            eprintln!("openbazaar-desktop: deep-link register_all: {err}");
        }
    }

    let handle = app.handle().clone();
    app.deep_link().on_open_url(move |event| {
        for url in event.urls() {
            let s = url.as_str().to_string();
            if deep_link::is_store_deep_link(&s) {
                deliver_deep_link(&handle, &s);
            }
        }
    });

    // Cold launch: prefer the plugin's current URL, else argv (dev / older OS paths).
    let cold = match app.deep_link().get_current() {
        Ok(Some(urls)) => urls
            .into_iter()
            .map(|url| url.to_string())
            .find(|url| deep_link::is_store_deep_link(url)),
        _ => None,
    }
    .or_else(|| deep_link::from_args(std::env::args()));
    if let Some(url) = cold {
        let handle = app.handle().clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            deliver_deep_link(&handle, &url);
        });
    }
    Ok(())
}

fn separate_profile() -> Option<PathBuf> {
    std::env::var_os("OB_DESKTOP_DATA_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
}

fn start(app: AppHandle) {
    let profile = separate_profile();
    let Some(shop) = shop_dir(&app) else {
        return fail(&app, "The shop files are missing from this app.".into());
    };
    let dir = match app_data_dir(&app) {
        Ok(dir) => dir,
        Err(message) => return fail(&app, message),
    };
    let on_keychain = || tell_keychain_wait(&app);
    let mut started = node::Sidecar::start(&dir, None, profile.is_some(), Some(&shop), &on_keychain);
    // No Secret Service (plain Qubes templates, minimal Linux): offer to keep
    // the vault key in a file in the data folder, remember the choice, and
    // start again. Only for this error; a missing keystore entry, for one,
    // would not be fixed by a new key file.
    if let Err(message) = &started {
        if message.contains(node::KEYSTORE_UNAVAILABLE)
            && !node::file_vault_chosen(&dir)
            && agree_to_file_vault(&app, message)
        {
            if let Err(err) = node::choose_file_vault(&dir) {
                return fail(&app, format!("Could not save the vault choice: {err}"));
            }
            started = node::Sidecar::start(&dir, None, profile.is_some(), Some(&shop), &on_keychain);
        }
    }
    let sidecar = match started {
        Ok(sidecar) => sidecar,
        Err(message) => {
            if try_again(&app, message) {
                return start(app);
            }
            return app.exit(1);
        }
    };
    let origin = sidecar.origin.clone();
    *app.state::<NodeState>().0.lock().unwrap() = Some(sidecar);
    tray::set_running(&app, true, Some(&origin));
    if let Err(err) = open_main_window(&app, &origin, profile.as_deref()) {
        fail(&app, format!("Could not open the shop window: {err}"));
    }
}

fn open_main_window(
    app: &AppHandle,
    origin: &str,
    profile: Option<&std::path::Path>,
) -> Result<(), String> {
    let url: tauri::Url = node::shop_page_url(origin)?
        .parse()
        .map_err(|_| "The shop address is not on this machine.".to_string())?;
    let mut window = WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::External(url));
    if let Some(dir) = profile {
        window = separate_storage(window, dir);
    }
    window
        .title("OpenBazaar")
        .inner_size(960.0, 720.0)
        .resizable(true)
        // Follow the OS until the shop page reports its preference via `set_theme`.
        .theme(None)
        .background_color(window_background(None))
        .initialization_script(format!(
            "window.__OB_NODE_ORIGIN__ = {origin:?}; {}",
            build::init_script()
        ))
        .build()
        .map_err(|err| err.to_string())?;
    Ok(())
}

fn window_background(theme: Option<tauri::Theme>) -> tauri::window::Color {
    match theme {
        Some(tauri::Theme::Light) => tauri::window::Color(0xf8, 0xfa, 0xfc, 0xff),
        _ => tauri::window::Color(0x0b, 0x17, 0x24, 0xff),
    }
}

/// Match the native title bar (and window background) to the shop's appearance.
/// `theme` is `"light"`, `"dark"`, or omitted/`null` for Automatic (follow the OS).
#[tauri::command]
fn set_theme(app: AppHandle, theme: Option<String>) -> Result<(), String> {
    let resolved = match theme.as_deref() {
        Some("light") => Some(tauri::Theme::Light),
        Some("dark") => Some(tauri::Theme::Dark),
        _ => None,
    };
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        return Ok(());
    };
    let _ = window.set_theme(resolved);
    let _ = window.set_background_color(Some(window_background(resolved)));
    Ok(())
}

#[tauri::command]
fn home_node_mode(app: AppHandle) -> Result<bool, String> {
    Ok(node::home_mode(&app_data_dir(&app)?))
}

/// Save the choice and restart the node on the same port, so the window keeps
/// its loopback origin. Remote access runs only while the app is open.
#[tauri::command]
fn set_home_node_mode(app: AppHandle, on: bool) -> Result<bool, String> {
    let dir = app_data_dir(&app)?;
    node::set_home_mode(&dir, on).map_err(|err| format!("Could not save the setting: {err}"))?;
    restart_node(&app)?;
    Ok(on)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct DesktopBitcoin {
    network: String,
    saved_network: String,
    env_override: bool,
    esplora: Option<String>,
}

fn desktop_bitcoin_state(app: &AppHandle) -> Result<DesktopBitcoin, String> {
    let dir = app_data_dir(app)?;
    Ok(DesktopBitcoin {
        network: node::resolve_network(&dir).to_string(),
        saved_network: node::saved_network(&dir).to_string(),
        env_override: node::env_network().is_some(),
        esplora: node::saved_esplora(&dir),
    })
}

/// Network and custom chain servers the desktop node will use on the next launch.
#[tauri::command]
fn desktop_bitcoin(app: AppHandle) -> Result<DesktopBitcoin, String> {
    desktop_bitcoin_state(&app)
}

/// Save the Bitcoin network and restart the node. Wallets stay in separate data folders.
#[tauri::command]
fn set_desktop_network(app: AppHandle, network: String) -> Result<DesktopBitcoin, String> {
    if node::env_network().is_some() {
        return Err("OB_NETWORK is set, so it chooses the network until you unset it.".into());
    }
    let dir = app_data_dir(&app)?;
    node::set_network(&dir, network.trim()).map_err(|err| format!("Could not save the network: {err}"))?;
    restart_node(&app)?;
    desktop_bitcoin_state(&app)
}

/// Save custom chain servers and restart the node. An empty value returns to compact filters.
#[tauri::command]
fn set_desktop_esplora(app: AppHandle, urls: String) -> Result<DesktopBitcoin, String> {
    let dir = app_data_dir(&app)?;
    node::set_esplora(&dir, &urls).map_err(|err| format!("Could not save the chain servers: {err}"))?;
    restart_node(&app)?;
    desktop_bitcoin_state(&app)
}

/// Restart the node on the same port. The node swaps in a restored wallet as
/// it starts (see ob-node's wallet_restore); the window then reloads.
#[tauri::command]
fn restart_desktop_node(app: AppHandle) -> Result<(), String> {
    restart_node(&app)
}

fn restart_node(app: &AppHandle) -> Result<(), String> {
    let dir = app_data_dir(app)?;
    let state = app.state::<NodeState>();
    let mut slot = state.0.lock().unwrap();
    let port = slot.as_ref().map(|sidecar| sidecar.port);
    tray::set_running(app, false, None);
    if let Some(mut old) = slot.take() {
        old.stop();
    }
    let shop = shop_dir(app).ok_or_else(|| "The shop files are missing from this app.".to_string())?;
    let on_keychain = || tell_keychain_wait(app);
    let started = node::Sidecar::start(&dir, port, separate_profile().is_some(), Some(&shop), &on_keychain)?;
    let origin = started.origin.clone();
    *slot = Some(started);
    tray::set_running(app, true, Some(&origin));
    Ok(())
}

/// The update's state, as the shop page draws it. See `updates`.
#[tauri::command]
fn update_status(app: AppHandle) -> updates::UpdateStatus {
    updates::snapshot(&app)
}

/// Start a check over Tor and return at once, already "checking".
#[tauri::command]
fn check_for_updates(app: AppHandle) -> updates::UpdateStatus {
    updates::start_check(&app)
}

/// Download and install the update the last check found.
#[tauri::command]
fn install_available_update(app: AppHandle) -> Result<updates::UpdateStatus, String> {
    updates::install_available(&app)
}

#[tauri::command]
fn cancel_update_download(app: AppHandle) -> updates::UpdateStatus {
    updates::cancel_download(&app)
}

#[tauri::command]
fn set_automatic_updates(app: AppHandle, enabled: bool) -> Result<updates::UpdateStatus, String> {
    updates::apply_automatic(&app, enabled)
}

/// Open an http(s) URL in the system browser. Required for non-custodial
/// on-ramps (Coinbase Onramp blocks WebViews). Rejects other schemes.
#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    let parsed: tauri::Url = trimmed
        .parse()
        .map_err(|_| "That is not a valid link.".to_string())?;
    match parsed.scheme() {
        "http" | "https" => {
            if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err("That link is not safe to open.".into());
            }
            node::open_url(trimmed)
        }
        _ => Err("Only http(s) links can be opened in the system browser.".into()),
    }
}

pub(crate) fn app_data_dir<R: tauri::Runtime>(app: &AppHandle<R>) -> Result<std::path::PathBuf, String> {
    if let Some(dir) = separate_profile() {
        return Ok(dir);
    }
    app.path()
        .app_data_dir()
        .map_err(|err| format!("Could not find the app data folder: {err}"))
}

/// Webview storage of its own, so a separate profile shares no saved cart or settings.
#[cfg(target_os = "macos")]
fn separate_storage<'a>(
    window: WebviewWindowBuilder<'a, tauri::Wry, AppHandle>,
    dir: &std::path::Path,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    use std::hash::{Hash, Hasher};
    let half = |salt: u8| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (salt, dir).hash(&mut hasher);
        hasher.finish().to_le_bytes()
    };
    let mut id = [0u8; 16];
    id[..8].copy_from_slice(&half(0));
    id[8..].copy_from_slice(&half(1));
    window.data_store_identifier(id)
}

#[cfg(not(target_os = "macos"))]
fn separate_storage<'a>(
    window: WebviewWindowBuilder<'a, tauri::Wry, AppHandle>,
    dir: &std::path::Path,
) -> WebviewWindowBuilder<'a, tauri::Wry, AppHandle> {
    window.data_directory(dir.join("webview"))
}

pub(crate) fn browser_session(app: &AppHandle) -> Option<(String, String)> {
    let state = app.state::<NodeState>();
    let guard = state.0.lock().ok()?;
    let node = guard.as_ref()?;
    Some((node.origin.clone(), node.token.clone()))
}

/// The node's built-in Tor proxy, while the node runs. Update checks go through it.
pub(crate) fn tor_proxy(app: &AppHandle) -> Option<String> {
    let state = app.state::<NodeState>();
    let guard = state.0.lock().ok()?;
    guard.as_ref()?.tor_proxy.clone()
}

fn shop_dir(app: &AppHandle) -> Option<PathBuf> {
    if let Ok(resources) = app.path().resource_dir() {
        let bundled = resources.join("shop");
        if bundled.join("index.html").is_file() {
            return Some(bundled);
        }
    }
    node::shop_directory()
}

pub(crate) fn focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Forward an `openbazaar://store/...` link into the shop webview.
fn deliver_deep_link(app: &AppHandle, url: &str) {
    focus_main_window(app);
    if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
        let script = deep_link::inject_script(url);
        let _ = window.eval(&script);
    }
}

pub(crate) fn stop_node(app: &AppHandle) {
    if let Some(mut sidecar) = app.state::<NodeState>().0.lock().unwrap().take() {
        sidecar.stop();
    }
}

/// The node could not reach an OS keyring. Ask, while quoting the node's own
/// error, whether to keep the vault key in a file in the app's data folder.
fn agree_to_file_vault(app: &AppHandle, message: &str) -> bool {
    app.dialog()
        .message(format!(
            "This system has no keyring service to hold the key that \
             encrypts the app's data, which is common on Qubes and minimal \
             Linux setups.\n\n{message}\n\nKeep the key in a file in the \
             app's data folder instead? The file is readable only by your \
             user, but anyone who can read your files can read it."
        ))
        .title("No OS keyring was found")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Keep the key in a file".into(),
            "Quit".into(),
        ))
        .blocking_show()
}

/// The node is blocked on a Keychain prompt. Say so in the menu bar and in a
/// notice that does not hold up startup; the node is not stopped meanwhile.
fn tell_keychain_wait(app: &AppHandle) {
    tray::set_status(app, node::KEYCHAIN_WAIT_MESSAGE);
    app.dialog()
        .message(node::KEYCHAIN_WAIT_MESSAGE)
        .title("OpenBazaar is starting")
        .kind(MessageDialogKind::Info)
        .show(|_| {});
}

/// The node could not start. Show why and offer to start it again.
fn try_again(app: &AppHandle, message: String) -> bool {
    stop_node(app);
    tray::set_running(app, false, None);
    app.dialog()
        .message(message)
        .title("OpenBazaar could not start")
        .kind(MessageDialogKind::Error)
        .buttons(MessageDialogButtons::OkCancelCustom("Try again".into(), "Quit".into()))
        .blocking_show()
}

fn fail(app: &AppHandle, message: String) {
    stop_node(app);
    tray::set_running(app, false, None);
    app.dialog()
        .message(message)
        .title("OpenBazaar could not start")
        .kind(MessageDialogKind::Error)
        .blocking_show();
    app.exit(1);
}
