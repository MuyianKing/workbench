# Workbench

一个跑在 Windows 上的本地开发工作台：管项目、记工作、写笔记、看 AI 用量。
数据都在本机。Tauri 2 + Vue 3 + Rust 写成。

| 首页 —— 可自由布局的工作台 | 工作 —— 按天分组的工作日志 |
|---|---|
| ![首页](docs/assets/首页.png) | ![工作](docs/assets/工作.png) |
| 笔记 —— Markdown 编辑与素材管理 | AI 助手 —— 内置 Agent 到目录干活 |
| ![笔记](docs/assets/笔记.png) | ![AI助手](docs/assets/AI助手.png) |
| TBuddy —— AI 用量与网关账号 | Git —— 只读浏览提交与差异 |
| ![TBuddy](docs/assets/TBuddy.png) | ![Git](docs/assets/Git.png) |
| 邮箱 —— 收发信与通讯录 | |
| ![邮箱](docs/assets/邮箱.png) | |

## 能做什么

选一个项目目录，之后一键装依赖、启动、打包，命令输出在应用内终端里实时可见；按天记工作日志、
用 Markdown 写笔记、请内置的 AI Agent 到指定目录干活、看几款编程工具的 Token 用量。
此外还有首页看板、快捷启动、知识库、技能库、样式参考、截图（含本机取字）与钉图、网速球、蓝牙设备电量、
邮箱、禅道通知、密码备忘、本地视频、Git 只读浏览、ETF 资金流、环境配置、语音识别、远程协助等一整排工具页。

每个功能的实现、边界与数据落在哪儿，见[模块文档](docs/modules/)；
跨模块的通用事实见[功能与架构](docs/features-and-architecture.md)。

## 快速开始

需要 Windows、Node.js、pnpm（版本钉在根 `package.json` 的 `packageManager`）与
Rust stable（`x86_64-pc-windows-msvc`）+ MSVC 生成工具 + Windows SDK。

```bash
pnpm install
pnpm run dev        # 开发态（Rust 后端 + 渲染层热更新）
pnpm test           # Vitest 单元测试（域包 + 桌面渲染层 + 网页控制端，一条进程跑全量）
pnpm run typecheck  # 类型检查
pnpm run dist       # 打包出 NSIS 安装包
```

其余命令与环境前置见[功能与架构·开发](docs/features-and-architecture.md#开发)；
本机打包见[功能与架构·打包](docs/features-and-architecture.md#打包)，发版流程见[发版](docs/dev-notes/releasing.md)。

## 文档

- [功能与架构](docs/features-and-architecture.md)：入口（模块索引、技术栈、开发与打包），正文三份 ——
  [功能](docs/features.md)、[数据与隐私](docs/privacy.md)、[目录结构](docs/directory.md)
- [模块文档](docs/modules/)：每个模块一份，「约束」开头的红线是不能破的规矩，下面按主题分节、后面是实现细节
- [开发笔记](docs/dev-notes/)：构建性能、浏览器验证、发版等动手方法
- [AGENTS.md](AGENTS.md)：给 AI 编码 Agent 看的工程约束（跨模块红线 + 模块索引）
- [CHANGELOG.md](CHANGELOG.md)：每个版本的变更记录
