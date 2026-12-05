use std::collections::HashSet;
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::time::Duration;

use plist::Value;
use tao_platform::app_icon_data_url;

use crate::AppEntry;
#[cfg(target_os = "macos")]
use crate::files::run_mdfind_nul;

#[derive(Default)]
struct ScanState {
    seen_paths: HashSet<PathBuf>,
    seen_ids: HashSet<String>,
    entries: Vec<AppEntry>,
}

pub(crate) fn scan_installed_apps() -> Vec<AppEntry> {
    let mut state = ScanState::default();

    // Standard application roots come first so a user-installed copy wins over
    // a duplicate system copy with the same bundle id.
    for root in app_roots() {
        collect_apps(&root, 0, 3, &mut state);
    }

    // Finder is the one user-facing app in CoreServices; everything else there
    // is a background agent (Dock, SystemUIServer, loginwindow...).
    add_app(
        Path::new("/System/Library/CoreServices/Finder.app"),
        &mut state,
    );

    #[cfg(target_os = "macos")]
    {
        for path in launch_services_app_paths() {
            add_discovered_app(&path, &mut state);
        }
        for path in spotlight_app_paths() {
            add_discovered_app(&path, &mut state);
        }
    }

    finish_entries(state)
}

pub(crate) fn scan_app_roots(roots: &[PathBuf]) -> Vec<AppEntry> {
    let mut state = ScanState::default();
    for root in roots {
        collect_apps(root, 0, 3, &mut state);
    }
    finish_entries(state)
}

fn finish_entries(state: ScanState) -> Vec<AppEntry> {
    let mut entries = state.entries;
    entries.sort_by_cached_key(|entry| entry.name.to_lowercase());
    entries
}

fn app_roots() -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/Library/Applications"),
        PathBuf::from("/System/Applications"),
    ];

    if let Ok(home) = std::env::var("HOME") {
        roots.insert(0, PathBuf::from(home).join("Applications"));
    }

    if let Ok(volumes) = std::fs::read_dir("/Volumes") {
        for volume in volumes.flatten() {
            let volume = volume.path();
            let hidden = volume
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with('.'));
            if hidden || std::fs::canonicalize(&volume).is_ok_and(|path| path == Path::new("/")) {
                continue;
            }
            roots.push(volume.join("Applications"));
            roots.push(volume.join("System/Applications"));
        }
    }

    roots
}

fn collect_apps(dir: &Path, depth: usize, max_depth: usize, state: &mut ScanState) {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return;
    };

    for entry in read_dir.flatten() {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }

        let path = entry.path();
        if is_app_bundle(&path) {
            add_app(&path, state);
            // Never descend into an app bundle (helpers, plugins, frameworks).
            continue;
        }

        if depth >= max_depth {
            continue;
        }

        // `file_type` does not follow symlinks; this avoids directory loops.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            collect_apps(&path, depth + 1, max_depth, state);
        }
    }
}

fn add_app(path: &Path, state: &mut ScanState) {
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return;
    };
    if !state.seen_paths.insert(canonical.clone()) {
        return;
    }

    let Some(app) = read_app(&canonical) else {
        return;
    };
    if let Some(bundle_id) = &app.bundle_id
        && !state.seen_ids.insert(bundle_id.clone())
    {
        return;
    }

    state.entries.push(app);
}

fn add_discovered_app(path: &Path, state: &mut ScanState) {
    if should_index_discovered_app(path) {
        add_app(path, state);
    }
}

pub(crate) fn should_index_discovered_app(path: &Path) -> bool {
    const EXCLUDED_FRAGMENTS: [&str; 11] = [
        "/contents/",
        "/frameworks/",
        "/privateframeworks/",
        "/xpcservices/",
        "/extensions/",
        "/usr/libexec/",
        "/library/developer/",
        "/coresimulator/",
        "/private/var/",
        "/.trash/",
        "/.trashes/",
    ];

    if !is_app_bundle(path) || is_system_internal_app(path) {
        return false;
    }

    // Reject nested helper bundles such as Foo.app/Contents/Frameworks/Bar.app.
    let app_components = path
        .components()
        .filter(|component| is_app_bundle(Path::new(component.as_os_str())))
        .count();
    if app_components != 1 {
        return false;
    }

    let lower = path.to_string_lossy().to_lowercase();
    !EXCLUDED_FRAGMENTS
        .iter()
        .any(|fragment| lower.contains(fragment))
}

