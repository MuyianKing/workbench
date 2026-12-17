//! Git 页的只读仓库读取：仓库信息、分支清单、提交列表、目录树、文件历史、提交差异与补丁。
//!
//! **一个字节都不写仓库**：只跑 `rev-parse` / `for-each-ref` / `log` / `ls-tree` / `show` /
//! `diff` / `cat-file -s`，不 add、不 commit、不 checkout、不 switch、不 push、不 fetch。也不联网。
//! 「切换分支」只是把看历史 / 目录树的来源换成另一条 `refs/heads/*`，工作区不动。
//!
//! 范围是**用户在这一页自己打开的那个仓库**（见 docs/modules/git-client.md）。
//! 与 `project_git.rs`（工作日志的「从提交生成」）分开放：那一份按项目目录起算、
//! 只给一个功能用；这一份要按仓库根解释路径、分页、看树与补丁，口径不一样。
//!
//! 路径、分支名与提交号都从界面回来，是命令行参数的一部分：
//!  - 提交号只认十六进制（7 ~ 64 位，长短都收），别的字符必然不是提交号；
//!  - 文件路径只认仓库内的相对路径（不接受盘符、开头的 `/`、`..` 与空段）；
//!  - 分支名会拼成 `refs/heads/<name>`，不接受 `-` 开头的形状与控制字符；
//!  - 所有带 pathspec 的命令都先挂 `--literal-pathspecs`：文件名里的 `*` / `?` / `[`
//!    不该被当成通配符；
//!  - `--no-ext-diff` / `--no-textconv`：仓库自己的 `.gitattributes` 或 `diff.external`
//!    可能指向一个外部程序，只读浏览不该顺带执行它。

use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::sync::{describe, run, run_bytes, GIT_TIMEOUT};

/// 一次最多读多少条提交（界面默认 50，滚动到底再要下一页）。
const PAGE_DEFAULT: u32 = 50;
const PAGE_MAX: u32 = 200;
/// 分页最多翻到第几条：再往后不是「看历史」，是拿它当导出用。
const SKIP_MAX: u32 = 100_000;
/// 一个目录最多回多少项：单目录几十万文件时别把整份 JSON 塞进 IPC。
const TREE_MAX: usize = 5_000;
/// 一次提交 / 一次对比最多列多少文件；超出的给 `filesTruncated`。
const FILES_MAX: usize = 1_000;
/// 单侧文件超过这个大小就不取补丁（完整文本可能不是 UTF-8，也可能几兆）。
const TEXT_MAX: u64 = 1024 * 1024;
/// 补丁最多回这么多字节，超过截断并标 `truncated`。
const PATCH_MAX: usize = 2 * 1024 * 1024;

// ---------- Tauri 命令 ----------
//
// 一律异步：它们都起 git 子进程，阻塞在主线程上会把窗口消息循环一起堵住。
// 读盘 / 起进程都在这里，解析与收敛的纯逻辑留在下面各函数（单测直接调它们）。

#[tauri::command(async)]
pub fn repo_git_open(path: String) -> Result<Value, String> {
    open(&path)
}

#[tauri::command(async)]
pub fn repo_git_branches(root: String) -> Result<Value, String> {
    branches(&root)
}

#[tauri::command(async)]
pub fn repo_git_authors(root: String, rev: Option<String>) -> Result<Value, String> {
    authors(&root, rev.as_deref())
}

#[tauri::command(async)]
pub fn repo_git_commits(
    root: String,
    rev: Option<String>,
    since: Option<String>,
    until: Option<String>,
    author: Option<String>,
    skip: Option<u32>,
    limit: Option<u32>,
) -> Result<Value, String> {
    commits(
        &root,
        rev.as_deref(),
        since.as_deref(),
        until.as_deref(),
        author.as_deref(),
        skip,
        limit,
    )
}

// 文件历史比整仓库历史多一个路径参数（root / path / rev / since / until / author / skip / limit），
// 它是 repo_git_commits 的「限定到某个文件」版本，保持同一串筛选参数不做结构体包装。
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub fn repo_git_file_commits(
    root: String,
    path: String,
    rev: Option<String>,
    since: Option<String>,
    until: Option<String>,
    author: Option<String>,
    skip: Option<u32>,
    limit: Option<u32>,
) -> Result<Value, String> {
    file_commits(
        &root,
        &path,
        rev.as_deref(),
        since.as_deref(),
        until.as_deref(),
        author.as_deref(),
        skip,
        limit,
    )
}

#[tauri::command(async)]
pub fn repo_git_tree(root: String, dir: Option<String>, rev: Option<String>) -> Result<Value, String> {
    tree(&root, dir.as_deref(), rev.as_deref())
}

#[tauri::command(async)]
pub fn repo_git_commit(root: String, hash: String) -> Result<Value, String> {
    commit(&root, &hash)
}

#[tauri::command(async)]
pub fn repo_git_compare(root: String, base: String, target: String) -> Result<Value, String> {
    compare(&root, &base, &target)
}

#[tauri::command(async)]
pub fn repo_git_patch(root: String, base: String, target: String, path: String) -> Result<Value, String> {
    patch(&root, &base, &target, &path)
}

/// 读某个提交下文件的**完整内容**（「查看当前版本的全部代码」）。
/// `hash` 是新版的提交号（单个提交 = 当前提交，对比 = 目标提交）。
#[tauri::command(async)]
pub fn repo_git_file(root: String, hash: String, path: String) -> Result<RepoGitFile, String> {
    file(&root, &hash, &path)
}

/// 某个提交下文件的完整内容（`git show <commit>:<path>` 的 blob 原文）。
// @contract
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoGitFile {
    /// 文件完整文本；二进制 / 过大时为空串
    pub text: String,
    pub binary: bool,
    /// 单侧文件超过上限，宿主没有取内容
    pub too_large: bool,
    /// 不是 UTF-8，非 UTF-8 字节被替换成了替换字符
    pub lossy: bool,
    /// 内容过长，宿主截断过
    pub truncated: bool,
}

// ---------- 实现 ----------

