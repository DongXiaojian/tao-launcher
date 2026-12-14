<script setup lang="ts">
import { onMounted, onUnmounted, ref } from "vue";
import {
  clearClipboardHistory,
  executeItem,
  fetchSettings,
  openAccessibilitySettings,
  resetAppUsageStats,
  updateSettings,
} from "../lib/ipc";
import type { SettingsPatch, SettingsSnapshot, ThemeMode } from "../types";

type SettingsSection = "general" | "clipboard" | "plugins" | "system";
type HotkeyField = "launcherHotkey" | "clipboardHotkey";

const DEFAULT_LAUNCHER_HOTKEY = "Alt+Space";
const DEFAULT_CLIPBOARD_HOTKEY = "Alt+Shift+KeyV";

const MODIFIER_CODES = new Set([
  "ShiftLeft",
  "ShiftRight",
  "ControlLeft",
  "ControlRight",
  "AltLeft",
  "AltRight",
  "MetaLeft",
  "MetaRight",
  "CapsLock",
]);

const ALLOWED_SPECIAL_CODES = new Set([
  "Space",
  "Backquote",
  "Minus",
  "Equal",
  "BracketLeft",
  "BracketRight",
  "Backslash",
  "Semicolon",
  "Quote",
  "Comma",
  "Period",
  "Slash",
]);

const emit = defineEmits<{
  close: [];
  "open-store": [];
}>();

const activeSection = ref<SettingsSection>("general");
const snapshot = ref<SettingsSnapshot | null>(null);
const loading = ref(true);
const saving = ref(false);
const errorMessage = ref("");
const recordingField = ref<HotkeyField | null>(null);
const registryInput = ref("");

const confirmClearClip = ref(false);
const confirmResetUsage = ref(false);
const toastMessage = ref("");

let confirmClipTimer: ReturnType<typeof setTimeout> | undefined;
let confirmUsageTimer: ReturnType<typeof setTimeout> | undefined;
let toastTimer: ReturnType<typeof setTimeout> | undefined;
let unmounted = false;

function showToast(message: string) {
  window.clearTimeout(toastTimer);
  toastMessage.value = message;
  toastTimer = window.setTimeout(() => {
    toastMessage.value = "";
  }, 2_000);
}

function formatHotkeyTokens(raw: string): string[] {
  return raw
    .split("+")
    .map((part) => part.trim())
    .filter(Boolean)
    .map((token) => {
      const upper = token.toUpperCase();
      if (upper === "COMMAND" || upper === "CMD" || upper === "SUPER") return "⌘";
      if (upper === "ALT" || upper === "OPTION") return "⌥";
      if (upper === "CONTROL" || upper === "CTRL") return "⌃";
      if (upper === "SHIFT") return "⇧";
      if (upper === "SPACE") return "Space";
      if (upper.startsWith("KEY") && token.length === 4) return token.slice(3).toUpperCase();
      if (upper.startsWith("DIGIT") && token.length === 6) return token.slice(5);
      if (upper === "BACKQUOTE") return "`";
      if (upper === "COMMA") return ",";
      if (upper === "PERIOD") return ".";
      if (upper === "SLASH") return "/";
      if (upper === "SEMICOLON") return ";";
      if (upper === "QUOTE") return "'";
      if (upper === "BRACKETLEFT") return "[";
      if (upper === "BRACKETRIGHT") return "]";
      if (upper === "BACKSLASH") return "\\";
      if (upper === "MINUS") return "-";
      if (upper === "EQUAL") return "=";
      return token;
    });
}

function isSupportedHotkeyCode(code: string): boolean {
  if (/^Key[A-Z]$/.test(code)) return true;
  if (/^Digit[0-9]$/.test(code)) return true;
  if (/^F([1-9]|1[0-2])$/.test(code)) return true;
  return ALLOWED_SPECIAL_CODES.has(code);
}

function buildHotkeyString(event: KeyboardEvent): string | null {
  if (MODIFIER_CODES.has(event.code)) return null;
  if (!isSupportedHotkeyCode(event.code)) return null;

  const mods: string[] = [];
  if (event.ctrlKey) mods.push("Control");
  if (event.altKey) mods.push("Alt");
  if (event.shiftKey) mods.push("Shift");
  if (event.metaKey) mods.push("Command");

  if (mods.length === 0) return null;
  return [...mods, event.code].join("+");
}

