use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use semver::Version;
use serde::{Deserialize, Serialize};
use tao_plugin_host::{PluginRegistry, valid_id};
use tauri::{AppHandle, Emitter, Manager};
use url::Url;

use crate::plugin_archive::{
    MAX_ARCHIVE_BYTES, find_user_plugin_dirs, install_archive_atomically, normalize_sha256,
    remove_plugin_path, verify_sha256,
};
use crate::state::{AppState, reload_plugins};

pub const DEFAULT_PLUGIN_REGISTRY_URL: &str =
    "https://github.com/DongXiaojian/tao-plugins/releases/latest/download/registry.json";
const SETTING_REGISTRY_URL: &str = "plugin_registry_url";

const REGISTRY_CACHE_TTL: Duration = Duration::from_secs(10 * 60);
const REGISTRY_TIMEOUT_SECS: u64 = 15;
const PACKAGE_TIMEOUT_SECS: u64 = 30;
const MAX_REDIRECTS: usize = 6;
const MAX_REGISTRY_BYTES: usize = 5 * 1024 * 1024;

fn default_one() -> u32 {
    1
}

#[derive(Debug, Clone)]
pub struct StoreCache {
    pub url: String,
    pub fetched_at: Instant,
    pub registry: RemoteRegistry,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteRegistry {
    #[serde(default = "default_one")]
    pub schema_version: u32,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub plugins: Vec<RemotePluginEntry>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemotePluginEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default = "default_one")]
    pub api_version: u32,
    #[serde(default)]
    pub min_host_version: Option<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub permission_reasons: HashMap<String, String>,
    #[serde(default)]
    pub network_allow: Vec<String>,
    #[serde(default)]
    pub icon_url: Option<String>,
    pub download_url: String,
    pub sha256: String,
    #[serde(default)]
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorePluginItem {
    pub id: String,
    pub name: String,
    pub version: String,
    pub installed_version: Option<String>,
    pub status: &'static str,
    pub compatible: bool,
    pub incompatible_reason: Option<String>,
    pub is_user_installed: bool,
    pub is_builtin: bool,
    pub description: String,
    pub author: String,
    pub category: String,
    pub homepage: Option<String>,
    pub keywords: Vec<String>,
    pub permissions: Vec<String>,
    pub permission_reasons: HashMap<String, String>,
    pub network_allow: Vec<String>,
    pub icon_url: Option<String>,
    pub download_url: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreCatalogResponse {
    pub registry_url: String,
    pub default_registry_url: &'static str,
    pub updated_at: Option<String>,
    pub from_cache: bool,
    pub items: Vec<StorePluginItem>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreConfig {
    pub registry_url: String,
    pub default_registry_url: &'static str,
}

/// RAII guard preventing overlapping install/uninstall mutations for the same plugin ID.
struct PluginMutationGuard {
    app: AppHandle,
    plugin_id: String,
}

impl PluginMutationGuard {
    fn acquire(app: &AppHandle, plugin_id: &str) -> Result<Self, String> {
        let state = app.state::<AppState>();
        let mut inflight = state
            .store_inflight
            .lock()
            .map_err(|_| "商店状态锁不可用".to_owned())?;
        if !inflight.insert(plugin_id.to_owned()) {
            return Err("该插件正在安装或卸载中，请稍候".to_owned());
        }
        Ok(Self {
            app: app.clone(),
            plugin_id: plugin_id.to_owned(),
        })
    }
}

impl Drop for PluginMutationGuard {
    fn drop(&mut self) {
        let state = self.app.state::<AppState>();
        if let Ok(mut inflight) = state.store_inflight.lock() {
            inflight.remove(&self.plugin_id);
        }
    }
}

#[tauri::command]
pub fn plugin_store_config(app: AppHandle) -> StoreConfig {
    StoreConfig {
        registry_url: resolve_registry_url(&app),
        default_registry_url: DEFAULT_PLUGIN_REGISTRY_URL,
    }
}

#[tauri::command]
pub async fn plugin_store_list(
    force_refresh: Option<bool>,
    app: AppHandle,
) -> Result<StoreCatalogResponse, String> {
    let registry_url = resolve_registry_url(&app);
    let (registry, from_cache) =
        load_remote_registry(&app, &registry_url, force_refresh.unwrap_or(false)).await?;

    let items = build_store_items(&app, &registry.plugins);

    Ok(StoreCatalogResponse {
        registry_url,
        default_registry_url: DEFAULT_PLUGIN_REGISTRY_URL,
        updated_at: registry.updated_at,
        from_cache,
        items,
    })
}

#[tauri::command]
pub fn plugin_store_set_registry_url(
    url: Option<String>,
    app: AppHandle,
) -> Result<String, String> {
    apply_registry_url(&app, url.as_deref())
}

pub(crate) fn apply_registry_url(app: &AppHandle, raw_url: Option<&str>) -> Result<String, String> {
    let state = app.state::<AppState>();
    let trimmed = raw_url.map(str::trim).unwrap_or("");

    if trimmed.is_empty() {
        state
            .db
            .setting_remove(SETTING_REGISTRY_URL)
            .map_err(str::to_owned)?;
    } else {
        let normalized = normalize_registry_url(trimmed)?;
        state
            .db
            .setting_set(SETTING_REGISTRY_URL, normalized.as_str())
            .map_err(str::to_owned)?;
    }

    if let Ok(mut cache) = state.store_cache.lock() {
        *cache = None;
    }

    Ok(resolve_registry_url(app))
}

#[tauri::command]
pub async fn plugin_store_install(
    plugin_id: String,
    app: AppHandle,
) -> Result<StorePluginItem, String> {
    if !valid_id(&plugin_id) {
        return Err("无效的插件 ID".to_owned());
    }

    let _guard = PluginMutationGuard::acquire(&app, &plugin_id)?;

    let registry_url = resolve_registry_url(&app);
    let (registry, _) = load_remote_registry(&app, &registry_url, false).await?;

    let entry = registry
        .plugins
        .iter()
        .find(|item| item.id == plugin_id)
        .cloned()
        .ok_or_else(|| format!("远端仓库中未找到插件：{plugin_id}"))?;

    if let Some(reason) = check_compatibility(&entry, env!("CARGO_PKG_VERSION")) {
        return Err(reason);
    }

    let download_url = validate_store_url(&entry.download_url)?;
    let expected_sha = normalize_sha256(&entry.sha256)?;

    let archive_bytes =
        download_bounded(download_url, PACKAGE_TIMEOUT_SECS, MAX_ARCHIVE_BYTES).await?;

    verify_sha256(&archive_bytes, &expected_sha)?;

    let user_plugin_dir = {
        let state = app.state::<AppState>();
        state.user_plugin_dir.clone()
    };

    let entry_id = entry.id.clone();
    let install_result = tauri::async_runtime::spawn_blocking(move || {
        install_archive_atomically(&archive_bytes, &entry_id, &user_plugin_dir)
    })
    .await
    .map_err(|error| format!("安装任务异常终止：{error}"))?;
    install_result?;

    {
        let state = app.state::<AppState>();
        if let Ok(mut active) = state.active_plugin.lock()
            && active.as_deref() == Some(plugin_id.as_str())
        {
            *active = None;
        }
        let _ = reload_plugins(&state);
    }

    let _ = app.emit("plugins:updated", &plugin_id);

    let items = build_store_items(&app, std::slice::from_ref(&entry));
    items
        .into_iter()
        .next()
        .ok_or_else(|| "安装后无法读取插件状态".to_owned())
}

#[tauri::command]
pub fn plugin_store_uninstall(
    plugin_id: String,
    clear_data: Option<bool>,
    app: AppHandle,
) -> Result<(), String> {
    if !valid_id(&plugin_id) {
        return Err("无效的插件 ID".to_owned());
    }

    let _guard = PluginMutationGuard::acquire(&app, &plugin_id)?;

    let state = app.state::<AppState>();
    let matched_dirs = find_user_plugin_dirs(&state.user_plugin_dir, &plugin_id);
    if matched_dirs.is_empty() {
        return Err("该插件不是用户已安装的插件（内置插件无法卸载）".to_owned());
    }

    for dir in matched_dirs {
        remove_plugin_path(&dir)?;
    }

    if clear_data.unwrap_or(false) {
        state
            .db
            .plugin_clear_storage(&plugin_id)
            .map_err(str::to_owned)?;
    }

    if let Ok(mut active) = state.active_plugin.lock()
        && active.as_deref() == Some(plugin_id.as_str())
    {
        *active = None;
    }

    let _ = reload_plugins(&state);
    let _ = app.emit("plugins:updated", &plugin_id);
    Ok(())
}

pub(crate) fn resolve_registry_url(app: &AppHandle) -> String {
    let state = app.state::<AppState>();
    if let Some(saved) = state.db.setting_get(SETTING_REGISTRY_URL) {
        let trimmed = saved.trim();
        if !trimmed.is_empty() {
            return normalize_registry_url(trimmed)
                .map(String::from)
                .unwrap_or_else(|_| trimmed.to_owned());
        }
    }
    if let Ok(env_url) = std::env::var("TAO_PLUGIN_REGISTRY_URL") {
        let trimmed = env_url.trim();
        if !trimmed.is_empty() {
            return normalize_registry_url(trimmed)
                .map(String::from)
                .unwrap_or_else(|_| trimmed.to_owned());
        }
    }
    DEFAULT_PLUGIN_REGISTRY_URL.to_owned()
}

/// Normalize user-supplied registry sources so pasting a GitHub repo URL
/// (`https://github.com/owner/repo`, `*.git`, `/actions`, `/releases`, or
/// `git@github.com:owner/repo.git`) automatically resolves to its latest
/// Release `registry.json` endpoint.
fn normalize_registry_url(raw: &str) -> Result<Url, String> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("git@github.com:") {
        let clean = rest.trim_end_matches('/').trim_end_matches(".git");
        let mut parts = clean.split('/');
        if let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next())
            && !owner.is_empty()
            && !repo.is_empty()
        {
            return validate_store_url(&format!(
                "https://github.com/{owner}/{repo}/releases/latest/download/registry.json"
            ));
        }
    }

    let parsed = validate_store_url(trimmed)?;
    if parsed
        .host_str()
        .is_some_and(|host| host.eq_ignore_ascii_case("github.com"))
    {
        let segments: Vec<&str> = parsed
            .path_segments()
            .map(|iter| iter.filter(|s| !s.is_empty()).collect())
            .unwrap_or_default();
        if segments.len() >= 2 && !parsed.path().ends_with(".json") {
            let owner = segments[0];
            let repo = segments[1].trim_end_matches(".git");
            let is_repo_page = segments.len() == 2
                || matches!(
                    segments[2],
                    "actions" | "releases" | "tree" | "blob" | "tags"
                );
            if !owner.is_empty() && !repo.is_empty() && is_repo_page {
                return validate_store_url(&format!(
                    "https://github.com/{owner}/{repo}/releases/latest/download/registry.json"
                ));
            }
        }
    }

    Ok(parsed)
}

