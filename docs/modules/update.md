# 应用内更新

## 约束

关键落点：`apps/desktop/src-tauri/src/update.rs`（两条命令与进度事件）、
`apps/desktop/src-tauri/tauri.conf.json` 的 `plugins.updater`、
`apps/desktop/src/renderer/src/stores/update.ts`、`components/settings/AboutPane.vue`、
`.github/workflows/release.yml` 的签名与 `latest.json` 步骤。
跨模块通用事实见 [features-and-architecture.md](../features-and-architecture.md)，红线见 [AGENTS.md](../../AGENTS.md)。

- **用官方 `tauri-plugin-updater`**（不自研下载器）：它会拉进 `reqwest + rustls/ring + hyper/tokio` 这套 HTTP 栈，
  是 AGENTS.md §1 里知情同意的依赖例外（实测 release exe 约 +1.65MB）；插件默认的 `zip` feature 关掉
  （只给 Tauri v1 压缩包用，Windows NSIS 不需要）。
- **端点与公钥钉死在 `tauri.conf.json` 的 `plugins.updater`**：端点只读
  `https://github.com/MuyianKing/workbench/releases/latest/download/latest.json`（GitHub 的 latest 通道，预发布不会顶掉它）；
  公钥是 minisign 公钥，**私钥不入库**（只在发布 CI 的 Secret 里）。
- **`requireSignedVersion: true`**：`latest.json` 的 `version` 必须与签名 trusted comment 里的版本一致；
  签名时必须带 `--app-version <VERSION>`。
- **更新签名必须在 SignPath 替换安装包之后做**：Authenticode 会改写字节，先签 minisign 再送签会让客户端验签失败。
  `bundle.createUpdaterArtifacts` 故意不打开（默认 false）：由 release.yml 对最终安装包手动 `tauri signer sign`，
  这样本地无密钥也能 `pnpm run dist`，且签名覆盖最终字节。
- **Windows 安装方式**：`installMode: passive`（NSIS 进度条，不是全静默）；release 档 `requireAdministrator` 且安装器
  perMachine，由提权进程 ShellExecuteW 拉起安装器不再弹 UAC；安装器带 `/UPDATE /R`，装完自动重启应用。
- **覆盖安装前先停 `WorkbenchRemote` 服务**（`nsis-hooks.nsh` 的 `NSIS_HOOK_PREINSTALL`，装完 `NSIS_HOOK_POSTINSTALL` 拉起）：
  该服务监督的无界面被控端 `--remote-host` 与服务工作进程都是同目录下的 `workbench.exe`（SYSTEM 身份），
  关掉主界面也会被服务立刻拉回来，Restart Manager 关不掉它们，不先停服务安装器会报「无法终止 Workbench」；
  停止用 `net stop`（等 SCM 报 STOPPED，服务循环会先结束无界面宿主），不能用 `sc stop`（立即返回、文件仍被占）。
- **开发版（Rust `cfg(dev)` / 渲染层 `import.meta.env.DEV`）不检查也不安装**：`tauri dev` 的 exe 在 `target/debug`，
  更新器会把它当成安装目录。
- **失败与「没有新版」分开**：`update_check` 已是最新回 `Ok(None)`，网络 / 验签 / 清单错误回 `Err(中文原因)`；
  静默检查失败只写控制台（不弹窗、不写 `error`），手动检查与安装失败在关于页显示。
- **每次启动都静默检查一次**（开发态跳过）：发现新版只在设置 → 关于显示详情，并在顶栏设置按钮右上角亮一颗主题色小圆点
  （不弹提示条、不打断）；点该设置按钮直接带到「关于」那一屏（`openSettingsDialog('about')`）。
  最近一次查到的可用更新落设置 `lastUpdateRelease`（本机数据文件，不进 theme.json / 不同步），
  启动时先把这份恢复出来（版本已不比当前应用新则清掉），本轮网络没回来 / 检查失败时圆点不会闪没或丢。

## 实现

