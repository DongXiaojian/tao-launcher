# M0 平台 Spike 记录

- 日期：2026-11-26
- 环境：macOS 15.7.4（24G517）、Apple Silicon、Rust 1.90、Node 22.22、pnpm 9.15.1、Tauri 2.12.7
- 目标：验证非激活面板、菜单栏常驻、全局热键、焦点恢复与中文 IME 的可行性
- 关联：[技术架构](architecture.md) · [实施计划](implementation-plan.md) · [视觉/交互方案](../design/tao-design-spec.html)

---

## 1. 结论

| 项 | 结果 | 说明 |
|---|---|---|
| NSPanel 非激活 | ✅ 通过 | `tauri-nspanel` 2.1.1；窗口显示时前台应用仍是 iTerm2，未激活 Tao |
| 顶部居中定位 | ✅ 通过 | 760×520；X≈1124，Y≈271（16% 屏高），layer 25 |
| 菜单栏常驻 | ✅ 通过 | 无 Dock；template 图标 + 「打开 Tao / 退出 Tao」菜单 |
| 全局热键 | ✅ 注册成功 | `⌥Space`；日志无注册失败；合成按键受 Accessibility 限制，需人工按一次确认 |
| 焦点恢复 | 🟡 已实现，待人工验证 | 显示前记录前台应用 pid；Esc/热键关闭时 `NSRunningApplication.activate` |
| 中文 IME | 🟡 待人工验证 | composition 守卫已实现；候选窗与面板层级的组合需真机测试 |
| 全屏 Space | 🟡 待人工验证 | 已设置 `canJoinAllSpaces + fullScreenAuxiliary`；需在 Safari/Xcode 全屏下确认 |

> 当前 app 只有一个 Accessory 激活策略 + NSPanel；显示面板不会激活 Tao，也不会把用户从当前应用切走。

---

## 2. 采用的实现

### 2.1 面板

依赖：

```toml
tauri-nspanel = "2.1.1"

tauri = { version = "2", features = ["tray-icon", "image-png"] }
tauri-plugin-global-shortcut = "2"
tauri-plugin-single-instance = "2"
```

面板类：

```rust
tauri_panel! {
    panel!(LauncherPanel {
        config: {
            can_become_key_window: true,
            can_become_main_window: false,
            is_floating_panel: true
        }
    })
}
```

转换与配置：

```rust
let panel = window.to_panel::<LauncherPanel>()?;
panel.add_style_mask(StyleMask::empty().nonactivating_panel().value())?;
panel.set_level(PanelLevel::Status.value());
panel.set_collection_behavior(
    CollectionBehavior::new()
        .can_join_all_spaces()
        .full_screen_auxiliary()
        .value(),
);
panel.set_hides_on_deactivate(false);
panel.set_released_when_closed(false);
```

关键点：

- `NonactivatingPanel` 防止 app 被激活；
- `can_become_key_window: true` 允许输入，但不激活整个应用；
- `hides_on_deactivate(false)` 必须设置，NSPanel 默认会在应用失活时隐藏；
- `full_screen_auxiliary` 用于全屏应用之上；
- `PanelLevel::Status`（25）确保在全屏、普通窗口之上；窗口位置避开菜单栏。

### 2.2 显示/隐藏

- 显示：`panel.show_and_make_key()`（不使用 `show()` + `set_focus()`，避免先 blur 再 key 的闪烁）。
- 隐藏：`panel.hide()`。
- 显示前记录 `NSWorkspace.frontmostApplication().processIdentifier()`。
- 显式关闭（Esc / 热键 / 菜单）恢复该 pid；因点击其他应用而失焦时不恢复，避免抢回焦点。
- 记录前台 pid 时排除 Tao 自身（`std::process::id()`）。

### 2.3 菜单栏

- `LSUIElement = true` + `ActivationPolicy::Accessory`：无 Dock。
- 托盘图标使用 `tray-template.png`（纯黑 alpha），`icon_as_template(true)`。
- 菜单项：打开 Tao、退出 Tao；后续补设置、权限状态、检查更新。

### 2.4 单实例

```rust
.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
    show_panel(app);
}))
```

第二次启动应用会唤起已有面板，不再创建第二个菜单栏实例。

### 2.5 开发调试

- 默认启动隐藏，按 `⌥Space` 或菜单栏「打开 Tao」。
- `TAO_DEV_SHOW=1`：启动时直接显示面板；同时跳过失焦自动隐藏，便于调试。
- 搜索命令在 debug 构建输出查询与结果数（不记录内容到发布日志）。

---

## 3. 验证记录

启动日志（节选）：

```text
Info Watching .../apps/desktop/src-tauri
Running `.../target/debug/tao-desktop`
Tao: indexed N applications
Tao: search "" -> N items
```

窗口列表：

```text
22806 | tao-desktop | 760×520 | X=1124, Y=271 | layer=25
22807 | tao-desktop | 34×24   | 菜单栏托盘
```

前台应用检查（面板显示时）：

```text
frontmost: iTerm2 | com.googlecode.iterm2 | pid=97403
```

说明面板没有抢焦点。

---

## 4. 未完成/待人工验证

1. **中文 IME**：用系统拼音、搜狗/微信输入法在面板内输入中文；确认候选窗不消失、Enter 只提交候选、Esc 只取消组合。
2. **全屏 Space**：Safari 全屏、Xcode 全屏、全屏视频下按热键；确认不切 Space 且面板可见。
3. **焦点恢复**：从 Safari 唤起 → Esc 关闭；确认焦点回到 Safari，而不是 Finder/iTerm。
4. **多显示器**：不同缩放、拔插显示器后定位正确。
5. **热键**：人工按 `⌥Space` 确认切换；检查与 IntelliJ/其他启动器冲突。
6. **菜单栏图标**：浅色/深色菜单栏下 template 渲染正确。

## 5. 下一步

- M1：应用索引、拼音匹配、执行应用、命令项、frecency/持久化、设置壳。
- 补 M0 的人工验证项；如有问题优先修 NSPanel/IME。
- 记录到 [implementation-plan.md](implementation-plan.md) 的 M0 出口条件。