fn is_allowed_store_url(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    match url.scheme() {
        "https" => true,
        "http" => matches!(
            host.to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1"
        ),
        _ => false,
    }
}

fn validate_store_url(raw: &str) -> Result<Url, String> {
    let parsed = Url::parse(raw.trim()).map_err(|_| format!("无效的仓库或下载地址：{raw}"))?;
    if !is_allowed_store_url(&parsed) {
        return Err(format!(
            "仅允许 HTTPS 地址（或本地调试地址 http://127.0.0.1 / localhost）：{raw}"
        ));
    }
    Ok(parsed)
}

async fn load_remote_registry(
    app: &AppHandle,
    registry_url: &str,
    force_refresh: bool,
) -> Result<(RemoteRegistry, bool), String> {
    if !force_refresh {
        let state = app.state::<AppState>();
        if let Ok(guard) = state.store_cache.lock()
            && let Some(cached) = guard.as_ref()
            && cached.url == registry_url
            && cached.fetched_at.elapsed() < REGISTRY_CACHE_TTL
        {
            return Ok((cached.registry.clone(), true));
        }
    }

    let parsed = validate_store_url(registry_url)?;
    let bytes = download_bounded(parsed, REGISTRY_TIMEOUT_SECS, MAX_REGISTRY_BYTES)
        .await
        .map_err(|error| {
            if error.contains("HTTP 404") {
                "远端未找到 registry.json（HTTP 404）：请确认仓库已推送 v* 标签并成功生成 GitHub Release（仓库源需指向 release 中的 registry.json）".to_owned()
            } else {
                error
            }
        })?;
    let trimmed_bytes = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|idx| &bytes[idx..])
        .unwrap_or(&[]);
    if trimmed_bytes.starts_with(b"<") {
        return Err(
            "仓库源返回的是 HTML 网页而非 JSON，请点击右上角「仓库源 → 恢复默认」并确认已发布 GitHub Release"
                .to_owned(),
        );
    }
    let registry: RemoteRegistry = serde_json::from_slice(&bytes)
        .map_err(|error| format!("插件仓库索引 registry.json 解析失败：{error}"))?;

    if registry.schema_version != 1 {
        return Err(format!(
            "不支持的插件仓库索引版本：schemaVersion={}",
            registry.schema_version
        ));
    }

    {
        let state = app.state::<AppState>();
        if let Ok(mut guard) = state.store_cache.lock() {
            *guard = Some(StoreCache {
                url: registry_url.to_owned(),
                fetched_at: Instant::now(),
                registry: registry.clone(),
            });
        }
    }

    Ok((registry, false))
}