/// 打开一个仓库：返回仓库根、选中目录相对仓库根的位置、当前分支与 HEAD。
///
/// 选中的可以是仓库里的任意子目录；`root` 才是仓库根，之后的命令都用它。
/// `scope` 是选中目录相对仓库根的位置（`--show-prefix`，空串 = 仓库根本身）：
/// 左上角那棵目录树只展开这个子树，历史 / 补丁仍按整个仓库解释路径。
/// 空仓库（还没有第一次提交）也照常打开，`empty: true`、`head` 为空。
pub fn open(path: &str) -> Result<Value, String> {
    let dir = check_dir(path)?;
    let root = repo_root(path)?;
    // 在用户选中的那个目录里问「我相对仓库根在哪」：git 会带上结尾的 `/`，仓库根是空串
    let scope = run_ok(&["rev-parse", "--show-prefix"], &dir, "rev-parse")
        .map(|text| text.trim().trim_end_matches('/').to_string())
        .unwrap_or_default();

    let head = run(&["rev-parse", "--verify", "HEAD"], Some(&root), GIT_TIMEOUT)?;
    let empty = !head.ok();
    let (hash, short, branch) = if empty {
        (String::new(), String::new(), String::new())
    } else {
        let hash = run_ok(&["rev-parse", "HEAD"], &root, "rev-parse")?
            .trim()
            .to_string();
        let short = run_ok(&["rev-parse", "--short", "HEAD"], &root, "rev-parse")
            .map(|text| text.trim().to_string())
            .unwrap_or_default();
        let branch = run_ok(&["rev-parse", "--abbrev-ref", "HEAD"], &root, "rev-parse")
            .map(|text| text.trim().to_string())
            .unwrap_or_default();
        (hash, short, branch)
    };

    let root_text = root.to_string_lossy().to_string();
    let name = root
        .file_name()
        .map(|part| part.to_string_lossy().to_string())
        .filter(|part| !part.is_empty())
        .unwrap_or_else(|| root_text.clone());

    Ok(json!({
        "root": root_text,
        "name": name,
        "scope": scope,
        "head": hash,
        "shortHead": short,
        "branch": branch,
        "detached": !empty && branch == "HEAD",
        "empty": empty,
    }))
}

/// 本地分支清单（`refs/heads` 里的短名），最近提交的排在前面。
///
/// 这是「只读浏览分支」的入口：选中的分支只决定 `log` / `ls-tree` 从哪条 ref 取，
/// 不切工作区。`for-each-ref` 在空仓库上也照常回空清单。
pub fn branches(root: &str) -> Result<Value, String> {
    let root = repo_root(root)?;
    let text = run_ok(
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)",
            "refs/heads",
        ],
        &root,
        "for-each-ref",
    )?;

    let mut branches: Vec<Value> = Vec::new();
    for line in text.lines() {
        let name = line.trim();
        let Some(short) = name.strip_prefix("refs/heads/") else {
            continue;
        };
        if !short.is_empty() {
            branches.push(json!(short));
        }
    }
    Ok(json!({ "branches": branches }))
}

/// 一条分支上出现过的提交作者（`%an`，按名字排、去重）。
///
/// 用于提交列表上方的「按作者筛选」下拉。只listing 当前分支（空串 = HEAD）的提交作者，
/// 不分页也不另起进程扫描全仓库以外的内容 —— 与历史列表同源，选了作者 filter 之后仍在
/// 这一份作者里挑。作者名是从历史提交里读出来的数据，拼 git 参数时用 `--fixed-strings`
/// 按字面量匹配（git 的 `--author` 默认吃正则，`a.b` 会连 `axb` 一起匹配）。
pub fn authors(root: &str, rev: Option<&str>) -> Result<Value, String> {
    let root = repo_root(root)?;
    let rev = rev_spec(rev)?;
    let text = run_ok(
        &[
            "--literal-pathspecs",
            "log",
            rev.as_str(),
            "--no-color",
            "--no-show-signature",
            "--format=%an",
        ],
        &root,
        "log",
    )?;
    let mut names: Vec<String> = Vec::new();
    for line in text.lines() {
        let name = line.trim();
        if !name.is_empty() && !names.iter().any(|item| item == name) {
            names.push(name.to_string());
        }
    }
    names.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()).then(a.cmp(b)));
    Ok(json!({ "authors": names }))
}

/// 一条分支的提交列表（`rev` 为空时是 `HEAD`，不跟别的分支混在一起）。
/// `since` / `until` 是界面选的那两天（`YYYY-MM-DD`，本地时区）：补成当天 00:00:00 ~ 23:59:59。
/// `author` 是界面选的作者名（`%an`），空串 / None = 不限；用 `--fixed-strings` 按字面量匹配。
pub fn commits(
    root: &str,
    rev: Option<&str>,
    since: Option<&str>,
    until: Option<&str>,
    author: Option<&str>,
    skip: Option<u32>,
    limit: Option<u32>,
) -> Result<Value, String> {
    let root = repo_root(root)?;
    let rev = rev_spec(rev)?;
    let since = check_date("开始日期", since)?;
    let until = check_date("结束日期", until)?;
    let author = check_author(author)?;
    let since_arg = since.map(|date| format!("--since={date} 00:00:00"));
    let until_arg = until.map(|date| format!("--until={date} 23:59:59"));
    let author_arg = author.as_deref().map(|name| format!("--author={name}"));
    let skip = skip.unwrap_or(0).min(SKIP_MAX);
    let limit = clamp_limit(limit);
    // 多取一条只用来判断「后面还有没有」；--skip 由 git 先跳，--max-count 限制的是跳完之后的条数
    let max = format!("--max-count={}", limit + 1);
    let skip_arg = format!("--skip={skip}");
    let mut args = vec![
        "--literal-pathspecs",
        "log",
        rev.as_str(),
        "--date-order",
        "--no-color",
        "--no-show-signature",
        max.as_str(),
        skip_arg.as_str(),
        "--format=%H%x1f%at%x1f%an%x1f%ae%x1f%P%x1f%D%x1f%s",
    ];
    if let Some(arg) = since_arg.as_deref() {
        args.push(arg);
    }
    if let Some(arg) = until_arg.as_deref() {
        args.push(arg);
    }
    if let Some(arg) = author_arg.as_deref() {
        args.push("--fixed-strings");
        args.push(arg);
    }
    let outcome = run(&args, Some(&root), GIT_TIMEOUT)?;
    if outcome.timed_out {
        return Err("读取提交记录超时".into());
    }
    if !outcome.ok() {
        if rev == "HEAD" && is_empty_repo(&outcome.stdout, &outcome.stderr) {
            return Ok(json!({ "commits": [], "hasMore": false }));
        }
        return Err(describe("log", &outcome));
    }

    let mut commits = parse_commits(&outcome.stdout);
    let has_more = commits.len() > limit;
    commits.truncate(limit);
    Ok(json!({ "commits": commits, "hasMore": has_more }))
}

