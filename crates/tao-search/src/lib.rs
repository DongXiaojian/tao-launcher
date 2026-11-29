//! Application index, ranking and pinyin matching.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wait_timeout::ChildExt;

use pinyin::ToPinyin;
use plist::Value;
use tao_core::{ResultItem, ResultKind};

#[derive(Debug, Clone)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub bundle_id: Option<String>,
    /// Lowercase full pinyin (no separators) plus non-Chinese characters.
    pub pinyin: String,
    /// Lowercase pinyin initials plus non-Chinese characters.
    pub initials: String,
    pub uses: u32,
    pub last_used_at: i64,
    pub icon: Option<String>,
    /// Alternate names: bundle display name, bundle name and .app file stem.
    pub aliases: Vec<String>,
    pub aliases_pinyin: String,
    pub aliases_initials: String,
}

#[derive(Debug, Default)]
pub struct AppIndex {
    entries: Vec<AppEntry>,
}

impl AppIndex {
    pub fn scan() -> Self {
        let mut state = ScanState::default();

        // Standard application roots come first so a user-installed copy wins
        // over a duplicate system copy with the same bundle id.
        for root in app_roots() {
            collect_apps(&root, 0, 3, &mut state);
        }

        // Finder is the one user-facing app in CoreServices; everything else
        // there is a background agent (Dock, SystemUIServer, loginwindow...).
        add_app(
            Path::new("/System/Library/CoreServices/Finder.app"),
            &mut state,
        );

        // macOS does not expose a public "list every installed application"
        // API. Use the Launch Services database and the Spotlight index in
        // addition to the filesystem roots; each source can miss apps the
        // others know about.
        #[cfg(target_os = "macos")]
        {
            for path in launch_services_app_paths() {
                add_discovered_app(&path, &mut state);
            }
            for path in spotlight_app_paths() {
                add_discovered_app(&path, &mut state);
            }
        }

        Self::finish(state)
    }

    /// Scan the given roots recursively, stopping at `.app` bundles.
    /// Exposed for tests and for future index diagnostics.
    pub fn scan_roots(roots: &[PathBuf]) -> Self {
        let mut state = ScanState::default();

        for root in roots {
            collect_apps(root, 0, 3, &mut state);
        }

        Self::finish(state)
    }

    fn finish(state: ScanState) -> Self {
        let mut entries = state.entries;
        entries.sort_by_cached_key(|left| left.name.to_lowercase());

        Self { entries }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn icon_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.icon.is_some())
            .count()
    }

    pub fn apply_usage(&mut self, usage: &HashMap<String, (u32, i64)>) {
        for entry in &mut self.entries {
            if let Some((uses, last_used_at)) = usage.get(&entry.id) {
                entry.uses = *uses;
                entry.last_used_at = *last_used_at;
            }
        }
    }

    pub fn bump_usage(&mut self, entry_id: &str) -> Option<(u32, i64)> {
        let entry = self.entries.iter_mut().find(|entry| entry.id == entry_id)?;
        entry.uses = entry.uses.saturating_add(1);
        entry.last_used_at = now_secs();
        Some((entry.uses, entry.last_used_at))
    }

    pub fn search(&self, query: &str, limit: usize) -> Vec<ResultItem> {
        let query = normalize(query);
        let mut matches: Vec<(&AppEntry, f64)> = self
            .entries
            .iter()
            .filter_map(|entry| score(entry, &query).map(|score| (entry, score)))
            .collect();

        matches.sort_by(|left, right| {
            right
                .1
                .partial_cmp(&left.1)
                .unwrap_or(Ordering::Equal)
                .then_with(|| left.0.name.cmp(&right.0.name))
        });

        matches
            .into_iter()
            .take(limit)
            .map(|(entry, score)| entry.to_result_item(score))
            .collect()
    }

    pub fn get(&self, entry_id: &str) -> Option<&AppEntry> {
        self.entries.iter().find(|entry| entry.id == entry_id)
    }

    /// Keep icons from a previous index. Background scans cannot call AppKit,
    /// so this avoids dropping every icon during a periodic refresh.
    pub fn carry_over_icons(&mut self, previous: &AppIndex) {
        let icons: HashMap<&str, &str> = previous
            .entries
            .iter()
            .filter_map(|entry| entry.icon.as_deref().map(|icon| (entry.id.as_str(), icon)))
            .collect();

        for entry in &mut self.entries {
            if entry.icon.is_none()
                && let Some(icon) = icons.get(entry.id.as_str())
            {
                entry.icon = Some((*icon).to_owned());
            }
        }
    }

    /// Generate icons that are still missing. Must run on the AppKit main
    /// thread; `icon_data_url` returns `None` when called elsewhere.
    pub fn hydrate_missing_icons(&mut self) {
        for entry in &mut self.entries {
            if entry.icon.is_none() {
                entry.icon = icon_data_url(&entry.path);
            }
        }
    }
}