async function loadSnapshot(silent = false) {
  if (!silent) loading.value = true;
  try {
    const next = await fetchSettings();
    if (unmounted) return;
    snapshot.value = next;
    registryInput.value = next.registryUrl;
    errorMessage.value = "";
  } catch (error) {
    if (!unmounted) errorMessage.value = String(error);
  } finally {
    if (!unmounted) loading.value = false;
  }
}

async function patchSettings(patch: SettingsPatch, successToast?: string) {
  if (saving.value) return;
  saving.value = true;
  errorMessage.value = "";
  try {
    const next = await updateSettings(patch);
    if (unmounted) return;
    snapshot.value = next;
    if (patch.registryUrl !== undefined) {
      registryInput.value = next.registryUrl;
    }
    if (successToast) showToast(successToast);
  } catch (error) {
    if (!unmounted) errorMessage.value = String(error);
  } finally {
    if (!unmounted) saving.value = false;
  }
}

function toggleRecording(field: HotkeyField) {
  errorMessage.value = "";
  recordingField.value = recordingField.value === field ? null : field;
}

function resetHotkey(field: HotkeyField) {
  recordingField.value = null;
  const fallback =
    field === "launcherHotkey"
      ? DEFAULT_LAUNCHER_HOTKEY
      : DEFAULT_CLIPBOARD_HOTKEY;
  void patchSettings(
    { [field]: fallback },
    field === "launcherHotkey" ? "已恢复默认唤起热键" : "已恢复默认剪贴板热键",
  );
}

function onThemeSelect(theme: ThemeMode) {
  void patchSettings({ theme }, "外观主题已更新");
}

function onIdleRowsSelect(rows: number) {
  void patchSettings({ idleAppRows: rows }, `默认态已设为 ${rows} 行应用`);
}

function onAutostartToggle() {
  if (!snapshot.value) return;
  const next = !snapshot.value.launchAtLogin;
  void patchSettings(
    { launchAtLogin: next },
    next ? "已开启开机自启动" : "已关闭开机自启动",
  );
}

function onHideOnBlurToggle() {
  if (!snapshot.value) return;
  const next = !snapshot.value.settings.hideOnBlur;
  void patchSettings(
    { hideOnBlur: next },
    next ? "已开启点击外部自动隐藏" : "已关闭点击外部自动隐藏",
  );
}

function onSmartPluginInferenceToggle() {
  if (!snapshot.value) return;
  const next = !snapshot.value.settings.smartPluginInference;
  void patchSettings(
    { smartPluginInference: next },
    next ? "已开启智能推断插件" : "已关闭智能推断插件",
  );
}

function onClipboardToggle() {
  if (!snapshot.value) return;
  const next = !snapshot.value.settings.clipboardEnabled;
  void patchSettings(
    { clipboardEnabled: next },
    next ? "已恢复剪贴板历史记录" : "已暂停剪贴板历史记录",
  );
}

async function onClearClipboardClick() {
  if (!confirmClearClip.value) {
    confirmClearClip.value = true;
    window.clearTimeout(confirmClipTimer);
    confirmClipTimer = window.setTimeout(() => {
      confirmClearClip.value = false;
    }, 3_500);
    return;
  }

  confirmClearClip.value = false;
  window.clearTimeout(confirmClipTimer);
  saving.value = true;
  errorMessage.value = "";
  try {
    const next = await clearClipboardHistory();
    if (!unmounted) {
      snapshot.value = next;
      showToast("已清空剪贴板历史");
    }
  } catch (error) {
    if (!unmounted) errorMessage.value = String(error);
  } finally {
    if (!unmounted) saving.value = false;
  }
}

async function onResetUsageClick() {
  if (!confirmResetUsage.value) {
    confirmResetUsage.value = true;
    window.clearTimeout(confirmUsageTimer);
    confirmUsageTimer = window.setTimeout(() => {
      confirmResetUsage.value = false;
    }, 3_500);
    return;
  }

  confirmResetUsage.value = false;
  window.clearTimeout(confirmUsageTimer);
  saving.value = true;
  errorMessage.value = "";
  try {
    const next = await resetAppUsageStats();
    if (!unmounted) {
      snapshot.value = next;
      showToast("已重置应用使用热度统计");
    }
  } catch (error) {
    if (!unmounted) errorMessage.value = String(error);
  } finally {
    if (!unmounted) saving.value = false;
  }
}

async function onSaveRegistry(reset = false) {
  await patchSettings(
    { registryUrl: reset ? "" : registryInput.value.trim() },
    reset ? "已恢复默认插件仓库源" : "插件仓库源已保存",
  );
}