fn is_system_internal_app(path: &Path) -> bool {
    let value = path.to_string_lossy();
    let value: &str = &value;

    if value == "/System/Library/CoreServices/Finder.app" {
        return false;
    }

    if value.starts_with("/System/Volumes/Data/Applications/")
        || value.contains("/System/Applications/")
    {
        return false;
    }

    if value.starts_with("/System/")
        || (value.starts_with("/Library/") && !value.starts_with("/Library/Applications/"))
        || value.starts_with("/usr/")
        || value.starts_with("/bin/")
        || value.starts_with("/sbin/")
        || value.starts_with("/private/")
    {
        return true;
    }

    if let Ok(home) = std::env::var("HOME") {
        return path.starts_with(Path::new(&home).join("Library"));
    }

    false
}

fn is_app_bundle(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("app"))
}

/// Enumerate application URLs registered in the Launch Services database via
/// dynamically resolved `_LSCopyAllApplicationURLs`.
#[cfg(target_os = "macos")]
fn launch_services_app_paths() -> Vec<PathBuf> {
    use std::ffi::{CString, OsString, c_char, c_int, c_void};
    use std::os::unix::ffi::OsStringExt;

    type CFArrayRef = *const c_void;
    type CFURLRef = *const c_void;
    type CFIndex = isize;
    type OSStatus = i32;
    type CopyAllApplicationsFn = unsafe extern "C" fn(*mut CFArrayRef) -> OSStatus;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFArrayGetCount(array: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(array: CFArrayRef, index: CFIndex) -> *const c_void;
        fn CFURLGetFileSystemRepresentation(
            url: CFURLRef,
            resolve: u8,
            buffer: *mut u8,
            max_len: CFIndex,
        ) -> u8;
        fn CFRelease(value: *const c_void);
    }

    #[link(name = "System")]
    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
    }

    const RTLD_LAZY: c_int = 0x1;
    const LAUNCH_SERVICES: &str = concat!(
        "/System/Library/Frameworks/CoreServices.framework/Frameworks/",
        "LaunchServices.framework/LaunchServices",
    );
    const CORE_SERVICES: &str = "/System/Library/Frameworks/CoreServices.framework/CoreServices";
    const FRAMEWORKS: [&str; 2] = [LAUNCH_SERVICES, CORE_SERVICES];
    const SYMBOL: &str = "_LSCopyAllApplicationURLs";

    let Ok(symbol_name) = CString::new(SYMBOL) else {
        return Vec::new();
    };

    for framework in FRAMEWORKS {
        let Ok(framework) = CString::new(framework) else {
            continue;
        };
        let handle = unsafe { dlopen(framework.as_ptr(), RTLD_LAZY) };
        if handle.is_null() {
            continue;
        }

        let symbol = unsafe { dlsym(handle, symbol_name.as_ptr()) };
        if symbol.is_null() {
            unsafe {
                let _ = dlclose(handle);
            }
            continue;
        }

        // SAFETY: `_LSCopyAllApplicationURLs` has signature `OSStatus (*)(CFArrayRef *)`.
        let copy_all: CopyAllApplicationsFn = unsafe { std::mem::transmute(symbol) };
        let mut urls: CFArrayRef = std::ptr::null();
        let status = unsafe { copy_all(&mut urls) };
        if status != 0 || urls.is_null() {
            unsafe {
                if !urls.is_null() {
                    CFRelease(urls);
                }
                let _ = dlclose(handle);
            }
            continue;
        }

        let count = unsafe { CFArrayGetCount(urls) };
        let mut paths = Vec::with_capacity(count.max(0) as usize);
        for index in 0..count {
            let url = unsafe { CFArrayGetValueAtIndex(urls, index) };
            if url.is_null() {
                continue;
            }

            let mut buffer = [0u8; 8192];
            let ok = unsafe {
                CFURLGetFileSystemRepresentation(
                    url,
                    1,
                    buffer.as_mut_ptr(),
                    buffer.len() as CFIndex,
                )
            };
            if ok == 0 {
                continue;
            }

            let length = buffer
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(buffer.len());
            if length > 0 {
                paths.push(PathBuf::from(OsString::from_vec(buffer[..length].to_vec())));
            }
        }

        unsafe {
            CFRelease(urls);
            let _ = dlclose(handle);
        }

        return paths;
    }

    Vec::new()
}

