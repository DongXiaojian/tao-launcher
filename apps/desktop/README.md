# Tao desktop

Tauri v2 + Vue 3 + TypeScript 的桌面宿主。

```bash
pnpm install
pnpm --filter @tao/desktop tauri dev
```

- 根目录文档：`../../docs/`
- 视觉方案：`../../design/tao-design-spec.html`
- 应用默认隐藏，使用全局热键 `⌥Space` 或菜单栏「打开 Tao」唤起。
- 开发期可设置 `TAO_DEV_SHOW=1` 在启动时直接显示面板（M0 调试用）。