- Rust：`update_check` 用 `app.updater_builder().timeout(15s).build()?.check().await`，返回 `UpdateRelease`
  （`version` / `currentVersion` / `body`）；`update_install` 重新 `check()` 后 `download_and_install`，
  下载回调按 64KB 节流推 `update:progress`（`UpdateProgress { downloaded, total }`），下载完在 `on_download_finish`
  里 `commands::flush_all()` 落盘（Windows 上安装器拉起后进程 `exit(0)`，不走 `RunEvent::ExitRequested`）。
  两条命令的载荷标了 `// @contract` 生成 TS 类型（`UpdateRelease` / `UpdateProgress`）。
- 适配层：`types/api/system.ts` 的 `checkUpdate` / `installUpdate` / `onUpdateProgress`，
  实现在 `workbench/api-system.ts`（`guard` 收敛 + `listen('update:progress')`）。
- Store：`stores/update.ts` 管 `checking / installing / available / error / progress / percent`；
  `check(manual)` 手动失败写 `error`、静默失败只 `console.warn`；手动检查已是最新置 `upToDate`（关于页显示「已是最新版本」）；
  成功时把查到的版本落 `lastUpdateRelease`，失败保留上次那份；
  `startSilentCheck()` 先调 `restoreCachedRelease()`（比对 `getAppVersion` 的版本，过期则清盘）再发请求；
  `install()` 绑进度事件、失败复位并写 `error`（成功时 Windows 上进程已退出，Promise 通常回不到渲染层）。
- UI：设置 → 关于的「程序」块（程序名 + 版本 + 更新状态合为一处）：检查按钮 / 发现新版本与下载后自动安装提示 / 更新说明（Release notes 走
  [MarkdownView](../../apps/desktop/src/renderer/src/components/MarkdownView.vue)，与工作日志同一套 markdown-it `html: false` 口径，**不限高度**、
  随关于页一起滚动）
  / 下载进度条 / 下载并安装按钮；`AppHeader` 设置按钮在 `available` 时带小圆点与 title 版本号；`App.vue` 挂载后
  调 `startSilentCheck()`（非 DEV）。纯规则在 `packages/core/src/update-check.ts`（版本号比较、进度百分比）。
- 发版：`release.yml` 在版本校验后先校验 `TAURI_SIGNING_PRIVATE_KEY` / `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`
  两个 Secret 齐全；SignPath 替换之后跑 `tauri signer sign --app-version "$VERSION" <setup.exe>` 生成 `.sig`；
  再用 `bump-version.mjs --notes` 抽出更新说明，由 `release.yml` 内联的 node 脚本拼出 `latest.json`（`version` / `notes` / `pub_date` /
  `platforms["windows-x86_64"] = { signature, url }`），与安装包一起挂到 Release。
- 签名密钥：由 `tauri signer generate` 生成，公钥写进 `tauri.conf.json` 的 `plugins.updater.pubkey`，
  私钥与密码分别放 GitHub Secrets（生成步骤见 [dev-notes/releasing.md](../dev-notes/releasing.md)）。
  丢失私钥或密码后已安装的旧版本无法自动更新，只能换新公钥重新发版并让用户手动重装。

## 涉及文件

- `apps/desktop/src-tauri/src/update.rs`
- `apps/desktop/src-tauri/tauri.conf.json`
- `apps/desktop/src-tauri/Cargo.toml`
- `apps/desktop/src/renderer/src/stores/update.ts`
- `apps/desktop/src/renderer/src/stores/update.test.ts`
- `apps/desktop/src/renderer/src/components/settings/AboutPane.vue`
- `apps/desktop/src/renderer/src/components/AppHeader.vue`
- `apps/desktop/src/renderer/src/App.vue`
- `apps/desktop/src/renderer/src/types/api/system.ts`、`workbench/api-system.ts`、`types/settings.ts`、`persisted-data.ts`
- `packages/core/src/update-check.ts`（+ 单测）
- `.github/workflows/release.yml`