#[derive(Default)]
struct ScanState {
    seen_paths: HashSet<PathBuf>,
    seen_ids: HashSet<String>,
    entries: Vec<AppEntry>,
}

fn app_roots() -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/Library/Applications"),
        PathBuf::from("/System/Applications"),
    ];

    if let Ok(home) = std::env::var("HOME") {
        // User apps before system apps so a duplicate bundle id prefers the
        // user-installed copy (for example Setapp under ~/Applications).
        roots.insert(0, PathBuf::from(home).join("Applications"));
    }

    // Apps installed on external or secondary volumes are not covered by the
    // fixed roots above. Launch Services and Spotlight may also know them,
    // but scanning their standard Applications directories is cheap.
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
        let file_name = entry.file_name();
        if file_name.to_string_lossy().starts_with('.') {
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

        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        // `file_type` does not follow symlinks; this avoids directory loops.
        if file_type.is_dir() {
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

/// Add an app found outside the fixed roots, filtering helper bundles nested
/// inside other apps or framework/plugin directories.
fn add_discovered_app(path: &Path, state: &mut ScanState) {
    if should_index_discovered_app(path) {
        add_app(path, state);
    }
}

fn should_index_discovered_app(path: &Path) -> bool {
    const EXCLUDED_FRAGMENTS: [&str; 11] = [
        "/contents/",
        "/frameworks/",
        "/privateframeworks/",
        "/xpcservices/",
        "/extensions/",
        "/usr/libexec/",
        // Xcode / CoreSimulator can contain thousands of iOS app bundles.
        "/library/developer/",
        "/coresimulator/",
        "/private/var/",
        "/.trash/",
        "/.trashes/",
    ];

    if !is_app_bundle(path) || is_system_internal_app(path) {
        return false;
    }

    // Nested helpers are returned by Spotlight and Launch Services (for
    // example Foo.app/Contents/Frameworks/Bar.app). The user wants launchable
    // applications, not their private helper bundles.
    let app_components = path
        .components()
        .filter(|component| {
            Path::new(component.as_os_str())
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
        })
        .count();
    if app_components != 1 {
        return false;
    }

    let lower = path.to_string_lossy().to_lowercase();
    !EXCLUDED_FRAGMENTS
        .iter()
        .any(|fragment| lower.contains(fragment))
}

/// Hide background agents and system plumbing that a normal launcher user
/// should not see. User-installed apps outside the standard folders are kept.
fn is_system_internal_app(path: &Path) -> bool {
    let value = path.to_string_lossy();
    let value: &str = &value;

    if value == "/System/Library/CoreServices/Finder.app" {
        return false;
    }

    // User applications on the Data volume and Apple apps exposed through
    // /System/Applications (including Cryptex paths) remain searchable.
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

/// Enumerate application URLs registered in the Launch Services database.
///
/// macOS has no public API for listing every installed app. The private
/// `_LSCopyAllApplicationURLs` symbol is the same data source used by other
/// launchers. Resolve it dynamically so Tao still starts if Apple removes the
/// symbol; filesystem and Spotlight discovery remain as fallbacks.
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

        // SAFETY: the symbol has the documented `_LSCopyAllApplicationURLs`
        // signature (`OSStatus (*)(CFArrayRef *)`).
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
            if length == 0 {
                continue;
            }
            paths.push(PathBuf::from(OsString::from_vec(buffer[..length].to_vec())));
        }

        unsafe {
            CFRelease(urls);
            let _ = dlclose(handle);
        }

        return paths;
    }

    Vec::new()
}