/// 一个文件的提交历史（只按这个路径，不做 rename 跟踪 —— 改名前的历史不显示）。
/// 作者筛选与整仓库历史同一套口径（`--fixed-strings --author`，见 `commits`）。
#[allow(clippy::too_many_arguments)]
pub fn file_commits(
    root: &str,
    path: &str,
    rev: Option<&str>,
    since: Option<&str>,
    until: Option<&str>,
    author: Option<&str>,
    skip: Option<u32>,
    limit: Option<u32>,
) -> Result<Value, String> {
    let root = repo_root(root)?;
    let path = check_rel_path(path, false)?;
    let rev = rev_spec(rev)?;
    let since = check_date("开始日期", since)?;
    let until = check_date("结束日期", until)?;
    let author = check_author(author)?;
    let since_arg = since.map(|date| format!("--since={date} 00:00:00"));
    let until_arg = until.map(|date| format!("--until={date} 23:59:59"));
    let author_arg = author.as_deref().map(|name| format!("--author={name}"));
    let skip = skip.unwrap_or(0).min(SKIP_MAX);
    let limit = clamp_limit(limit);
    let max = format!("--max-count={}", limit + 1);
    let skip_arg = format!("--skip={skip}");
    let mut args = vec![
        "--literal-pathspecs",
        "log",
        rev.as_str(),
        "--date-order",
        "--no-color",
        "--no-show-signature",
        max.as_str(),
        skip_arg.as_str(),
        "--format=%H%x1f%at%x1f%an%x1f%ae%x1f%P%x1f%D%x1f%s",
    ];
    if let Some(arg) = since_arg.as_deref() {
        args.push(arg);
    }
    if let Some(arg) = until_arg.as_deref() {
        args.push(arg);
    }
    if let Some(arg) = author_arg.as_deref() {
        args.push("--fixed-strings");
        args.push(arg);
    }
    args.push("--");
    args.push(path.as_str());
    let outcome = run(&args, Some(&root), GIT_TIMEOUT)?;
    if outcome.timed_out {
        return Err("读取文件历史超时".into());
    }
    if !outcome.ok() {
        if rev == "HEAD" && is_empty_repo(&outcome.stdout, &outcome.stderr) {
            return Ok(json!({ "commits": [], "hasMore": false }));
        }
        return Err(describe("log", &outcome));
    }

    let mut commits = parse_commits(&outcome.stdout);
    let has_more = commits.len() > limit;
    commits.truncate(limit);
    Ok(json!({ "commits": commits, "hasMore": has_more }))
}

/// 一条分支上某个目录的内容（`rev` 为空时是 `HEAD`）。根目录传空串。
pub fn tree(root: &str, dir: Option<&str>, rev: Option<&str>) -> Result<Value, String> {
    let root = repo_root(root)?;
    let dir = check_rel_path(dir.unwrap_or_default(), true)?;
    let rev = rev_spec(rev)?;
    // 空仓库没有 HEAD：照常回空清单，别把「还没有第一次提交」显示成读取失败
    if rev == "HEAD" {
        let head = run(&["rev-parse", "--verify", "HEAD"], Some(&root), GIT_TIMEOUT)?;
        if !head.ok() {
            return Ok(json!({ "entries": [], "truncated": false }));
        }
    }
    // 这个目录在当前看的这条分支上可能不存在（换分支后子目录没了）：
    // 回空清单，别把「这一支没有这个目录」报成读取失败
    if !dir.is_empty() {
        let kind = run(
            &["cat-file", "-t", &format!("{rev}:{dir}")],
            Some(&root),
            GIT_TIMEOUT,
        )?;
        if !kind.ok() || kind.stdout.trim() != "tree" {
            return Ok(json!({ "entries": [], "truncated": false }));
        }
    }
    let spec = if dir.is_empty() {
        rev
    } else {
        format!("{rev}:{dir}")
    };
    let text = run_ok(&["ls-tree", "-z", "-l", spec.as_str()], &root, "ls-tree")?;

    let mut entries: Vec<(bool, String, Value)> = Vec::new();
    for record in text.split('\0') {
        if record.is_empty() {
            continue;
        }
        let Some((meta, name)) = record.split_once('\t') else {
            continue;
        };
        let parts: Vec<&str> = meta.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        let mode = parts[0];
        let kind = parts[1];
        let size = if parts[3] == "-" {
            0
        } else {
            parts[3].parse::<u64>().unwrap_or(0)
        };
        let name = name.to_string();
        let path = if dir.is_empty() {
            name.clone()
        } else {
            format!("{dir}/{name}")
        };
        let (entry_type, is_dir) = match kind {
            "tree" => ("dir", true),
            "commit" => ("submodule", false),
            _ if mode == "120000" => ("symlink", false),
            _ => ("file", false),
        };
        entries.push((
            is_dir,
            name.to_lowercase(),
            json!({
                "name": name,
                "path": path,
                "type": entry_type,
                "size": size,
            }),
        ));
    }

    // 目录在前、同层按名字（不区分大小写）；git 自己的树顺序对界面不直观。
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let truncated = entries.len() > TREE_MAX;
    entries.truncate(TREE_MAX);
    Ok(json!({
        "entries": entries.into_iter().map(|(_, _, value)| value).collect::<Vec<_>>(),
        "truncated": truncated,
    }))
}

/// 取一个提交的作者时间（毫秒）。`commit` 用它补出父提交的时间 —— 并排 diff 左侧是
/// 父提交那一版，没有时间就分不清左右谁新。取不到按 0 回（根提交没有父，渲染层据此
/// 显示「无父提交」），不把整笔提交详情带崩。
fn commit_time_ms(root: &Path, hash: &str) -> u64 {
    let text = run_ok(
        &["show", "-s", "--no-color", "--format=%at", hash],
        root,
        "show base time",
    )
    .ok()
    .and_then(|text| text.trim().parse::<u64>().ok());
    text.unwrap_or(0).saturating_mul(1000)
}