async fn download_bounded(
    url: Url,
    timeout_secs: u64,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let redirect_policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            attempt.error("重定向次数过多")
        } else if !is_allowed_store_url(attempt.url()) {
            attempt.error("重定向目标协议不受支持（禁止降级为非安全 HTTP）")
        } else {
            attempt.follow()
        }
    });

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent(concat!("Tao/", env!("CARGO_PKG_VERSION")))
        .redirect(redirect_policy)
        .build()
        .map_err(|error| format!("网络客户端初始化失败：{error}"))?;

    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|error| format!("拉取远端资源失败：{error}"))?;

    if !response.status().is_success() {
        return Err(format!(
            "远端服务器返回错误状态：HTTP {}",
            response.status().as_u16()
        ));
    }

    let mut out = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("读取远端响应流失败：{error}"))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!(
                "远端文件体积超过限制（上限 {} MB）",
                max_bytes / (1024 * 1024)
            ));
        }
        out.extend_from_slice(&chunk);
    }

    Ok(out)
}

fn build_store_items(app: &AppHandle, entries: &[RemotePluginEntry]) -> Vec<StorePluginItem> {
    let state = app.state::<AppState>();
    let host_version = env!("CARGO_PKG_VERSION");

    let user_registry = PluginRegistry::load(&state.user_plugin_dir);
    let builtin_roots: Vec<PathBuf> = state
        .plugin_roots
        .iter()
        .filter(|root| *root != &state.user_plugin_dir)
        .cloned()
        .collect();
    let builtin_registry = PluginRegistry::load_from_roots(&builtin_roots);
    let active_registry = state.plugins.read().ok();

    entries
        .iter()
        .map(|entry| {
            let user_installed = user_registry.get(&entry.id);
            let builtin = builtin_registry.get(&entry.id);
            let installed_plugin = active_registry
                .as_ref()
                .and_then(|reg| reg.get(&entry.id))
                .or(user_installed)
                .or(builtin);

            let installed_version = installed_plugin.map(|plugin| plugin.manifest.version.clone());
            // Prefer the local taoplugin:// icon when already installed so icons render instantaneously offline.
            let preferred_icon = installed_plugin
                .and_then(|plugin| plugin.icon_url.clone())
                .or_else(|| entry.icon_url.clone());

            build_single_store_item(
                entry,
                installed_version,
                preferred_icon,
                user_installed.is_some(),
                builtin.is_some(),
                host_version,
            )
        })
        .collect()
}

