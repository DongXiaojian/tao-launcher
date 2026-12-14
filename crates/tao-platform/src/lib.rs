//! macOS platform integration: autostart, clipboard, focus restoration,
//! synthetic input, application launch and bundle icon extraction.

mod autostart;
mod clipboard;
mod focus;
mod input;
mod open;
mod outside_click;

pub use autostart::{is_autostart_enabled, set_autostart_enabled};
pub use clipboard::{ClipboardReader, read_public_clipboard_text, write_clipboard};
pub use focus::{activate_pid, frontmost_pid};
pub use input::{can_simulate_paste, is_accessibility_trusted, paste_into_pid};
pub use open::{
    app_icon_data_url, launch_app, open_accessibility_settings, open_external_url, open_path,
};
pub use outside_click::{install_outside_click_monitor, remove_outside_click_monitor};