async function onReloadPlugins() {
  errorMessage.value = "";
  try {
    await executeItem("cmd:reload-plugins");
    await loadSnapshot(true);
    showToast("插件目录已重新扫描");
  } catch (error) {
    errorMessage.value = String(error);
  }
}

async function onOpenPluginsDir() {
  errorMessage.value = "";
  try {
    await executeItem("cmd:open-plugins-dir");
  } catch (error) {
    errorMessage.value = String(error);
  }
}

async function onReindexApps() {
  saving.value = true;
  errorMessage.value = "";
  try {
    await executeItem("cmd:reindex");
    await loadSnapshot(true);
    showToast("应用与插件索引已刷新");
  } catch (error) {
    errorMessage.value = String(error);
  } finally {
    saving.value = false;
  }
}

async function onOpenAccessibility() {
  errorMessage.value = "";
  try {
    await openAccessibilitySettings();
  } catch (error) {
    errorMessage.value = String(error);
  }
}

function onWindowFocus() {
  void loadSnapshot(true);
}

function onKeydown(event: KeyboardEvent) {
  if (event.isComposing) return;

  if (recordingField.value) {
    event.preventDefault();
    event.stopPropagation();
    if (event.key === "Escape") {
      recordingField.value = null;
      return;
    }
    if (MODIFIER_CODES.has(event.code)) {
      return;
    }
    const combo = buildHotkeyString(event);
    if (!combo) {
      errorMessage.value =
        "请按下包含至少一个修饰键（⌘ / ⌥ / ⌃ / ⇧）与字母、数字、空格或功能键的组合";
      return;
    }
    const field = recordingField.value;
    recordingField.value = null;
    void patchSettings(
      { [field]: combo },
      field === "launcherHotkey" ? "已更新唤起热键" : "已更新剪贴板热键",
    );
    return;
  }

  if (event.key === "Escape") {
    event.preventDefault();
    event.stopPropagation();
    emit("close");
  }
}

onMounted(() => {
  window.addEventListener("keydown", onKeydown, true);
  window.addEventListener("focus", onWindowFocus);
  void loadSnapshot(false);
});

onUnmounted(() => {
  unmounted = true;
  window.removeEventListener("keydown", onKeydown, true);
  window.removeEventListener("focus", onWindowFocus);
  window.clearTimeout(confirmClipTimer);
  window.clearTimeout(confirmUsageTimer);
  window.clearTimeout(toastTimer);
});
</script>