fn build_single_store_item(
    entry: &RemotePluginEntry,
    installed_version: Option<String>,
    icon_url: Option<String>,
    is_user_installed: bool,
    is_builtin: bool,
    host_version: &str,
) -> StorePluginItem {
    let incompatible_reason = check_compatibility(entry, host_version);
    let compatible = incompatible_reason.is_none();

    let status = if !compatible {
        "incompatible"
    } else if let Some(ref local_ver) = installed_version {
        if is_remote_newer(&entry.version, local_ver) {
            "update_available"
        } else {
            "installed"
        }
    } else {
        "not_installed"
    };

    StorePluginItem {
        id: entry.id.clone(),
        name: entry.name.clone(),
        version: entry.version.clone(),
        installed_version,
        status,
        compatible,
        incompatible_reason,
        is_user_installed,
        is_builtin,
        description: entry.description.clone(),
        author: entry.author.clone(),
        category: entry
            .category
            .clone()
            .filter(|cat| !cat.trim().is_empty())
            .unwrap_or_else(|| "工具".to_owned()),
        homepage: entry.homepage.clone(),
        keywords: entry.keywords.clone(),
        permissions: entry.permissions.clone(),
        permission_reasons: entry.permission_reasons.clone(),
        network_allow: entry.network_allow.clone(),
        icon_url,
        download_url: entry.download_url.clone(),
        sha256: entry.sha256.clone(),
        size_bytes: entry.size_bytes,
    }
}

