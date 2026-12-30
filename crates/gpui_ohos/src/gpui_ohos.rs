#![cfg(target_env = "ohos")]

mod ohos;

pub use gpui::*;
pub use ohos::{
    LogFn, MicrophonePermission, OhosHeadlessRenderer, a11y, close_picked_file_async,
    create_picked_dir_async, current_platform, headless_renderer, key_event, key_pre_ime,
    list_picked_dir_async, log_line, logical_scale, long_press, napi, open_picked_file_async,
    pointer_down, pointer_move, pointer_move_at, pointer_up, primary_display_device_pixels,
    read_picked_file_bytes_async,
    remove_picked_path_async, rename_picked_path_async, request_microphone_permission,
    retain_application, root_dir, run_app_main, run_app_on_surface, scroll, set_bell_handler,
    set_picked_path_sink, set_root_dir, stat_picked_path_async, surface_created, surface_destroyed,
    tick, types, write_picked_file_bytes_async,
};

/// 应用主入口读一个 want 参数、路径与 URI 的换算、读一个 rawfile。
pub use ohos::app::{file_uri, path_from_uri, rawfile_bytes, want_parameter};

/// 目录授权：已存的记录收进授权表并激活；请用户用选择器授予一个目录。
pub use ohos::fs::adopt_grant;
pub use ohos::picker::pick_grant_directory;
