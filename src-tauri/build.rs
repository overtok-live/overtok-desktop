fn main() {
    // Light sync's Core Audio process tap (cpal's loopback) needs macOS 14.2, the app runs from 11:
    // weak links leave the missing functions null on older Macs, where capture.rs never calls
    // them, instead of dyld refusing to open the app.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-weak_framework,CoreAudio");
    }
    // The commands the dashboard may call, as permissions the capabilities grant by name.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "app_info",
            "begin_sign_in",
            "open_external",
            "set_live",
            "set_drawing",
            "update_state",
            "install_update",
            "get_autostart",
            "set_autostart",
            "obs_open",
            "obs_send",
            "obs_close",
            "obs_settings",
            "sound_window",
            "sound_window_on",
            "app_audio",
            "now_playing_start",
            "now_playing_stop",
            "play_light_sequence",
            "light_sync",
            "set_light_sync",
            "set_light_sync_colors",
            "camera_window",
            "live_studio_status",
            "live_studio_set_up",
            "live_studio_undo",
            "live_studio_fit",
            "live_studio_fill",
            "live_studio_cancel",
            "live_studio_report",
            "game_frames_start",
            "game_frames_box",
            "game_frames_stop",
        ]),
    ))
    .expect("failed to run the Tauri build script");
}