#[cfg(not(target_os = "macos"))]
fn launch_services_app_paths() -> Vec<PathBuf> {
    Vec::new()
}

/// Ask Spotlight for every indexed application bundle. This picks up apps in
/// non-standard locations and external volumes that are not registered with
/// Launch Services.
#[cfg(target_os = "macos")]
fn spotlight_app_paths() -> Vec<PathBuf> {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let Ok(mut child) = Command::new("/usr/bin/mdfind")
        .arg("-0")
        .arg("kMDItemContentType == 'com.apple.application-bundle'")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Vec::new();
    };

    // The app index must not block panel startup. Keep partial output if the
    // Spotlight query is slow.
    if child
        .wait_timeout(Duration::from_millis(600))
        .ok()
        .flatten()
        .is_none()
    {
        let _ = child.kill();
    }

    let Ok(output) = child.wait_with_output() else {
        return Vec::new();
    };

    output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|raw| !raw.is_empty())
        .map(|raw| PathBuf::from(OsString::from_vec(raw.to_vec())))
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn spotlight_app_paths() -> Vec<PathBuf> {
    Vec::new()
}

fn is_app_bundle(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("app"))
}

pub fn launch_app(path: &Path) -> std::io::Result<()> {
    // `open -a` understands real bundles and most Finder aliases. Fall back to
    // opening the path directly for unusual items (for example an alias or a
    // wrapper whose Contents directory is missing).
    let status = Command::new("/usr/bin/open").arg("-a").arg(path).status()?;
    if status.success() {
        return Ok(());
    }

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

/// Hide files that are implementation details of macOS, apps, caches or
/// developer dependencies. A launcher should surface user documents, not
/// Spotlight's internal file diet.
fn is_internal_home_file(path: &Path, home: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(home) else {
        return false;
    };
    let components: Vec<_> = relative.components().collect();
    if components.is_empty() {
        return false;
    }

    let inside_library = components.first().is_some_and(|component| {
        component
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("Library")
    });
    if inside_library && !is_user_library_content(relative) {
        return true;
    }

    components.iter().any(|component| {
        let name = component.as_os_str();
        let value = name.to_string_lossy();
        value.starts_with('.')
            || value.eq_ignore_ascii_case("node_modules")
            || is_package_component(name)
    })
}

/// iCloud Drive and cloud-provider folders under ~/Library are user content,
/// not implementation details.
fn is_user_library_content(relative: &Path) -> bool {
    let mut components = relative.components();
    let Some(library) = components.next() else {
        return false;
    };
    if !library
        .as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case("Library")
    {
        return false;
    }

    let Some(container) = components.next() else {
        return false;
    };
    let container = container.as_os_str().to_string_lossy();
    if container.eq_ignore_ascii_case("CloudStorage") {
        return true;
    }
    if !container.eq_ignore_ascii_case("Mobile Documents") {
        return false;
    }

    components.next().is_some_and(|cloud_docs| {
        cloud_docs
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("com~apple~CloudDocs")
    })
}

fn is_package_component(component: &OsStr) -> bool {
    Path::new(component)
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "app"
                    | "framework"
                    | "bundle"
                    | "xcodeproj"
                    | "xcworkspace"
                    | "photoslibrary"
                    | "musiclibrary"
                    | "tvlibrary"
                    | "aplibrary"
                    | "sparsebundle"
                    | "pkg"
            )
        })
}