/// 一个提交的元信息 + 改动文件清单。
///
/// `base` 是第一个父提交；根提交的 `base` 是空串、`isRoot: true`。
/// 合并提交只对比第一父提交（`isMerge: true`）—— 三方合成的差异读不出「改了什么」。
pub fn commit(root: &str, hash: &str) -> Result<Value, String> {
    let root = repo_root(root)?;
    let hash = check_hash(hash)?;
    let text = run_ok(
        &[
            "show",
            "-s",
            "--no-color",
            "--no-show-signature",
            "--format=%H%x1f%at%x1f%an%x1f%ae%x1f%P%x1f%B",
            hash.as_str(),
        ],
        &root,
        "show",
    )?;

    let mut parts = text.splitn(6, '\u{1f}');
    let (Some(actual), Some(seconds), Some(author), Some(email), Some(parents), Some(body)) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err("解析提交信息失败".into());
    };
    let seconds = seconds
        .trim()
        .parse::<u64>()
        .map_err(|_| "解析提交时间失败".to_string())?;
    let parents: Vec<String> = parents
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let is_root = parents.is_empty();
    let base = parents.first().cloned().unwrap_or_default();
    // 并排 diff 左侧是父提交那一版：带上它的时间，界面才能标出左右各自的版本时间。
    // 根提交没有父提交，留 0（渲染层据此显示「无父提交」）。
    let base_time = if base.is_empty() {
        0
    } else {
        commit_time_ms(&root, &base)
    };
    let (files, files_truncated) = diff_files(&root, &base, &hash, is_root)?;

    let body = body.trim().to_string();
    let subject = body.lines().next().unwrap_or_default().trim().to_string();

    Ok(json!({
        "hash": actual.trim(),
        "time": seconds.saturating_mul(1000),
        // 第一父提交的时间（毫秒）；根提交为 0
        "baseTime": base_time,
        "author": author.trim(),
        "authorEmail": email.trim(),
        "parents": parents,
        "body": body,
        "subject": subject,
        "isMerge": parents.len() > 1,
        "isRoot": is_root,
        "base": base,
        "files": files,
        "filesTruncated": files_truncated,
    }))
}

/// 任意两个提交之间的改动文件清单（不含补丁本身，补丁按文件再取）。
pub fn compare(root: &str, base: &str, target: &str) -> Result<Value, String> {
    let root = repo_root(root)?;
    let base = check_hash(base)?;
    let target = check_hash(target)?;
    let (files, files_truncated) = diff_files(&root, &base, &target, false)?;
    Ok(json!({
        "base": base,
        "target": target,
        "files": files,
        "filesTruncated": files_truncated,
    }))
}

/// 一个文件的补丁（`base` 为空串时按根提交处理，用 `git show`）。
pub fn patch(root: &str, base: &str, target: &str, path: &str) -> Result<Value, String> {
    let root = repo_root(root)?;
    let target = check_hash(target)?;
    let base = {
        let value = base.trim();
        if value.is_empty() {
            String::new()
        } else {
            check_hash(value)?
        }
    };
    let path = check_rel_path(path, false)?;

    // 单侧超过上限就不取：完整补丁可能几兆，界面也读不动。
    for rev in [base.as_str(), target.as_str()] {
        if rev.is_empty() {
            continue;
        }
        let spec = format!("{rev}:{path}");
        if let Ok(outcome) = run(&["cat-file", "-s", spec.as_str()], Some(&root), GIT_TIMEOUT) {
            if outcome.ok() {
                if let Ok(size) = outcome.stdout.trim().parse::<u64>() {
                    if size > TEXT_MAX {
                        return Ok(json!({
                            "patch": "",
                            "binary": false,
                            "tooLarge": true,
                            "lossy": false,
                            "truncated": false,
                        }));
                    }
                }
            }
        }
    }

    let args: Vec<&str> = if base.is_empty() {
        vec![
            "--literal-pathspecs",
            "show",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "-U3",
            "--format=",
            &target,
            "--",
            &path,
        ]
    } else {
        vec![
            "--literal-pathspecs",
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "-U3",
            &base,
            &target,
            "--",
            &path,
        ]
    };
    let outcome = run_bytes(&args, Some(&root), GIT_TIMEOUT)?;
    if outcome.timed_out {
        return Err("读取文件差异超时".into());
    }
    if !outcome.ok() {
        let stderr = String::from_utf8_lossy(&outcome.stderr).into_owned();
        let detail = if stderr.trim().is_empty() {
            String::from_utf8_lossy(&outcome.stdout).into_owned()
        } else {
            stderr
        };
        return Err(format!("git diff 失败: {}", last_lines(&detail, 4)));
    }

    let lossy = std::str::from_utf8(&outcome.stdout).is_err();
    let text = String::from_utf8_lossy(&outcome.stdout).into_owned();
    // 只看**行首**：普通文本里也可能出现 "Binary files ..." 这几个字（它在补丁里会带 +/空格前缀），
    // 按整段 contains 判会把一行源码误认成二进制。
    let binary = text
        .lines()
        .any(|line| line.starts_with("Binary files ") || line.starts_with("GIT binary patch"));
    let (patch, truncated) = truncate_text(text, PATCH_MAX);

    Ok(json!({
        "patch": patch,
        "binary": binary,
        "tooLarge": false,
        "lossy": lossy,
        "truncated": truncated,
    }))
}

/// 读某个提交下文件的完整内容：`git show <commit>:<path>` 的 blob 原文。
///
/// 与 `patch` 一样先按 `cat-file -s` 查大小：单侧超过上限就不取（界面也读不动），回
/// `tooLarge`。非 UTF-8 按替换字符解并标 `lossy`，超长截断并标 `truncated`。
/// 用 `--` 分隔的 `show <rev>:<path>` 形式读 blob：rev 已由 `check_hash` 收敛成十六进制，
/// path 已由 `check_rel_path` 收敛成仓库内相对路径，不会拼进可执行的外部程序。
pub fn file(root: &str, hash: &str, path: &str) -> Result<RepoGitFile, String> {
    let root = repo_root(root)?;
    let hash = check_hash(hash)?;
    let path = check_rel_path(path, false)?;

    let spec = format!("{hash}:{path}");
    if let Ok(outcome) = run(&["cat-file", "-s", spec.as_str()], Some(&root), GIT_TIMEOUT) {
        if outcome.ok() {
            if let Ok(size) = outcome.stdout.trim().parse::<u64>() {
                if size > TEXT_MAX {
                    return Ok(RepoGitFile {
                        text: String::new(),
                        binary: false,
                        too_large: true,
                        lossy: false,
                        truncated: false,
                    });
                }
            }
        }
    }

    let outcome = run_bytes(
        &["show", "--no-color", spec.as_str()],
        Some(&root),
        GIT_TIMEOUT,
    )?;
    if outcome.timed_out {
        return Err("读取文件内容超时".into());
    }
    if !outcome.ok() {
        let stderr = String::from_utf8_lossy(&outcome.stderr).into_owned();
        let detail = if stderr.trim().is_empty() {
            String::from_utf8_lossy(&outcome.stdout).into_owned()
        } else {
            stderr
        };
        return Err(format!("git show 失败: {}", last_lines(&detail, 4)));
    }

    let lossy = std::str::from_utf8(&outcome.stdout).is_err();
    let text = String::from_utf8_lossy(&outcome.stdout).into_owned();
    // blob 里的 NUL 字节是二进制的可靠信号（文本不会出现它）。
    let binary = text.contains('\0');
    let (text, truncated) = truncate_text(text, PATCH_MAX);

    Ok(RepoGitFile {
        text,
        binary,
        too_large: false,
        lossy,
        truncated,
    })
}

