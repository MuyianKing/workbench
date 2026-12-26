---
name: release-version
version: 0.1.0
description: 发布应用新版本：写 CHANGELOG、bump 版本号、本地全量校验、提交推送 main、等 CI 绿后打 vX.Y.Z 标签并盯发布流水线。当用户说“发布 X.Y.Z”“发版”“release”“打 tag”时使用。不自动强制推标签、不改写已推 main。
metadata:
  requires:
    bins: ["git", "gh"]
---

# 发布新版本

目标：按 `docs/dev-notes/releasing.md` 与 `scripts/bump-version.mjs` 走完一次正式发版，并保证 **tag 打在本地与 CI 都校验过的提交上**。

## 不可越过的规则

1. **CI 没绿不打 tag**：push `main` 后先等 `.github/workflows/ci.yml` 对那个 commit 跑绿，再 `git tag` / `git push origin vX.Y.Z`。Rust 升级、前端依赖升级这类改动常常躺很久没推过，CI 从没跑过它们 —— 不能把 CI 当发布前第一次校验。
2. **本地全量校验先过**：`bump --check` + `pnpm run verify` + `pnpm run verify:rust` 三条串行全绿才提交 / push；任一挂了停下贴输出，不进下一步。
3. **只提交发版这一笔**：`git add` 用路径显式指定下面那 6 个文件，绝不 `git add -A`（工作树里常有别人 / 别的会话的改动）。
4. **不 force 推 main、不 `--no-verify`、不加尾注**。重写已推 tag（`git tag -f` + `git push -f origin <tag>`）必须先经用户明确同意。
5. **绝不在工作区不干净时把无关改动混进版本提交**；发版前别的未提交代码改动先用 `git-commit-push` skill 单独提交。

## 第 1 步：检查仓库与版本

```bash
git status --short
git branch --show-current
git fetch origin --tags
git tag --sort=-v:refname | head -5
git log --oneline "$(git describe --tags --abbrev=0)..HEAD"
```

- 当前分支不是 `main` → 停下问用户（除非用户明确指定别的分支）。
- 目标 `X.Y.Z` 必须比最新 tag 大；本地 / 远端已有同名 tag 且指向别的提交 → 停下报告，不覆盖。
- 记下上一个 tag（`git describe --tags --abbrev=0`），下一步写 CHANGELOG 用它的区间看提交。

## 第 2 步：写 CHANGELOG 的 `[未发布]`

编辑 `CHANGELOG.md` 的 `## [未发布]` 一节，按固定三档分类（没有的那一档直接删掉）：

- **新特性**：用户能看见、能用上的新东西
- **修复**：上一版就是坏的 / 行为不对的
- **调整**：改口径、优化、重构、依赖与文档

条目参考 `git log --oneline <上一个tag>..HEAD` 归纳，每条 1–3 行、写清用户感知到的变化，不铺实现细节；纯格式 / 纯内部整理可合并成一条。`[未发布]` 空着不能发版（`--check` 会拦）。

## 第 3 步：bump 版本号

```bash
node scripts/bump-version.mjs X.Y.Z
```

它把版本写入 5 处（根 `package.json`、`apps/desktop/package.json`、`tauri.conf.json`、`apps/desktop/src-tauri/Cargo.toml`、`Cargo.lock` 里 `workbench` 那条），并把 `[未发布]` 升成 `## [X.Y.Z] - <今天>`、补一个空的新 `[未发布]`。看输出确认 `✎` 的正是那 5 处，CHANGELOG 那一节条目数非 0。

## 第 4 步：本地全量校验（串行）

```bash
node scripts/bump-version.mjs --check X.Y.Z
pnpm run verify
pnpm run verify:rust
```

三条依次跑，**别并行**（`pnpm test` 与 `cargo` 同时跑会把真实 git 重用例撞成假失败）。任一失败：原样贴出失败步骤输出并停止，不提交、不打 tag。

## 第 5 步：提交并推送 main

```bash
git add -- package.json apps/desktop/package.json apps/desktop/src-tauri/tauri.conf.json apps/desktop/src-tauri/Cargo.toml apps/desktop/src-tauri/Cargo.lock CHANGELOG.md
git -c core.quotepath=false diff --cached --stat   # 核对恰好这 6 个文件
git commit -m "chore: 版本号 X.Y.Z"
git push origin main
```

提交信息沿用仓库里版本提交的写法：`chore: 版本号 X.Y.Z`。

## 第 6 步：等 CI 绿

用 gh CLI（token 从 git credential 取；本机由 winget `--scope user` 装在 WinGet 包目录，PATH 未刷新时补一行）：

```bash
export GH_TOKEN=$(printf "protocol=https\nhost=github.com\n\n" | git credential fill 2>/dev/null | sed -n 's/^password=//p')
export PATH="$LOCALAPPDATA/Microsoft/WinGet/Packages/GitHub.cli_Microsoft.Winget.Source_8wekyb3d8bbwe/bin:$PATH"
gh run list -L 8 --json databaseId,name,headSha,headBranch,status,conclusion --template '{{range .}}{{printf "%.0f" .databaseId}} {{.name}} | {{.headBranch}}@{{slice .headSha 0 7}} | {{.status}} {{.conclusion}}{{"\n"}}{{end}}'
```

（`databaseId` 在 Go 模板里直接 `{{.}}` 会输出 `5.18e+10` 科学计数法，`gh run view` 认不了，必须 `printf "%.0f"`。）

找到 `CI` workflow 对刚推的 `main` commit 的那一轮，等到 `status=completed` 且 `conclusion=success`。失败：读日志（`gh run view <id> --log-failed`）→ 修 → 提交推 `main` → 回到第 4 步全量重跑。**CI 没绿不往下走。**

## 第 7 步：打 tag 并推送

```bash
git tag vX.Y.Z
git push origin vX.Y.Z
```

确认本地与远端 tag 都指向刚推的版本提交（`git ls-remote origin refs/tags/vX.Y.Z`）。推送会触发 `.github/workflows/release.yml`。

## 第 8 步：盯发布流水线

轮询 `发布 Release` workflow 对 `vX.Y.Z` 的运行直到 `completed`：

- `success` → `gh release view vX.Y.Z --json tagName,isDraft,assets,url` 确认安装包已挂上，报告 tag、提交、CI、Release 链接与产物名。
- 失败 → `gh run view <id> --log-failed` 读失败原因并原样报告；**不要自动重打标签**。

## 第 9 步：失败处置

- tag 已推但发布失败、需要把 `vX.Y.Z` 移到修复提交：先修在 `main` 提交并推送、等 CI 绿；重写远端标签必须先问用户，用户同意后才
  `git tag -f vX.Y.Z <修复提交> && git push -f origin vX.Y.Z`；用户不同意就 bump 到下一版 `X.Y.(Z+1)` 发新 tag。
- 任何情况下不 force 推 `main`、不删远端提交、不 `--no-verify`。