<template>
  <section class="settings-view">
    <header class="plugin-header" data-tauri-drag-region="deep">
      <button
        class="plugin-back"
        type="button"
        aria-label="返回搜索"
        @click="emit('close')"
      >
        <svg class="stroke-icon" aria-hidden="true">
          <use href="#i-back" />
        </svg>
      </button>
      <span class="plugin-name">设置</span>
      <span class="plugin-meta">
        <span v-if="snapshot">v{{ snapshot.version }}</span>
        <kbd>⎋</kbd>
      </span>
    </header>

    <div v-if="errorMessage" class="error-banner" role="alert">
      {{ errorMessage }}
    </div>

    <div class="settings-stage">
      <nav class="settings-nav" aria-label="设置分类">
        <button
          class="settings-nav-item"
          :class="{ 'is-active': activeSection === 'general' }"
          type="button"
          @click="activeSection = 'general'"
        >
          常规与热键
        </button>
        <button
          class="settings-nav-item"
          :class="{ 'is-active': activeSection === 'clipboard' }"
          type="button"
          @click="activeSection = 'clipboard'"
        >
          剪贴板
        </button>
        <button
          class="settings-nav-item"
          :class="{ 'is-active': activeSection === 'plugins' }"
          type="button"
          @click="activeSection = 'plugins'"
        >
          插件与仓库
        </button>
        <button
          class="settings-nav-item"
          :class="{ 'is-active': activeSection === 'system' }"
          type="button"
          @click="activeSection = 'system'"
        >
          权限与数据
        </button>
      </nav>

      <div class="settings-content">
        <div v-if="loading || !snapshot" class="empty">正在加载设置…</div>

        <!-- 1. General & Hotkeys -->
        <template v-else-if="activeSection === 'general'">
          <div class="settings-group">
            <h3 class="settings-group-title">全局快捷键</h3>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">唤起主面板</span>
                <span class="settings-desc">在任意应用或全屏空间随时唤起/隐藏 Tao</span>
                <span
                  v-if="snapshot.launcherHotkeyError"
                  class="settings-inline-warn"
                >
                  {{ snapshot.launcherHotkeyError }}
                </span>
              </div>
              <div class="settings-row-control">
                <button
                  class="hotkey-recorder"
                  :class="{ 'is-recording': recordingField === 'launcherHotkey' }"
                  type="button"
                  :disabled="saving"
                  @click="toggleRecording('launcherHotkey')"
                >
                  <template v-if="recordingField === 'launcherHotkey'">
                    请按下组合键…
                  </template>
                  <template v-else>
                    <kbd
                      v-for="(token, idx) in formatHotkeyTokens(
                        snapshot.settings.launcherHotkey,
                      )"
                      :key="idx"
                    >
                      {{ token }}
                    </kbd>
                  </template>
                </button>
                <button
                  v-if="snapshot.settings.launcherHotkey !== DEFAULT_LAUNCHER_HOTKEY"
                  class="store-btn"
                  type="button"
                  :disabled="saving"
                  @click="resetHotkey('launcherHotkey')"
                >
                  默认
                </button>
              </div>
            </div>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">剪贴板历史</span>
                <span class="settings-desc">一键直达剪贴板历史搜索范围</span>
                <span
                  v-if="snapshot.clipboardHotkeyError"
                  class="settings-inline-warn"
                >
                  {{ snapshot.clipboardHotkeyError }}
                </span>
              </div>
              <div class="settings-row-control">
                <button
                  class="hotkey-recorder"
                  :class="{ 'is-recording': recordingField === 'clipboardHotkey' }"
                  type="button"
                  :disabled="saving"
                  @click="toggleRecording('clipboardHotkey')"
                >
                  <template v-if="recordingField === 'clipboardHotkey'">
                    请按下组合键…
                  </template>
                  <template v-else>
                    <kbd
                      v-for="(token, idx) in formatHotkeyTokens(
                        snapshot.settings.clipboardHotkey,
                      )"
                      :key="idx"
                    >
                      {{ token }}
                    </kbd>
                  </template>
                </button>
                <button
                  v-if="
                    snapshot.settings.clipboardHotkey !== DEFAULT_CLIPBOARD_HOTKEY
                  "
                  class="store-btn"
                  type="button"
                  :disabled="saving"
                  @click="resetHotkey('clipboardHotkey')"
                >
                  默认
                </button>
              </div>
            </div>
          </div>

          <div class="settings-group">
            <h3 class="settings-group-title">外观与启动</h3>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">外观主题</span>
                <span class="settings-desc">同步作用于主面板与所有原生插件视图</span>
              </div>
              <div class="settings-segmented" role="radiogroup" aria-label="外观主题">
                <button
                  class="settings-seg-btn"
                  :class="{ 'is-active': snapshot.settings.theme === 'system' }"
                  type="button"
                  @click="onThemeSelect('system')"
                >
                  跟随系统
                </button>
                <button
                  class="settings-seg-btn"
                  :class="{ 'is-active': snapshot.settings.theme === 'dark' }"
                  type="button"
                  @click="onThemeSelect('dark')"
                >
                  深色
                </button>
                <button
                  class="settings-seg-btn"
                  :class="{ 'is-active': snapshot.settings.theme === 'light' }"
                  type="button"
                  @click="onThemeSelect('light')"
                >
                  浅色
                </button>
              </div>
            </div>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">默认展示应用行数</span>
                <span class="settings-desc">空搜索状态下的常用应用宫格行数（每行 8 个）</span>
              </div>
              <div
                class="settings-segmented"
                role="radiogroup"
                aria-label="默认展示应用行数"
              >
                <button
                  v-for="rows in [2, 3, 4]"
                  :key="rows"
                  class="settings-seg-btn"
                  :class="{ 'is-active': snapshot.settings.idleAppRows === rows }"
                  type="button"
                  @click="onIdleRowsSelect(rows)"
                >
                  {{ rows }} 行
                </button>
              </div>
            </div>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">智能推断插件</span>
                <span class="settings-desc">输入算式、JSON、IP 网段或英文等内容时，自动推荐最相关的已安装插件</span>
              </div>
              <button
                class="settings-switch"
                :class="{ 'is-on': snapshot.settings.smartPluginInference }"
                type="button"
                role="switch"
                :aria-checked="snapshot.settings.smartPluginInference"
                :disabled="saving"
                @click="onSmartPluginInferenceToggle"
              >
                <span class="settings-switch-knob" />
              </button>
            </div>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">点击外部自动隐藏</span>
                <span class="settings-desc">点击桌面或其他应用窗口时自动收起 Tao 面板</span>
              </div>
              <button
                class="settings-switch"
                :class="{ 'is-on': snapshot.settings.hideOnBlur }"
                type="button"
                role="switch"
                :aria-checked="snapshot.settings.hideOnBlur"
                :disabled="saving"
                @click="onHideOnBlurToggle"
              >
                <span class="settings-switch-knob" />
              </button>
            </div>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">登录时自动启动</span>
                <span class="settings-desc">通过 macOS LaunchAgent 在登录系统后静默启动 Tao</span>
              </div>
              <button
                class="settings-switch"
                :class="{ 'is-on': snapshot.launchAtLogin }"
                type="button"
                role="switch"
                :aria-checked="snapshot.launchAtLogin"
                :disabled="saving"
                @click="onAutostartToggle"
              >
                <span class="settings-switch-knob" />
              </button>
            </div>
          </div>
        </template>

        <!-- 2. Clipboard -->
        <template v-else-if="activeSection === 'clipboard'">
          <div class="settings-group">
            <h3 class="settings-group-title">剪贴板历史</h3>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">
                  记录剪贴板文本
                  <span
                    class="settings-pill"
                    :class="
                      snapshot.settings.clipboardEnabled ? 'is-ok' : 'is-warn'
                    "
                  >
                    {{ snapshot.settings.clipboardEnabled ? "记录中" : "已暂停" }}
                  </span>
                </span>
                <span class="settings-desc">
                  自动忽略密码管理器等隐私条目，暂停时不会写入新记录
                </span>
              </div>
              <button
                class="settings-switch"
                :class="{ 'is-on': snapshot.settings.clipboardEnabled }"
                type="button"
                role="switch"
                :aria-checked="snapshot.settings.clipboardEnabled"
                :disabled="saving"
                @click="onClipboardToggle"
              >
                <span class="settings-switch-knob" />
              </button>
            </div>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">历史保留期限</span>
                <span class="settings-desc">超出保留期的旧记录会在后台自动清理</span>
              </div>
              <div class="settings-segmented">
                <button
                  v-for="opt in [
                    { label: '7 天', value: 7 },
                    { label: '30 天', value: 30 },
                    { label: '90 天', value: 90 },
                    { label: '永久', value: 0 },
                  ]"
                  :key="opt.value"
                  class="settings-seg-btn"
                  :class="{
                    'is-active':
                      snapshot.settings.clipboardRetentionDays === opt.value,
                  }"
                  type="button"
                  @click="
                    patchSettings(
                      { clipboardRetentionDays: opt.value },
                      `保留期已设为${opt.label}`,
                    )
                  "
                >
                  {{ opt.label }}
                </button>
              </div>
            </div>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">最大保留条数</span>
                <span class="settings-desc">达到上限后按时间顺序淘汰最早的记录</span>
              </div>
              <div class="settings-segmented">
                <button
                  v-for="limit in [200, 500, 1000]"
                  :key="limit"
                  class="settings-seg-btn"
                  :class="{
                    'is-active': snapshot.settings.clipboardMaxItems === limit,
                  }"
                  type="button"
                  @click="
                    patchSettings(
                      { clipboardMaxItems: limit },
                      `最大条数已设为 ${limit} 条`,
                    )
                  "
                >
                  {{ limit }} 条
                </button>
              </div>
            </div>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">清空剪贴板历史</span>
                <span class="settings-desc">
                  当前本地已保存 {{ snapshot.clipboardCount }} 条剪贴板文本记录
                </span>
              </div>
              <button
                class="store-btn store-btn-danger"
                type="button"
                :disabled="saving || snapshot.clipboardCount === 0"
                @click="onClearClipboardClick"
              >
                {{ confirmClearClip ? "再次点击确认清空" : "清空全部" }}
              </button>
            </div>
          </div>
        </template>

        <!-- 3. Plugins & Registry -->
        <template v-else-if="activeSection === 'plugins'">
          <div class="settings-group">
            <h3 class="settings-group-title">远端插件仓库源</h3>

            <div class="settings-stack-row">
              <div class="settings-row-info">
                <span class="settings-label">索引地址（registry.json 或 GitHub 仓库）</span>
                <span class="settings-desc">
                  支持直接填写 GitHub 仓库地址或自定义镜像源，保存后商店自动生效
                </span>
              </div>
              <div class="settings-input-line">
                <input
                  v-model="registryInput"
                  class="store-source-input"
                  type="url"
                  placeholder="https://github.com/owner/repo 或 https://.../registry.json"
                  spellcheck="false"
                  @keydown.enter.prevent="onSaveRegistry(false)"
                />
                <button
                  class="store-btn store-btn-primary"
                  type="button"
                  :disabled="saving"
                  @click="onSaveRegistry(false)"
                >
                  保存
                </button>
                <button
                  v-if="snapshot.registryUrl !== snapshot.defaultRegistryUrl"
                  class="store-btn"
                  type="button"
                  :disabled="saving"
                  @click="onSaveRegistry(true)"
                >
                  恢复默认
                </button>
              </div>
            </div>
          </div>

          <div class="settings-group">
            <h3 class="settings-group-title">本地插件管理</h3>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">
                  已加载插件：{{ snapshot.pluginCount }} 个
                </span>
                <span class="settings-desc">
                  包含内置示例与本地用户插件目录中的扩展
                </span>
              </div>
              <div class="settings-row-control">
                <button
                  class="store-btn store-btn-primary"
                  type="button"
                  @click="emit('open-store')"
                >
                  打开插件商店
                </button>
                <button
                  class="store-btn"
                  type="button"
                  @click="onReloadPlugins"
                >
                  重载插件
                </button>
                <button
                  class="store-btn"
                  type="button"
                  @click="onOpenPluginsDir"
                >
                  打开目录
                </button>
              </div>
            </div>
          </div>
        </template>

        <!-- 4. Permissions & Data -->
        <template v-else>
          <div class="settings-group">
            <h3 class="settings-group-title">系统权限</h3>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">
                  辅助功能（Accessibility）
                  <span
                    class="settings-pill"
                    :class="snapshot.accessibilityGranted ? 'is-ok' : 'is-warn'"
                  >
                    {{ snapshot.accessibilityGranted ? "已授权" : "未授权" }}
                  </span>
                </span>
                <span class="settings-desc">
                  用于剪贴板历史回车时自动向原应用发送 ⌘V 粘贴；未授权时自动降级为仅复制
                </span>
              </div>
              <div class="settings-row-control">
                <button
                  class="store-btn store-btn-primary"
                  type="button"
                  @click="onOpenAccessibility"
                >
                  前往系统设置
                </button>
                <button
                  class="store-btn"
                  type="button"
                  @click="loadSnapshot(true)"
                >
                  重新检测
                </button>
              </div>
            </div>
          </div>

          <div class="settings-group">
            <h3 class="settings-group-title">索引与本地数据</h3>

            <div class="settings-metrics">
              <div class="settings-metric-card">
                <span class="settings-metric-value">{{ snapshot.appCount }}</span>
                <span class="settings-metric-label">已索引应用</span>
              </div>
              <div class="settings-metric-card">
                <span class="settings-metric-value">
                  {{ snapshot.pluginCount }}
                </span>
                <span class="settings-metric-label">已加载插件</span>
              </div>
              <div class="settings-metric-card">
                <span class="settings-metric-value">
                  {{ snapshot.clipboardCount }}
                </span>
                <span class="settings-metric-label">剪贴板记录</span>
              </div>
              <div class="settings-metric-card">
                <span class="settings-metric-value">v{{ snapshot.version }}</span>
                <span class="settings-metric-label">Tao 版本</span>
              </div>
            </div>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">重新扫描应用与插件</span>
                <span class="settings-desc">手动立即刷新应用索引、图标与本地插件列表</span>
              </div>
              <button
                class="store-btn"
                type="button"
                :disabled="saving"
                @click="onReindexApps"
              >
                重新索引
              </button>
            </div>

            <div class="settings-row">
              <div class="settings-row-info">
                <span class="settings-label">重置应用使用热度</span>
                <span class="settings-desc">清空 Tao 记录的应用启动频次，恢复系统默认热度排序</span>
              </div>
              <button
                class="store-btn store-btn-danger"
                type="button"
                :disabled="saving"
                @click="onResetUsageClick"
              >
                {{ confirmResetUsage ? "再次点击确认重置" : "重置热度" }}
              </button>
            </div>
          </div>
        </template>
      </div>

      <Transition name="toast-fade">
        <div v-if="toastMessage" class="plugin-toast" role="status">
          {{ toastMessage }}
        </div>
      </Transition>
    </div>
  </section>
</template>