// ---------- 解析 ----------

fn clamp_limit(limit: Option<u32>) -> usize {
    limit.unwrap_or(PAGE_DEFAULT).clamp(1, PAGE_MAX) as usize
}

fn parse_commits(text: &str) -> Vec<Value> {
    let mut commits = Vec::new();
    for line in text.lines() {
        if line.is_empty() {
            continue;
        }
        // 提交说明里理论上什么字符都可能有，所以用单元分隔符切；splitn 让最后一段
        // （标题）即便混进分隔符也原样留下。
        let mut parts = line.trim_end().splitn(7, '\u{1f}');
        let (
            Some(hash),
            Some(seconds),
            Some(author),
            Some(email),
            Some(parents),
            Some(refs),
            Some(subject),
        ) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let Ok(seconds) = seconds.trim().parse::<u64>() else {
            continue;
        };
        let hash = hash.trim();
        // 提交说明可以是空的（`git commit --allow-empty-message`）：照常列出来，
        // 界面显示「（无提交说明）」；这里只丢掉没有哈希的坏行。
        let subject = subject.trim();
        if hash.is_empty() {
            continue;
        }
        let parents: Vec<&str> = parents.split_whitespace().collect();
        commits.push(json!({
            "hash": hash,
            "time": seconds.saturating_mul(1000),
            "author": author.trim(),
            "authorEmail": email.trim(),
            "parents": parents,
            "refs": refs.trim(),
            "subject": subject,
        }));
    }
    commits
}

/// `git diff --numstat -z` → 路径 →（增行、删行、是否二进制）
fn parse_numstat(text: &str) -> HashMap<String, (u64, u64, bool)> {
    let mut map = HashMap::new();
    for record in text.split('\0') {
        if record.is_empty() {
            continue;
        }
        let mut parts = record.splitn(3, '\t');
        let (Some(added), Some(deleted), Some(path)) =
            (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let binary = added == "-" || deleted == "-";
        let added = added.parse::<u64>().unwrap_or(0);
        let deleted = deleted.parse::<u64>().unwrap_or(0);
        map.insert(path.to_string(), (added, deleted, binary));
    }
    map
}

/// 两个提交之间（或根提交对空树）的改动文件。
///
/// `--no-renames` 是有意的：重命名会被拆成「删旧 + 加新」，补丁与文件历史就始终按
/// 同一个路径读，不会出现「列表里是旧名、点进去查不到」的错位。重命名跟踪留给以后。
fn diff_files(
    root: &Path,
    base: &str,
    target: &str,
    is_root: bool,
) -> Result<(Vec<Value>, bool), String> {
    let (numstat, status) = if is_root {
        (
            run_ok(
                &[
                    "diff-tree",
                    "--root",
                    "--no-commit-id",
                    "-r",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--numstat",
                    "-z",
                    target,
                ],
                root,
                "diff-tree",
            )?,
            run_ok(
                &[
                    "diff-tree",
                    "--root",
                    "--no-commit-id",
                    "-r",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--name-status",
                    "-z",
                    target,
                ],
                root,
                "diff-tree",
            )?,
        )
    } else {
        (
            run_ok(
                &[
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--numstat",
                    "-z",
                    base,
                    target,
                ],
                root,
                "diff",
            )?,
            run_ok(
                &[
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--name-status",
                    "-z",
                    base,
                    target,
                ],
                root,
                "diff",
            )?,
        )
    };

    let counts = parse_numstat(&numstat);
    let mut files = Vec::new();
    let mut fields = status.split('\0').filter(|item| !item.is_empty());
    while let Some(status) = fields.next() {
        let Some(path) = fields.next() else {
            break;
        };
        let status = status.trim();
        if status.is_empty() || path.is_empty() {
            continue;
        }
        let (added, deleted, binary) = counts.get(path).copied().unwrap_or((0, 0, false));
        files.push(json!({
            "path": path,
            "status": status.chars().next().unwrap_or('M').to_string(),
            "added": added,
            "deleted": deleted,
            "binary": binary,
        }));
    }

    let truncated = files.len() > FILES_MAX;
    files.truncate(FILES_MAX);
    Ok((files, truncated))
}

// ---------- 路径与命令 ----------

fn repo_root(root: &str) -> Result<PathBuf, String> {
    let dir = check_dir(root)?;
    let outcome = run(&["rev-parse", "--show-toplevel"], Some(&dir), GIT_TIMEOUT)?;
    if outcome.timed_out {
        return Err("读取仓库路径超时".into());
    }
    if !outcome.ok() {
        let detail = format!("{}\n{}", outcome.stdout, outcome.stderr);
        if detail.contains("must be run in a work tree") {
            return Err("这个文件夹不是 Git 工作区（裸仓库或 .git 目录），请选择仓库根目录".into());
        }
        return Err("这个文件夹不在 Git 仓库里".into());
    }
    let top = outcome.stdout.trim();
    if top.is_empty() {
        return Err("这个文件夹不在 Git 仓库里".into());
    }
    let path = PathBuf::from(top);
    if !path.is_dir() {
        return Err(format!("找不到仓库文件夹：{top}"));
    }
    Ok(path)
}

fn check_dir(root: &str) -> Result<PathBuf, String> {
    let value = root.trim();
    if value.is_empty() {
        return Err("还没有选择仓库文件夹".into());
    }
    let path = PathBuf::from(value);
    if !path.is_dir() {
        return Err(format!("找不到仓库文件夹：{value}"));
    }
    Ok(path)
}

/// 仓库内的相对路径：统一成 `/`，拒绝盘符、开头的 `/`、`.` / `..` 与空段。
/// `allow_empty` 只给目录树用（空串 = 根目录）。
fn check_rel_path(path: &str, allow_empty: bool) -> Result<String, String> {
    let value = path.replace('\\', "/");
    if value.is_empty() {
        return if allow_empty {
            Ok(value)
        } else {
            Err("缺少文件路径".into())
        };
    }
    if value.starts_with('/') || value.contains('\0') {
        return Err(format!("不是有效的仓库内路径：{path}"));
    }
    let bytes = value.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return Err(format!("不是有效的仓库内路径：{path}"));
    }
    for part in value.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(format!("不是有效的仓库内路径：{path}"));
        }
    }
    Ok(value)
}

fn check_hash(value: &str) -> Result<String, String> {
    let value = value.trim().to_ascii_lowercase();
    if !(7..=64).contains(&value.len()) || !value.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(format!("不是有效的提交号：{value}"));
    }
    Ok(value)
}

