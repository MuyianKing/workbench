# 发版

发版走 `.github/workflows/release.yml`：push 一个 `vX.Y.Z` 的 tag → 先过闸（typecheck + 单元测试）
→ 在 windows-latest 上打 Windows x64 的 NSIS 安装包 → 建 Release 并挂上安装包。
日常提交不触发（每次提交的校验在 `ci.yml`）。**流水线里的完整约定（代码签名、runner 与产物路径等）
写在 [release.yml](../../.github/workflows/release.yml) 头部注释里**，这里只记本机要做的动作。

## 版本号先写进仓库，再打 tag

tag 不住在源码里，所以版本必须在打 tag 之前就真的写进仓库并提交一笔 —— 这样 clone 那个 tag 出来
就是那个版本，本地 `pnpm run dist` 打的包不会与发布包同名不同版本。整套动作固化在
`.agents/skills/release-version/SKILL.md`（写 CHANGELOG → bump → 本地全量校验 → 推 main → 等 CI 绿 → 打 tag → 盯发布）。

本机还要有 GitHub CLI（`gh`，等 CI 与查 Release 用），通过 `winget install --id GitHub.cli --scope user` 安装；
token 不另存，从 `git credential fill` 取后导出 `GH_TOKEN`（具体命令见技能第 6 步）。技能里记了本机实际安装路径与
`databaseId` 的模板格式坑（`printf "%.0f"`，否则科学计数法 `gh run view` 认不了）。

```bash
pnpm run bump 0.6.1     # 写进根 package.json / apps/desktop/package.json / tauri.conf.json /
                        # Cargo.toml + Cargo.lock，并把 CHANGELOG 的「未发布」升成「[0.6.1] - 今天」；
                        # 输出里会打印该 git add 哪几处（packages/* 是私有子包，钉 0.0.0 不参与版本）
pnpm run bump --check 0.6.1 && pnpm run verify && pnpm run verify:rust   # 本地全量校验，三条串行
# 按它给的 git add / git commit（chore: 版本号 0.6.1）提交那一笔，push main 后：
# 等 ci.yml 对 main 的那个 commit 跑绿，再：
git tag v0.6.1 && git push origin v0.6.1
```

**先等 CI 绿再打 tag**：本地命令与 CI 的 flags 必须一致（`pnpm run verify` / `pnpm run verify:rust` 就是照 CI 写的），
但本地跑过不代表没漏 —— 2026-12-18 发 0.6.1 时本地 clippy 漏了 `--all-targets`、测试里的 4 条 lint 在工作区躺到推 tag 后才红。
Rust 改动常很久没推、CI 从没跑过，所以 push `main` 后等 `ci.yml` 绿是发版的必经一步，不能把发布流水线当第一次校验。

流水线只**校验**（`pnpm run bump --check <版本>`，就是 [bump-version.mjs](../../scripts/bump-version.mjs)
这一个脚本、同一份清单）：tag 与仓库里那几处版本对不上，或 [CHANGELOG.md](../../CHANGELOG.md)
里这一版那一节还没写条目，都停在版本校验那一步，提示先跑 bump —— 不替谁改文件。
这一步故意放在装 Rust / 编依赖之前：打错 tag 是最常见的失手，不该等十几分钟才知道。
`release.yml` 的校验 job 与 `ci.yml` 同款：前端 lint + `contract:check` + typecheck + 单测、Rust
`clippy --all-targets -- -D warnings` + 测试，任一红都不出包。

**重打已推的 tag 要先问用户**：tag 已推但发布失败、需要把 `vX.Y.Z` 移到修复提交时，先修在 main 提交且等 CI 绿，
经用户同意才 `git tag -f vX.Y.Z <修复提交> && git push -f origin vX.Y.Z`；不同意就发 `X.Y.(Z+1)`。

## 变更记录与 Release 正文

变更记录写在 [CHANGELOG.md](../../CHANGELOG.md)，分「新特性 / 修复 / 调整」三档，平时记在
`## [未发布]` 那一节（bump 会把它升成正式版本节）。Release 正文 = 这一版本节开头 + GitHub
自动生成的 `**Full Changelog**: …/compare/上一个 tag...这个 tag` 那段（由 `--notes` 与
release-notes API 取，见流水线注释）。

tag 可以带预发布后缀（如 `v0.2.1-rc.1`），那样 Release 标成 prerelease；同一个 tag 重跑是更新
已有那条、不重复建。

## 让发布出来的包「登录可用」

给仓库配一个 `OAUTH_LOCAL_JSON` Secret，内容就是本机 `apps/desktop/src-tauri/oauth.local.json`
的原文（形状见同目录 `oauth.example.json`）。没配也能构建，只是那个包里登录按钮显示「未内置凭据」。

## 让发布出来的包「能自动更新」

发布流水线会先校验两个 Secret 齐全（缺了直接停在装 Rust 之前）：

- `TAURI_SIGNING_PRIVATE_KEY`：updater 的 minisign 私钥**文件内容**（不是路径）；
- `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`：生成密钥时设的密码。

本机生成（只做一次，生成物放在仓库外，**别提交**）：

```bash
pnpm -F @workbench/desktop exec tauri signer generate -w ~/.tauri/workbench.key
```

把生成的公钥（`~/.tauri/workbench.key.pub` 里那一行）写进 `apps/desktop/src-tauri/tauri.conf.json` 的
`plugins.updater.pubkey`；私钥文件内容与密码分别填上面两个 Secret。**私钥与密码务必自己备份**：丢了以后
已装旧版本收不到自动更新，只能换一对新密钥重新发版并让用户手动重装。

`release.yml` 在 SignPath 替换安装包**之后**对最终安装包跑 `tauri signer sign --app-version "$VERSION"`，
再生成 `latest.json`（`version` / `notes` / `pub_date` / `platforms["windows-x86_64"] = { signature, url }`）
与安装包一起挂到 Release；客户端读 `releases/latest/download/latest.json`。签名必须放在 SignPath 之后：
Authenticode 改写字节后，先签的 minisign 就失效了。`bundle.createUpdaterArtifacts` 故意不打开，本地
`pnpm run dist` 不需要私钥。细节见 [update.md](../modules/update.md)。

**验证更新流程**：`/releases/latest` 不会指向 prerelease，要测自动更新得先装一个旧版本（比如 0.6.1），
再发一个**正式** Release（或在本地临时起服务改 `endpoints` 测试），确认能检查到、下载、静默安装、重启后数据还在。

## 其它前置

- **git**：Token 多机同步、笔记图片上传、笔记 / 知识库 / 技能库同步这些功能需要系统里有 `git`
  （`git --version` 有输出即可）；想让笔记或知识库同步，得先自己把那个文件夹做成连了远端的仓库
  （`git clone` 一个下来，或在文件夹里 `git init` + `git remote add origin <地址>`）再把文件夹选进来 ——
  应用不替你创建仓库、也不替你接远端；没有仓库的文件夹就是本机的笔记 / 知识库，页面上连同步按钮都不出现。
- **Node 22.19 或更新**：AI 助手那页的 Pi 已随应用内置（开源编码 Agent，不给安装包多背一个 Node），
  不用另装；只需要系统里有这个版本的 Node 来跑内置的那份。

这些功能的边界见[数据与隐私](../privacy.md) 与
[AI 助手](../modules/ai.md)。
