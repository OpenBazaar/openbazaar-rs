include!("../../../scripts/build_info.rs");

fn main() {
    build_info::emit();
    // The shop page loads from the loopback node as a remote origin
    // (`http://127.0.0.1:*`). Tauri 2 only exposes custom commands to remote
    // pages when they are listed in the app ACL manifest and granted by a
    // capability that includes `remote.urls`.
    let attributes = tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "home_node_mode",
            "set_home_node_mode",
            "set_theme",
            "desktop_bitcoin",
            "set_desktop_network",
            "set_desktop_esplora",
            "update_status",
            "check_for_updates",
            "install_available_update",
            "cancel_update_download",
            "set_automatic_updates",
            "open_external_url",
        ]),
    );
    tauri_build::try_build(attributes).expect("failed to run tauri-build");
}