/// 分支名 → 可以交给 git 的 ref。
///
/// 空串 = `HEAD`（当前分支）；其余一律拼成 `refs/heads/<name>`，所以即使名字长得像
/// 命令行选项，也不会被当成选项。名字本身的合法性（`..`、`@{` 之类）交给 git 判断。
fn rev_spec(rev: Option<&str>) -> Result<String, String> {
    let name = rev.map(str::trim).filter(|value| !value.is_empty());
    let Some(name) = name else {
        return Ok("HEAD".to_string());
    };
    if name.starts_with('-')
        || name.contains('\0')
        || name.contains('\n')
        || name.contains('\r')
    {
        return Err(format!("不是有效的分支名：{name}"));
    }
    Ok(format!("refs/heads/{name}"))
}

/// 界面选的那一天（`YYYY-MM-DD`）：只认日期形状，补成 00:00:00 / 23:59:59 的动作在调用方做。
/// 日期本身合不合法由日历控件保证；这里只挡「把任意字符串拼进 git 参数」。
fn check_date(label: &str, value: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = value.map(str::trim).filter(|item| !item.is_empty()) else {
        return Ok(None);
    };
    let bytes = value.as_bytes();
    let digit = |index: usize| bytes.get(index).is_some_and(u8::is_ascii_digit);
    let valid = bytes.len() == 10
        && digit(0)
        && digit(1)
        && digit(2)
        && digit(3)
        && bytes[4] == b'-'
        && digit(5)
        && digit(6)
        && bytes[7] == b'-'
        && digit(8)
        && digit(9);
    if !valid {
        return Err(format!("{label}只认 YYYY-MM-DD：{value}"));
    }
    Ok(Some(value.to_string()))
}

/// 界面选的作者名（`%an`）：空 = 不限。这里只挡控制字符与 NUL —— 作者名本身来自提交历史，
/// 拼进 git 参数时用 `--fixed-strings` 按字面量匹配，不做正则解释；开头的 `-` 不会变成选项
/// （它跟在 `--author=` 后面）。
fn check_author(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(value) = value.map(str::trim).filter(|item| !item.is_empty()) else {
        return Ok(None);
    };
    if value.contains('\0') || value.contains('\n') || value.contains('\r') {
        return Err(format!("不是有效的作者名：{value}"));
    }
    Ok(Some(value.to_string()))
}

fn is_empty_repo(stdout: &str, stderr: &str) -> bool {
    let detail = format!("{stdout}\n{stderr}");
    detail.contains("does not have any commits") || detail.contains("unknown revision")
}

fn run_ok(args: &[&str], cwd: &Path, label: &str) -> Result<String, String> {
    let outcome = run(args, Some(cwd), GIT_TIMEOUT)?;
    if outcome.timed_out {
        return Err(format!("git {label} 超时"));
    }
    if !outcome.ok() {
        return Err(describe(label, &outcome));
    }
    Ok(outcome.stdout)
}

fn last_lines(text: &str, max: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let start = lines.len().saturating_sub(max);
    lines[start..].join("；")
}

