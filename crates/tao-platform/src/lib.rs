//! macOS platform integration: clipboard, focus restoration, synthetic input,
//! application launch and bundle icon extraction.

mod clipboard;
mod focus;
mod input;
mod open;

pub use clipboard::{ClipboardReader, read_public_clipboard_text, write_clipboard};
pub use focus::{activate_pid, frontmost_pid};
pub use input::{can_simulate_paste, paste_into_pid};
pub use open::{app_icon_data_url, launch_app, open_external_url, open_path};