fn check_compatibility(entry: &RemotePluginEntry, host_version: &str) -> Option<String> {
    if entry.api_version != 1 {
        return Some(format!(
            "不兼容的插件 API 版本（v{}，当前宿主仅支持 v1）",
            entry.api_version
        ));
    }
    if let Some(min_raw) = entry.min_host_version.as_deref()
        && let (Ok(min_ver), Ok(cur_ver)) = (
            Version::parse(min_raw.trim()),
            Version::parse(host_version.trim()),
        )
        && cur_ver < min_ver
    {
        return Some(format!("需要 Tao v{min_ver} 或更高版本"));
    }
    None
}

fn is_remote_newer(remote_raw: &str, local_raw: &str) -> bool {
    match (
        Version::parse(remote_raw.trim()),
        Version::parse(local_raw.trim()),
    ) {
        (Ok(remote), Ok(local)) => remote > local,
        _ => remote_raw.trim() != local_raw.trim(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_semver_update_and_compatibility_status() {
        let base = RemotePluginEntry {
            id: "com.tao.calc".to_owned(),
            name: "计算稿纸".to_owned(),
            version: "1.2.0".to_owned(),
            api_version: 1,
            min_host_version: Some("0.2.0".to_owned()),
            description: String::new(),
            author: "Tao".to_owned(),
            category: Some("效率".to_owned()),
            homepage: None,
            keywords: vec![],
            permissions: vec![],
            permission_reasons: HashMap::new(),
            network_allow: vec![],
            icon_url: None,
            download_url: "https://example.com/calc.tao".to_owned(),
            sha256: "a".repeat(64),
            size_bytes: 1024,
        };

        let not_installed = build_single_store_item(&base, None, None, false, false, "0.2.0");
        assert_eq!(not_installed.status, "not_installed");

        let update =
            build_single_store_item(&base, Some("1.1.0".to_owned()), None, true, false, "0.2.0");
        assert_eq!(update.status, "update_available");

        let current =
            build_single_store_item(&base, Some("1.2.0".to_owned()), None, true, false, "0.2.0");
        assert_eq!(current.status, "installed");

        let too_old_host = build_single_store_item(&base, None, None, false, false, "0.1.0");
        assert_eq!(too_old_host.status, "incompatible");
        assert!(!too_old_host.compatible);
    }

    #[test]
    fn normalizes_github_repo_and_page_urls_to_latest_registry() {
        let expected =
            "https://github.com/DongXiaojian/tao-plugins/releases/latest/download/registry.json";
        for input in [
            "https://github.com/DongXiaojian/tao-plugins",
            "https://github.com/DongXiaojian/tao-plugins.git",
            "https://github.com/DongXiaojian/tao-plugins/actions",
            "https://github.com/DongXiaojian/tao-plugins/releases",
            "git@github.com:DongXiaojian/tao-plugins.git",
        ] {
            assert_eq!(normalize_registry_url(input).unwrap().as_str(), expected);
        }

        let pinned =
            "https://github.com/DongXiaojian/tao-plugins/releases/download/v0.2.0/registry.json";
        assert_eq!(normalize_registry_url(pinned).unwrap().as_str(), pinned);
    }
}
