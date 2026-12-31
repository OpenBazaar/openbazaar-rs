include!("../../../scripts/build_info.rs");

fn main() {
    build_info::emit();
    // The shop window loads http://127.0.0.1, which Tauri treats as a remote
    // origin. Remote pages can invoke a custom command only when it is listed
    // here (so allow-* permissions exist) and a capability grants that permission.
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
            "home_node_mode",
            "set_home_node_mode",
            "set_theme",
            "desktop_bitcoin",
            "set_desktop_network",
            "set_desktop_esplora",
            "restart_desktop_node",
            "update_status",
            "check_for_updates",
            "install_available_update",
            "cancel_update_download",
            "set_automatic_updates",
            "open_external_url",
        ])),
    )
    .expect("failed to run tauri-build");
}