fn display_home_path(path: &Path, home: &Path) -> String {
    let cloud_docs = home.join("Library/Mobile Documents/com~apple~CloudDocs");
    if let Ok(relative) = path.strip_prefix(&cloud_docs) {
        return if relative.as_os_str().is_empty() {
            "iCloud Drive".to_owned()
        } else {
            format!("iCloud Drive/{}", relative.display())
        };
    }

    let cloud_storage = home.join("Library/CloudStorage");
    if let Ok(relative) = path.strip_prefix(&cloud_storage) {
        return if relative.as_os_str().is_empty() {
            "CloudStorage".to_owned()
        } else {
            format!("CloudStorage/{}", relative.display())
        };
    }

    if let Ok(relative) = path.strip_prefix(home) {
        if relative.as_os_str().is_empty() {
            "~".to_owned()
        } else {
            format!("~/{}", relative.display())
        }
    } else {
        path.display().to_string()
    }
}

/// Filename search through the Spotlight index. The child process is capped at
/// 250ms; partial output is still used when the timeout hits.
pub fn search_files(query: &str, limit: usize) -> Vec<ResultItem> {
    let query = query.trim();
    if query.chars().count() < 2 || limit == 0 {
        return Vec::new();
    }

    let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_owned());
    let Ok(mut child) = Command::new("/usr/bin/mdfind")
        .arg("-0")
        .arg("-onlyin")
        .arg(&home)
        .arg("-name")
        .arg(query)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return Vec::new();
    };

    if child
        .wait_timeout(Duration::from_millis(250))
        .ok()
        .flatten()
        .is_none()
    {
        let _ = child.kill();
    }

    let Ok(output) = child.wait_with_output() else {
        return Vec::new();
    };

    let home_path = Path::new(&home);
    let mut items = Vec::new();
    for raw in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        let path = String::from_utf8_lossy(raw).into_owned();
        let path_buf = PathBuf::from(&path);
        if is_internal_home_file(&path_buf, home_path) {
            continue;
        }

        let Some(name) = path_buf.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let subtitle = path_buf
            .parent()
            .map(|parent| display_home_path(parent, home_path))
            .unwrap_or_default();

        items.push(ResultItem {
            id: format!("file:{path}"),
            kind: ResultKind::File,
            title: name.to_owned(),
            subtitle,
            hint: "↵ 打开".to_owned(),
            icon: None,
            score: 500.0 - items.len() as f64,
        });

        if items.len() >= limit {
            break;
        }
    }

    items
}

fn read_app(path: &Path) -> Option<AppEntry> {
    let info = path.join("Contents/Info.plist");
    // A malformed or missing Info.plist should still produce a usable entry
    // based on the bundle file name.
    let value = Value::from_file(&info).ok();
    let dict = value.as_ref().and_then(Value::as_dictionary);

    let file_stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_owned);
    let display_name = dict
        .and_then(|dict| dict.get("CFBundleDisplayName"))
        .and_then(Value::as_string)
        .map(str::to_owned)
        .filter(|name| !name.trim().is_empty());
    let bundle_name = dict
        .and_then(|dict| dict.get("CFBundleName"))
        .and_then(Value::as_string)
        .map(str::to_owned)
        .filter(|name| !name.trim().is_empty());
    let localized_name = localized_display_name(path);

    // Prefer the Chinese localized name, then the file name when it is
    // Chinese while the bundle only exposes an English display name.
    // Example: 微信读书.app with CFBundleDisplayName = "WeRead".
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
    for alias in [&localized_name, &display_name, &bundle_name, &file_stem]
        .into_iter()
        .flatten()
    {
        let alias = alias.trim();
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

    let bundle_id = dict
        .and_then(|dict| dict.get("CFBundleIdentifier"))
        .and_then(Value::as_string)
        .map(str::to_owned)
        .filter(|id| !id.trim().is_empty());

    let id = bundle_id
        .clone()
        .unwrap_or_else(|| path.display().to_string());
    let (pinyin, initials) = pinyin_fields(&name);

    let mut aliases_pinyin = String::new();
    let mut aliases_initials = String::new();
    for alias in &aliases {
        let (alias_pinyin, alias_initials) = pinyin_fields(alias);
        aliases_pinyin.push_str(&alias_pinyin);
        aliases_pinyin.push(' ');
        aliases_initials.push_str(&alias_initials);
        aliases_initials.push(' ');
    }

    Some(AppEntry {
        id,
        name,
        path: path.to_path_buf(),
        bundle_id,
        pinyin,
        initials,
        uses: 0,
        last_used_at: 0,
        icon: icon_data_url(path),
        aliases,
        aliases_pinyin: aliases_pinyin.trim().to_owned(),
        aliases_initials: aliases_initials.trim().to_owned(),
    })
}