fn truncate_text(text: String, max: usize) -> (String, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_repo(name: &str) -> PathBuf {
        if crate::proc::probe_version("git").is_none() {
            eprintln!("跳过：本机没有 git");
            return PathBuf::from(name);
        }

        let dir = std::env::temp_dir().join(format!("wb-repo-git-{}-{name}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::sync::run_git(&["init", "--quiet"], Some(&dir), GIT_TIMEOUT).unwrap();
        let _ = crate::sync::run_git(&["config", "user.email", "wb@test"], Some(&dir), GIT_TIMEOUT);
        let _ = crate::sync::run_git(&["config", "user.name", "wb"], Some(&dir), GIT_TIMEOUT);
        dir
    }

    fn write(root: &Path, rel: &str, content: &str) {
        let file = root.join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }

    fn commit_all(root: &Path, message: &str) -> String {
        crate::sync::run_git(&["add", "-A"], Some(root), GIT_TIMEOUT).unwrap();
        crate::sync::run_git(&["commit", "--quiet", "-m", message], Some(root), GIT_TIMEOUT)
            .unwrap();
        crate::sync::run_git(&["rev-parse", "HEAD"], Some(root), GIT_TIMEOUT)
            .unwrap()
            .trim()
            .to_string()
    }

    /// 用指定作者名提交（`git -c user.name=…`，改的是这一次提交，不是仓库配置）。
    fn commit_as(root: &Path, name: &str, message: &str) -> String {
        crate::sync::run_git(&["add", "-A"], Some(root), GIT_TIMEOUT).unwrap();
        crate::sync::run_git(
            &["-c", &format!("user.name={name}"), "commit", "--quiet", "-m", message],
            Some(root),
            GIT_TIMEOUT,
        )
        .unwrap();
        crate::sync::run_git(&["rev-parse", "HEAD"], Some(root), GIT_TIMEOUT)
            .unwrap()
            .trim()
            .to_string()
    }

    fn cleanup(dir: &Path) {
        if dir.starts_with(std::env::temp_dir()) {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn open_empty_repo_and_history_pages() {
        let repo = temp_repo("open");
        if !repo.exists() {
            return;
        }
        let root = repo.to_string_lossy().into_owned();

        // 空仓库也能打开，只是没有 HEAD；选中的就是仓库根，scope 为空
        let info = open(&root).unwrap();
        assert_eq!(info["empty"], json!(true));
        assert_eq!(info["head"], json!(""));
        assert_eq!(info["scope"], json!(""));
        assert_eq!(commits(&root, None, None, None, None, None, None).unwrap()["commits"], json!([]));
        // 空仓库没有 HEAD：目录树回空清单，不是读取失败
        assert_eq!(tree(&root, None, None).unwrap()["entries"], json!([]));

        write(&repo, "a.txt", "one\n");
        let first = commit_all(&repo, "first");
        write(&repo, "a.txt", "two\n");
        write(&repo, "src/b.txt", "b\n");
        let second = commit_all(&repo, "second");

        let info = open(&root).unwrap();
        assert_eq!(info["empty"], json!(false));
        assert_eq!(info["head"], json!(second));

        let page = commits(&root, None, None, None, None, Some(0), Some(1)).unwrap();
        assert_eq!(page["commits"].as_array().unwrap().len(), 1);
        assert_eq!(page["hasMore"], json!(true));
        assert_eq!(page["commits"][0]["hash"], json!(second));
        assert_eq!(page["commits"][0]["subject"], json!("second"));

        let page = commits(&root, None, None, None, None, Some(1), Some(10)).unwrap();
        assert_eq!(page["commits"][0]["hash"], json!(first));
        assert_eq!(page["hasMore"], json!(false));

        // 时间范围：未来 → 0 条；很早到现在 → 全量；不是 YYYY-MM-DD 直接报错
        // （年份别写 2999：git 的 approxidate 认不出那么远的日期，会当成没给）
        assert_eq!(
            commits(&root, None, Some("2099-01-01"), None, None, None, None).unwrap()["commits"],
            json!([])
        );
        let page = commits(
            &root,
            None,
            Some("2000-01-01"),
            Some("2099-12-31"),
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(page["commits"].as_array().unwrap().len(), 2);
        assert!(commits(&root, None, Some("2026/01/01"), None, None, None, None).is_err());

        cleanup(&repo);
    }

    #[test]
    fn tree_lists_directories_first_and_chinese_names() {
        let repo = temp_repo("tree");
        if !repo.exists() {
            return;
        }
        write(&repo, "src/main.rs", "fn main() {}\n");
        write(&repo, "说明.md", "第一版\n");
        commit_all(&repo, "init");
        let root = repo.to_string_lossy().into_owned();

        let page = tree(&root, Some(""), None).unwrap();
        let entries = page["entries"].as_array().unwrap();
        assert_eq!(entries[0]["type"], json!("dir"));
        assert_eq!(entries[0]["name"], json!("src"));
        assert!(entries.iter().any(|entry| entry["name"] == json!("说明.md")));

        let page = tree(&root, Some("src"), None).unwrap();
        assert_eq!(page["entries"][0]["path"], json!("src/main.rs"));
        assert_eq!(page["entries"][0]["type"], json!("file"));

        // 选中子目录打开：scope 是它相对仓库根的位置（目录树只展开这个子树）
        let sub = repo.join("src");
        let info = open(&sub.to_string_lossy()).unwrap();
        assert_eq!(info["scope"], json!("src"));
        assert_eq!(info["empty"], json!(false));

        assert!(tree(&root, Some("../"), None).is_err());
        assert!(tree(&root, Some("C:/Windows"), None).is_err());

        cleanup(&repo);
    }

    #[test]
    fn file_history_filters_by_path_and_pages() {
        let repo = temp_repo("file-log");
        if !repo.exists() {
            return;
        }
        write(&repo, "a.txt", "one\n");
        let first = commit_all(&repo, "first");
        write(&repo, "b.txt", "b\n");
        commit_all(&repo, "second");
        write(&repo, "a.txt", "two\n");
        let third = commit_all(&repo, "third");
        let root = repo.to_string_lossy().into_owned();

        let page = file_commits(&root, "a.txt", None, None, None, None, None, None).unwrap();
        let commits = page["commits"].as_array().unwrap();
        assert_eq!(commits.len(), 2);
        assert_eq!(commits[0]["hash"], json!(third));
        assert_eq!(commits[1]["hash"], json!(first));
        assert_eq!(page["hasMore"], json!(false));

        let page = file_commits(&root, "a.txt", None, None, None, None, Some(1), Some(1)).unwrap();
        assert_eq!(page["commits"].as_array().unwrap().len(), 1);
        assert_eq!(page["commits"][0]["hash"], json!(first));

        // 文件名里的 [ ] 是字面字符，不是 pathspec 通配符（--literal-pathspecs）
        write(&repo, "odd[1].txt", "x\n");
        let odd = commit_all(&repo, "odd name");
        let page = file_commits(&root, "odd[1].txt", None, None, None, None, None, None).unwrap();
        assert_eq!(page["commits"][0]["hash"], json!(odd));
        let p = patch(&root, "", &odd, "odd[1].txt").unwrap();
        assert!(p["patch"].as_str().unwrap().contains("+x"));

        assert!(file_commits(&root, "../a.txt", None, None, None, None, None, None).is_err());
        assert!(file_commits(&root, "C:/a.txt", None, None, None, None, None, None).is_err());

        cleanup(&repo);
    }

    #[test]
    fn authors_lists_distinct_names_and_filters_literally() {
        let repo = temp_repo("authors");
        if !repo.exists() {
            return;
        }
        write(&repo, "a.txt", "one\n");
        commit_as(&repo, "a.b", "by a dot");
        write(&repo, "a.txt", "two\n");
        let second = commit_as(&repo, "axb", "by no dot");
        write(&repo, "a.txt", "three\n");
        commit_as(&repo, "axb", "by no dot again");
        let root = repo.to_string_lossy().into_owned();

        // 按名字去重、大小写不敏感排序；两次 axb 只回一条
        let list = authors(&root, None).unwrap();
        let names: Vec<&str> = list["authors"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|value| value.as_str())
            .collect();
        assert_eq!(names, vec!["a.b", "axb"]);

        // `--fixed-strings`：a.b 只匹配字面名字，不把 axb 当正则也匹配进来
        let page = commits(&root, None, None, None, Some("a.b"), None, None).unwrap();
        let hashes: Vec<&str> = page["commits"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|value| value["hash"].as_str())
            .collect();
        assert_eq!(hashes.len(), 1);
        assert_ne!(hashes[0], second);

        let page = commits(&root, None, None, None, Some("axb"), None, None).unwrap();
        assert_eq!(page["commits"].as_array().unwrap().len(), 2);

        // 文件历史用同一套作者口径
        let page = file_commits(&root, "a.txt", None, None, None, Some("axb"), None, None).unwrap();
        assert_eq!(page["commits"].as_array().unwrap().len(), 2);

        // 控制字符进不来（拼 git 参数是字面量，仍要挡住注入形状）
        assert!(commits(&root, None, None, None, Some("a\nb"), None, None).is_err());

        cleanup(&repo);
    }

    #[test]
    fn commit_diff_and_patch_cover_root_and_modified_files() {
        let repo = temp_repo("commit");
        if !repo.exists() {
            return;
        }
        write(&repo, "a.txt", "one\n");
        let first = commit_all(&repo, "first");
        write(&repo, "a.txt", "two\n");
        write(&repo, "b.txt", "new\n");
        std::fs::remove_file(repo.join("b.txt")).unwrap();
        write(&repo, "b.txt", "new\n");
        let second = commit_all(&repo, "second");
        let root = repo.to_string_lossy().into_owned();

        let detail = commit(&root, &first).unwrap();
        assert_eq!(detail["isRoot"], json!(true));
        assert_eq!(detail["base"], json!(""));
        // 根提交没有父提交，baseTime 为 0
        assert_eq!(detail["baseTime"], json!(0));
        let files = detail["files"].as_array().unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["status"], json!("A"));

        let root_patch = patch(&root, "", &first, "a.txt").unwrap();
        assert!(root_patch["patch"].as_str().unwrap().contains("+one"));

        let detail = commit(&root, &second).unwrap();
        assert_eq!(detail["base"], json!(first));
        // 非根提交：第一父提交的时间 > 0，且早于（或等于）当前提交
        assert!(detail["baseTime"].as_u64().unwrap() > 0);
        assert!(detail["baseTime"].as_u64().unwrap() <= detail["time"].as_u64().unwrap());
        let files = detail["files"].as_array().unwrap();
        assert!(files.iter().any(|file| file["path"] == json!("a.txt")
            && file["status"] == json!("M")
            && file["added"] == json!(1)
            && file["deleted"] == json!(1)));
        assert!(files.iter().any(|file| file["path"] == json!("b.txt")
            && file["status"] == json!("A")));

        let p = patch(&root, &first, &second, "a.txt").unwrap();
        let text = p["patch"].as_str().unwrap();
        assert!(text.contains("-one"));
        assert!(text.contains("+two"));

        // 路径 / 提交号只认合法形状
        assert!(commit(&root, "--all").is_err());
        assert!(patch(&root, &first, &second, "../a.txt").is_err());

        cleanup(&repo);
    }

    #[test]
    fn file_reads_full_blob_at_a_commit() {
        let repo = temp_repo("file");
        if !repo.exists() {
            return;
        }
        write(&repo, "a.txt", "line1\nline2\nline3\n");
        let first = commit_all(&repo, "first");
        write(&repo, "a.txt", "new\n");
        let second = commit_all(&repo, "second");
        let root = repo.to_string_lossy().into_owned();

        // 取新版（second）的完整内容：是「new\n」，不是 diff
        let full = file(&root, &second, "a.txt").unwrap();
        assert_eq!(full.text, "new\n");
        assert!(!full.too_large);
        // 取旧版（first）：仍是当时的三行
        let old = file(&root, &first, "a.txt").unwrap();
        assert_eq!(old.text, "line1\nline2\nline3\n");

        // 路径 / 提交号只认合法形状；不存在的路径报失败
        assert!(file(&root, &second, "../a.txt").is_err());
        assert!(file(&root, "--all", "a.txt").is_err());
        assert!(file(&root, &second, "nope.txt").is_err());

        cleanup(&repo);
    }

    #[test]
    fn compare_reports_changes_between_two_commits() {
        let repo = temp_repo("compare");
        if !repo.exists() {
            return;
        }
        write(&repo, "a.txt", "one\n");
        let first = commit_all(&repo, "first");
        write(&repo, "a.txt", "two\n");
        write(&repo, "b.txt", "b\n");
        let second = commit_all(&repo, "second");
        let root = repo.to_string_lossy().into_owned();

        let result = compare(&root, &first, &second).unwrap();
        let files = result["files"].as_array().unwrap();
        assert!(files.iter().any(|file| file["path"] == json!("a.txt")
            && file["status"] == json!("M")));
        assert!(files.iter().any(|file| file["path"] == json!("b.txt")
            && file["status"] == json!("A")));
        assert_eq!(result["filesTruncated"], json!(false));

        cleanup(&repo);
    }

    #[test]
    fn branches_browse_history_and_tree_without_switching() {
        let repo = temp_repo("branches");
        if !repo.exists() {
            return;
        }
        write(&repo, "a.txt", "one\n");
        let first = commit_all(&repo, "first");
        let root = repo.to_string_lossy().into_owned();
        let current = open(&root).unwrap()["branch"]
            .as_str()
            .unwrap()
            .to_string();

        // 在当前这一点上拉一条 dev，再让当前分支往前走
        crate::sync::run_git(&["branch", "dev"], Some(&repo), GIT_TIMEOUT).unwrap();
        write(&repo, "b.txt", "b\n");
        let second = commit_all(&repo, "second");

        let list = branches(&root).unwrap();
        let names: Vec<&str> = list["branches"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|value| value.as_str())
            .collect();
        assert!(names.contains(&current.as_str()));
        assert!(names.contains(&"dev"));

        // dev 停在 first：历史与目录树都看不到 second 的提交 / b.txt
        let dev_commits = commits(&root, Some("dev"), None, None, None, None, None).unwrap();
        assert_eq!(dev_commits["commits"].as_array().unwrap().len(), 1);
        assert_eq!(dev_commits["commits"][0]["hash"], json!(first));
        let dev_tree = tree(&root, Some(""), Some("dev")).unwrap();
        assert!(!dev_tree["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == json!("b.txt")));
        // 这条分支上没有的目录（换分支后子目录可能就没了）回空清单，不是读取失败
        assert_eq!(
            tree(&root, Some("no-such-dir"), Some("dev")).unwrap()["entries"],
            json!([])
        );

        // 当前分支照旧看到 second
        let head_commits = commits(&root, None, None, None, None, None, None).unwrap();
        assert_eq!(head_commits["commits"][0]["hash"], json!(second));

        // 文件历史也认分支：dev 上的 a.txt 只有 first 这一笔
        let dev_a = file_commits(&root, "a.txt", Some("dev"), None, None, None, None, None).unwrap();
        assert_eq!(dev_a["commits"].as_array().unwrap().len(), 1);
        assert_eq!(dev_a["commits"][0]["hash"], json!(first));

        // 分支名拼进 refs/heads/，不接受选项形状；不存在的分支照实报错
        assert!(commits(&root, Some("--all"), None, None, None, None, None).is_err());
        assert!(commits(&root, Some("no-such-branch"), None, None, None, None, None).is_err());

        // 浏览分支不切工作区：HEAD 仍在原来那条分支
        assert_eq!(open(&root).unwrap()["branch"], json!(current));

        cleanup(&repo);
    }

    #[test]
    fn binary_patch_is_flagged_instead_of_decoded() {
        let repo = temp_repo("binary");
        if !repo.exists() {
            return;
        }
        write(&repo, "a.txt", "one\n");
        let first = commit_all(&repo, "first");
        std::fs::write(repo.join("bin.dat"), [0u8, 1, 2, 255]).unwrap();
        let second = commit_all(&repo, "binary");
        let root = repo.to_string_lossy().into_owned();

        let detail = commit(&root, &second).unwrap();
        let file = detail["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == json!("bin.dat"))
            .unwrap();
        assert_eq!(file["binary"], json!(true));

        let result = patch(&root, &first, &second, "bin.dat").unwrap();
        assert_eq!(result["binary"], json!(true));

        cleanup(&repo);
    }
}