#[cfg(target_os = "macos")]
fn spotlight_app_paths() -> Vec<PathBuf> {
    run_mdfind_nul(
        ["kMDItemContentType == 'com.apple.application-bundle'"],
        Duration::from_millis(600),
    )
}

fn read_app(path: &Path) -> Option<AppEntry> {
    let value = Value::from_file(path.join("Contents/Info.plist")).ok();
    let dict = value.as_ref().and_then(Value::as_dictionary);

    let file_stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_owned);
    let display_name = dict_non_empty_string(dict, "CFBundleDisplayName");
    let bundle_name = dict_non_empty_string(dict, "CFBundleName");
    let localized_name = localized_display_name(path);

    // Prefer localized Chinese name, or a CJK bundle filename when Info.plist
    // only exposes an ASCII display name (e.g. 微信读书.app -> WeRead).
    let visible_name = localized_name
        .as_ref()
        .or(display_name.as_ref())
        .or(bundle_name.as_ref())
        .cloned();
    let name = match (&file_stem, &visible_name) {
        (Some(stem), Some(visible)) if contains_cjk(stem) && !contains_cjk(visible) => stem.clone(),
        (_, Some(visible)) => visible.clone(),
        (Some(stem), None) => stem.clone(),
        (None, None) => return None,
    };
    let name = name.trim().to_owned();
    if name.is_empty() {
        return None;
    }

    let mut aliases = Vec::new();
    for candidate in [&localized_name, &display_name, &bundle_name, &file_stem]
        .into_iter()
        .flatten()
    {
        let alias = candidate.trim();
        if alias.is_empty() || alias.eq_ignore_ascii_case(&name) {
            continue;
        }
        if !aliases
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(alias))
        {
            aliases.push(alias.to_owned());
        }
    }

    let bundle_id = dict_non_empty_string(dict, "CFBundleIdentifier");
    let id = bundle_id
        .clone()
        .unwrap_or_else(|| path.display().to_string());

    Some(AppEntry::new(
        id,
        name,
        path.to_path_buf(),
        bundle_id,
        aliases,
        app_icon_data_url(path),
    ))
}

fn dict_non_empty_string(dict: Option<&plist::Dictionary>, key: &str) -> Option<String> {
    dict?
        .get(key)?
        .as_string()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn contains_cjk(value: &str) -> bool {
    value.chars().any(|character| {
        matches!(
            character as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
        )
    })
}

fn localized_display_name(bundle: &Path) -> Option<String> {
    for language in ["zh-Hans", "zh-Hant", "zh_CN", "zh_TW", "zh"] {
        let file = bundle
            .join("Contents/Resources")
            .join(format!("{language}.lproj/InfoPlist.strings"));
        let Ok(bytes) = std::fs::read(&file) else {
            continue;
        };
        let text = decode_strings_bytes(&bytes);
        for key in ["CFBundleDisplayName", "CFBundleName"] {
            if let Some(value) = extract_string_value(&text, key)
                && !value.trim().is_empty()
            {
                return Some(value);
            }
        }
    }

    None
}

fn decode_utf16(bytes: &[u8], decode_unit: fn([u8; 2]) -> u16) -> String {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .copied()
        .map(decode_unit)
        .collect();
    String::from_utf16_lossy(&units)
}

fn decode_strings_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        decode_utf16(rest, u16::from_le_bytes)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        decode_utf16(rest, u16::from_be_bytes)
    } else if bytes.iter().take(32).any(|byte| *byte == 0) {
        // Some .strings files are UTF-16LE without a BOM.
        decode_utf16(bytes, u16::from_le_bytes)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn extract_string_value(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if !line.contains(key) {
            continue;
        }
        let Some((left, right)) = line.split_once('=') else {
            continue;
        };
        if left.trim().trim_matches('"') != key {
            continue;
        }

        let value = right.trim().trim_end_matches(';').trim().trim_matches('"');
        if !value.is_empty() {
            return Some(value.replace("\\\"", "\"").replace("\\\\", "\\"));
        }
    }

    None
}