fn contains_cjk(value: &str) -> bool {
    value.chars().any(|character| {
        matches!(
            character as u32,
            0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF
        )
    })
}

/// Read the Chinese localized display name from
/// `Contents/Resources/<lang>.lproj/InfoPlist.strings`.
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

fn decode_strings_bytes(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| u16::from_le_bytes(*chunk))
            .collect();
        String::from_utf16_lossy(&units)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| u16::from_be_bytes(*chunk))
            .collect();
        String::from_utf16_lossy(&units)
    } else if bytes.iter().take(32).any(|byte| *byte == 0) {
        // Some .strings files are UTF-16LE without a BOM.
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|chunk| u16::from_le_bytes(*chunk))
            .collect();
        String::from_utf16_lossy(&units)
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

        let value = right.trim().trim_end_matches(';').trim();
        let value = value.trim_matches('"');
        if !value.is_empty() {
            return Some(value.replace("\\\"", "\"").replace("\\\\", "\\"));
        }
    }

    None
}

fn pinyin_fields(name: &str) -> (String, String) {
    let mut full = String::new();
    let mut initials = String::new();

    for character in name.chars() {
        if character.is_whitespace() {
            continue;
        }

        if let Some(pinyin) = character.to_pinyin() {
            let plain = pinyin.plain();
            full.push_str(plain);
            if let Some(first) = plain.chars().next() {
                initials.push(first);
            }
        } else {
            let lower = character.to_lowercase().next().unwrap_or(character);
            full.push(lower);
            initials.push(lower);
        }
    }

    (full, initials)
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}

