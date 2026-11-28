<p align="center">
  <img src="apps/desktop/src-tauri/icons/icon.png" alt="Tao 应用图标" width="128" height="128">
</p>

# Tao · 万物由此入

Tao 是 macOS 优先的键盘启动器。一个全局热键唤出唯一入口，检索应用、命令、文件、剪贴板与插件；插件在同一个入口内运行，`Esc` 即返。

> 道生一，一生二，二生三，三生万物。
> 「道」是品牌的来处；产品只承诺一件事：**出现、完成、消失。**

## 项目状态

| 阶段 | 状态 |
|---|---|
| 视觉与交互方案 | 已完成（v1.0，经 3 位独立评审） |
| 技术架构 | 已定稿（本文档集） |
| 可运行实现 | M0 + M1 核心 + M2 部分 + M3 最小插件切片 |
| 平台验证 | NSPanel 非激活、热键、菜单栏已验证；IME / 多屏 / 焦点需完整人工验收 |
| 发布状态 | 未签名、未公证、未接入 Updater |

- 设计文档：[design/tao-design-spec.html](design/tao-design-spec.html)
- 评审草案：[design/draft.md](design/draft.md)
- 图标概念：[design/icons/](design/icons/)

## 技术栈

- **壳**：Tauri v2（系统 WebView，不打包 Chromium）
- **核心**：Rust stable，Tokio，SQLite（rusqlite）
- **界面**：Vue 3 + TypeScript + Vite + Pinia
- **包管理**：pnpm
- **平台**：macOS 14+；Apple Silicon 优先，Intel 尽力
- **分发**：Developer ID 签名 + 公证 + DMG + Tauri Updater

## v1 范围

- 全局热键、预热门窗、统一搜索、键盘优先
- 应用 / 命令 / 文件 / 剪贴板 / 插件五类结果统一排序
- 剪贴板历史、粘贴（需辅助功能）/ 复制降级、隐私过滤
- Web 插件（面板内 iframe 沙箱、权限代理、本地安装）
- 超级面板（默认关闭，启用时自定义触发键）
- 菜单栏、权限引导、索引状态、设置
- 签名、公证、自动更新、中英双语

## 非目标（v1）

- Windows / Linux
- 账号、云同步、遥测
- 在线插件市场「万物」（v1 仅本地安装与示例插件）
- 独立插件窗口、插件工作台
- 文件预览（v2 再评估）
- 完整兼容 uTools API（只兼容 `plugin.json` 字段）
- AI / 生成式功能

## 文档

| 文档 | 内容 |
|---|---|
| [docs/implementation-status.md](docs/implementation-status.md) | 当前已完成/未完成、已知限制、手动验证步骤 |
| [docs/architecture.md](docs/architecture.md) | 系统架构、模块边界、IPC、搜索、存储、macOS 集成、安全与性能 |
| [docs/plugin-system.md](docs/plugin-system.md) | 插件包格式、manifest、iframe 运行时、权限、桥协议、进程插件（P2） |
| [docs/implementation-plan.md](docs/implementation-plan.md) | v1 范围、M0–M5 里程碑、任务拆解、验收标准、风险 |
| [docs/build-and-release.md](docs/build-and-release.md) | 环境准备、初始化、构建、签名、公证、更新、发布 CI |
| [docs/testing-and-qa.md](docs/testing-and-qa.md) | 测试金字塔、手工 QA 矩阵、性能/安全验收、Beta 门禁 |

## 计划中的仓库结构

```
tao-launcher/
├── apps/
│   └── desktop/                 # Tauri v2 应用（Vue 前端 + src-tauri）
│       ├── src/                 # Vue 3 + TS
│       └── src-tauri/           # crate: tao-desktop（二进制名 tao）
├── crates/
│   ├── tao-core/                # 领域模型、状态、设置、错误
│   ├── tao-search/              # 索引、排序、frecency、拼音
│   ├── tao-platform/            # macOS: 面板、辅助功能、剪贴板、事件
│   └── tao-plugin-host/         # manifest、安装、权限、iframe/进程宿主
├── packages/
│   └── plugin-sdk/              # Web 插件 TypeScript SDK（后续发布）
├── plugins/
│   └── examples/json-format/    # 示例插件
├── design/                      # 视觉/交互方案（现有）
├── docs/                        # 技术文档（本目录）
├── pnpm-workspace.yaml
├── Cargo.toml                   # Rust workspace
└── rust-toolchain.toml
```

命名约定：仓库目录名 `tao-launcher`，产品名 `Tao`，可执行文件 `tao`，应用 crate 为 `tao-desktop`。**不要**把任何 crate 命名为 `tao`——crates.io 上的 `tao` 是 Tauri 的窗口库。

## 快速开始

完整步骤见 [docs/build-and-release.md](docs/build-and-release.md)。当前最小路径：

```bash
pnpm install
# 开发：默认隐藏面板，按 ⌥Space 或菜单栏「打开 Tao」唤起
pnpm dev
# 调试：启动时直接显示面板
TAO_DEV_SHOW=1 pnpm dev
```

前端单独构建：

```bash
pnpm --filter @tao/desktop build
```

## 许可证

本项目采用 [Apache License 2.0](LICENSE)。Copyright 2026 DongXiaojian。
