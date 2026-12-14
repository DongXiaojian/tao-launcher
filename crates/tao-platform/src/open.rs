use std::path::Path;
use std::process::Command;

/// Open any file or directory using macOS Launch Services.
pub fn open_path(path: &Path) -> std::io::Result<()> {
    let status = Command::new("/usr/bin/open").arg(path).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "open failed for {}",
            path.display()
        )))
    }
}

/// Open macOS System Settings directly on the Accessibility privacy pane.
pub fn open_accessibility_settings() -> std::io::Result<()> {
    open_external_url(
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
    )
}

/// Open an `http://` or `https://` URL in the system default browser.
pub fn open_external_url(url: &str) -> std::io::Result<()> {
    let status = Command::new("/usr/bin/open").arg(url).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("open failed for {url}")))
    }
}

/// Launch an application bundle, falling back to `open_path` for Finder aliases
/// or wrapper bundles without a standard `Contents` directory.
pub fn launch_app(path: &Path) -> std::io::Result<()> {
    let status = Command::new("/usr/bin/open").arg("-a").arg(path).status()?;
    if status.success() {
        return Ok(());
    }
    open_path(path)
}

/// Convert the app icon returned by `NSWorkspace` into a 96px (2x Retina for 44px grid) PNG data URL.
/// AppKit requires the main thread; returns `None` when called off-main.
#[cfg(target_os = "macos")]
pub fn app_icon_data_url(path: &Path) -> Option<String> {
    use base64::Engine as _;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSWorkspace};
    use objc2_foundation::{NSDictionary, NSSize, NSString};

    MainThreadMarker::new()?;

    let path = path.to_str()?;
    let ns_path = NSString::from_str(path);
    let image = NSWorkspace::sharedWorkspace().iconForFile(&ns_path);
    image.setSize(NSSize::new(96.0, 96.0));

    let tiff = image.TIFFRepresentation()?;
    let representation = NSBitmapImageRep::imageRepWithData(&tiff)?;
    let properties = NSDictionary::new();
    let png = unsafe {
        representation.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
    }?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(png.to_vec());

    Some(format!("data:image/png;base64,{encoded}"))
}

#[cfg(not(target_os = "macos"))]
pub fn app_icon_data_url(_path: &Path) -> Option<String> {
    None
}