fn score(entry: &AppEntry, query: &str) -> Option<f64> {
    if query.is_empty() {
        return Some(100.0 + f64::from(entry.uses.min(20)) * 5.0);
    }

    let name = entry.name.to_lowercase();
    let alias_exact = entry
        .aliases
        .iter()
        .any(|alias| alias.to_lowercase() == query);
    let alias_prefix = entry
        .aliases
        .iter()
        .any(|alias| alias.to_lowercase().starts_with(query));
    let alias_contains = entry
        .aliases
        .iter()
        .any(|alias| alias.to_lowercase().contains(query));

    let base = if name == query {
        1000.0
    } else if name.starts_with(query) {
        800.0
    } else if name.contains(query) {
        600.0
    } else if entry.pinyin.starts_with(query) {
        520.0
    } else if entry.initials.starts_with(query) {
        480.0
    } else if alias_exact {
        900.0
    } else if alias_prefix {
        750.0
    } else if alias_contains {
        550.0
    } else if entry.aliases_pinyin.starts_with(query) {
        500.0
    } else if entry.aliases_initials.starts_with(query) {
        460.0
    } else if is_subsequence(query, &name) {
        300.0
    } else {
        return None;
    };

    Some(base + f64::from(entry.uses.min(20)) * 5.0 + recency_boost(entry.last_used_at))
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn recency_boost(last_used_at: i64) -> f64 {
    if last_used_at <= 0 {
        return 0.0;
    }

    let age = (now_secs() - last_used_at).max(0);
    if age <= 3_600 {
        30.0
    } else if age <= 86_400 {
        15.0
    } else if age <= 604_800 {
        8.0
    } else if age <= 2_592_000 {
        3.0
    } else {
        0.0
    }
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut chars = haystack.chars();
    needle
        .chars()
        .all(|wanted| chars.any(|candidate| candidate == wanted))
}

impl AppEntry {
    fn to_result_item(&self, score: f64) -> ResultItem {
        ResultItem {
            id: format!("app:{}", self.id),
            kind: ResultKind::App,
            title: self.name.clone(),
            // The type is already shown in the row's meta column. Keep the
            // subtitle empty for apps instead of exposing the bundle id.
            subtitle: String::new(),
            hint: "↵ 打开".to_owned(),
            icon: self.icon.clone(),
            score,
        }
    }
}

/// Convert the app icon returned by NSWorkspace into a small PNG data URL.
/// AppKit is main-thread-only; return `None` when the scan runs off-main
/// (for example a background reindex) and let the frontend use its type glyph.
fn icon_data_url(path: &Path) -> Option<String> {
    use base64::Engine as _;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSWorkspace};
    use objc2_foundation::{NSDictionary, NSSize, NSString};

    MainThreadMarker::new()?;

    let path = path.to_str()?;
    let ns_path = NSString::from_str(path);
    let workspace = NSWorkspace::sharedWorkspace();
    let image = workspace.iconForFile(&ns_path);
    image.setSize(NSSize::new(36.0, 36.0));

    let tiff = image.TIFFRepresentation()?;
    let representation = NSBitmapImageRep::imageRepWithData(&tiff)?;
    let properties = NSDictionary::new();
    let png = unsafe {
        representation.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties)
    }?;
    let encoded = base64::engine::general_purpose::STANDARD.encode(png.to_vec());

    Some(format!("data:image/png;base64,{encoded}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, uses: u32) -> AppEntry {
        let (pinyin, initials) = pinyin_fields(name);
        AppEntry {
            id: name.to_lowercase(),
            name: name.to_owned(),
            path: PathBuf::from(format!("/Applications/{name}.app")),
            bundle_id: Some(format!("com.example.{}", name.to_lowercase())),
            pinyin,
            initials,
            uses,
            last_used_at: 0,
            icon: None,
            aliases: Vec::new(),
            aliases_pinyin: String::new(),
            aliases_initials: String::new(),
        }
    }

    #[test]
    fn chinese_filename_alias_is_searchable() {
        let root =
            std::env::temp_dir().join(format!("tao-weread-{}-{}", std::process::id(), now_secs()));
        let contents = root.join("微信读书.app").join("Contents");
        std::fs::create_dir_all(&contents).unwrap();
        std::fs::write(
            contents.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleDisplayName</key><string>WeRead</string>
<key>CFBundleName</key><string>WeRead</string>
<key>CFBundleIdentifier</key><string>com.tencent.weread</string>
</dict></plist>"#,
        )
        .unwrap();

        let index = AppIndex::scan_roots(std::slice::from_ref(&root));
        let entry = index
            .entries
            .iter()
            .find(|entry| entry.bundle_id.as_deref() == Some("com.tencent.weread"))
            .expect("WeRead should be indexed");

        assert_eq!(entry.name, "微信读书");
        assert!(entry.aliases.iter().any(|alias| alias == "WeRead"));
        assert!(!index.search("微信读书", 10).is_empty());
        assert!(!index.search("wxds", 10).is_empty());
        assert!(!index.search("weread", 10).is_empty());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn localized_chinese_name_is_used_and_aliases_remain_searchable() {
        let root = std::env::temp_dir().join(format!(
            "tao-localized-{}-{}",
            std::process::id(),
            now_secs()
        ));
        let contents = root.join("WeRead.app").join("Contents");
        let resources = contents.join("Resources").join("zh-Hans.lproj");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::write(
            contents.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleDisplayName</key><string>WeRead</string>
<key>CFBundleName</key><string>WeRead</string>
<key>CFBundleIdentifier</key><string>com.tencent.weread.localized</string>
</dict></plist>"#,
        )
        .unwrap();
        std::fs::write(
            resources.join("InfoPlist.strings"),
            "\"CFBundleDisplayName\" = \"微信读书\";\n\"CFBundleName\" = \"微信读书\";\n",
        )
        .unwrap();

        let index = AppIndex::scan_roots(std::slice::from_ref(&root));
        let entry = index
            .entries
            .iter()
            .find(|entry| entry.bundle_id.as_deref() == Some("com.tencent.weread.localized"))
            .expect("localized WeRead should be indexed");

        assert_eq!(entry.name, "微信读书");
        assert!(entry.aliases.iter().any(|alias| alias == "WeRead"));
        assert!(!index.search("微信读书", 10).is_empty());
        assert!(!index.search("wxds", 10).is_empty());
        assert!(!index.search("weread", 10).is_empty());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn indexes_app_without_info_plist() {
        let root = std::env::temp_dir().join(format!(
            "tao-no-plist-{}-{}",
            std::process::id(),
            now_secs()
        ));
        std::fs::create_dir_all(root.join("Plain.app").join("Contents")).unwrap();

        let index = AppIndex::scan_roots(std::slice::from_ref(&root));
        assert!(index.entries.iter().any(|entry| entry.name == "Plain"));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn indexes_chinese_app_file_without_contents() {
        // Finder aliases and some wrapper installers can be regular files
        // named `*.app` instead of bundle directories.
        let root =
            std::env::temp_dir().join(format!("tao-alias-{}-{}", std::process::id(), now_secs()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("微信读书.app"), b"alias").unwrap();

        let index = AppIndex::scan_roots(std::slice::from_ref(&root));
        let entry = index
            .entries
            .iter()
            .find(|entry| entry.name == "微信读书")
            .expect("Chinese alias filename should be indexed");

        assert!(entry.path.ends_with(Path::new("微信读书.app")));
        assert!(!index.search("微信读书", 10).is_empty());
        assert!(!index.search("wxds", 10).is_empty());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn chinese_pinyin_and_initials() {
        let (pinyin, initials) = pinyin_fields("微信");
        assert_eq!(pinyin, "weixin");
        assert_eq!(initials, "wx");
    }

    #[test]
    fn chinese_query_matches_initials() {
        let index = AppIndex {
            entries: vec![app("微信", 0), app("Safari", 0)],
        };
        let results = index.search("wx", 10);
        assert_eq!(
            results.first().map(|item| item.title.as_str()),
            Some("微信")
        );
    }

    #[test]
    fn prefix_beats_contains() {
        let index = AppIndex {
            entries: vec![app("System Settings", 0), app("Settings", 0)],
        };
        let results = index.search("set", 10);
        assert_eq!(
            results.first().map(|item| item.title.as_str()),
            Some("Settings")
        );
    }

    #[test]
    fn empty_query_orders_by_usage() {
        let index = AppIndex {
            entries: vec![app("Calendar", 1), app("Finder", 9)],
        };
        let results = index.search("", 10);
        assert_eq!(
            results.first().map(|item| item.title.as_str()),
            Some("Finder")
        );
    }

    #[test]
    #[ignore = "requires macOS Spotlight and the design spec in the project"]
    fn live_mdfind_search() {
        let results = search_files("tao-design-spec.html", 10);
        assert!(
            !results.is_empty(),
            "expected Spotlight to find tao-design-spec.html"
        );
    }

    #[test]
    fn scans_nested_app_bundles() {
        let root =
            std::env::temp_dir().join(format!("tao-scan-{}-{}", std::process::id(), now_secs()));
        let contents = root.join("Vendor").join("Demo.app").join("Contents");
        std::fs::create_dir_all(&contents).unwrap();
        std::fs::write(
            contents.join("Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>Demo</string>
<key>CFBundleIdentifier</key><string>com.example.demo</string>
</dict></plist>"#,
        )
        .unwrap();

        let index = AppIndex::scan_roots(std::slice::from_ref(&root));
        assert!(
            index.entries.iter().any(|entry| entry.name == "Demo"),
            "nested .app should be indexed"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn subsequence_matching() {
        let index = AppIndex {
            entries: vec![app("Visual Studio Code", 0)],
        };
        let results = index.search("vsc", 10);
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn filters_nested_and_framework_helper_apps() {
        assert!(should_index_discovered_app(Path::new(
            "/Applications/Safari.app"
        )));
        assert!(!should_index_discovered_app(Path::new(
            "/Applications/Foo.app/Contents/Frameworks/Bar.app"
        )));
        assert!(!should_index_discovered_app(Path::new(
            "/System/Library/PrivateFrameworks/Baz.framework/Resources/Helper.app"
        )));
        assert!(!should_index_discovered_app(Path::new(
            "/Applications/README.txt"
        )));
        assert!(!should_index_discovered_app(Path::new(
            "/Library/Developer/CoreSimulator/Devices/ABC/data/Containers/Bundle/Application/iOS.app"
        )));
    }

    #[test]
    fn carries_icons_across_background_rescan() {
        let mut previous_wechat = app("WeChat", 0);
        previous_wechat.icon = Some("data:image/png;base64,wechat".to_owned());
        let previous = AppIndex {
            entries: vec![previous_wechat],
        };

        let mut next = AppIndex {
            entries: vec![app("WeChat", 0), app("Safari", 0)],
        };
        next.carry_over_icons(&previous);

        assert_eq!(
            next.entries
                .iter()
                .find(|entry| entry.name == "WeChat")
                .and_then(|entry| entry.icon.as_deref()),
            Some("data:image/png;base64,wechat")
        );
        assert!(
            next.entries
                .iter()
                .find(|entry| entry.name == "Safari")
                .is_some_and(|entry| entry.icon.is_none())
        );
    }

    #[test]
    fn filters_system_internal_apps_from_discovery() {
        assert!(should_index_discovered_app(Path::new(
            "/System/Applications/Utilities/Terminal.app"
        )));
        assert!(should_index_discovered_app(Path::new(
            "/System/Library/CoreServices/Finder.app"
        )));
        assert!(should_index_discovered_app(Path::new(
            "/Users/example/Downloads/MyApp.app"
        )));
        assert!(!should_index_discovered_app(Path::new(
            "/System/Library/CoreServices/Dock.app"
        )));
        assert!(!should_index_discovered_app(Path::new(
            "/System/Library/CoreServices/Applications/Directory Utility.app"
        )));
        assert!(!should_index_discovered_app(Path::new(
            "/Library/Apple/System/Library/CoreServices/Setup Assistant.app"
        )));

        let home = std::env::var("HOME").expect("HOME should be set during tests");
        let hidden =
            PathBuf::from(home).join("Library/Application Support/Setapp/Apps/Example.app");
        assert!(!should_index_discovered_app(&hidden));
    }

    #[test]
    fn filters_internal_file_results() {
        let home = Path::new("/Users/example");
        assert!(is_internal_home_file(
            &home.join("Library/Application Support/Google/Chrome/Default/IndexedDB/blob"),
            home
        ));
        assert!(is_internal_home_file(
            &home.join("workspace/app/.git/config"),
            home
        ));
        assert!(is_internal_home_file(
            &home.join("workspace/app/node_modules/pkg/index.js"),
            home
        ));
        assert!(is_internal_home_file(
            &home.join("Downloads/Example.app/Contents/Info.plist"),
            home
        ));
        assert!(is_internal_home_file(
            &home.join("Pictures/Photos Library.photoslibrary/database"),
            home
        ));
        assert!(!is_internal_home_file(
            &home.join("Downloads/微信读书笔记/围城.md"),
            home
        ));
        assert!(!is_internal_home_file(
            &home.join("workspace/tao/README.md"),
            home
        ));
        assert!(!is_internal_home_file(
            &home.join("Library/Mobile Documents/com~apple~CloudDocs/Notes/idea.md"),
            home
        ));
        assert!(!is_internal_home_file(
            &home.join("Library/CloudStorage/Dropbox/notes.md"),
            home
        ));
    }

    #[test]
    fn abbreviates_home_paths() {
        let home = Path::new("/Users/example");
        assert_eq!(
            display_home_path(Path::new("/Users/example/Downloads/notes"), home),
            "~/Downloads/notes"
        );
        assert_eq!(display_home_path(home, home), "~");
        assert_eq!(
            display_home_path(
                Path::new("/Users/example/Library/Mobile Documents/com~apple~CloudDocs/Notes"),
                home
            ),
            "iCloud Drive/Notes"
        );
        assert_eq!(
            display_home_path(
                Path::new("/Users/example/Library/CloudStorage/Dropbox"),
                home
            ),
            "CloudStorage/Dropbox"
        );
        assert_eq!(
            display_home_path(Path::new("/opt/homebrew"), home),
            "/opt/homebrew"
        );
    }
}
