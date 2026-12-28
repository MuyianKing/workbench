//! IPC 命令层。
//!
//! 命名用 snake_case，渲染层的适配层负责把 camelCase 方法名映射过来，
//! 这样前端的 `WorkbenchApi` 契约不用改一个字。
//!
//! 这一层刻意做薄：只做「取原始数据 / 落盘 / 调系统能力」，不做业务语义。
//! 合并、排序、收敛、状态机都在 `packages/` 与渲染层，那边有测试、改起来也是 HMR 秒级。
//!
//! **命令的同步 / 异步约定**：`#[tauri::command]` 默认落在「阻塞」执行上下文 ——
//! 函数体会在 IPC 处理器所在的那个线程（也就是主线程）上内联跑完，所以「起一个子进程」
//! 或「解一张图」会把窗口消息循环一起堵住，表现是界面卡死而不是慢
//! （踩过一次：启动时的包管理器探测加壁纸缩略图，让整个窗口好几秒点不动）。
//! 因此凡是会起子进程、读写文件、解码图片、跑 SQL 的命令一律标 `(async)` ——
//! 宏会把它生成为 `async_runtime::spawn`，函数体落到工作线程上，主线程只管回包。
//! 只有纯内存读写与窗口控制保持同步：它们没有可观的等待。

use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::OnceLock;
use tauri::{AppHandle, Manager, WebviewWindow};

use crate::design;
use crate::fs_util;
use crate::paths;
use crate::store::JsonStore;
use crate::system;
use crate::token;

/// 主数据 / 主题文件 / 用量快照 / 工作日志各一份去抖存储
static DATA: OnceLock<JsonStore> = OnceLock::new();
static THEME: OnceLock<JsonStore> = OnceLock::new();
static TOKEN: OnceLock<JsonStore> = OnceLock::new();
static WORK_LOG: OnceLock<JsonStore> = OnceLock::new();

pub fn data_store() -> &'static JsonStore {
    DATA.get_or_init(|| JsonStore::new(paths::data_file, "保存项目数据"))
}

pub fn theme_store() -> &'static JsonStore {
    THEME.get_or_init(|| JsonStore::new(paths::theme_file, "保存主题与外观"))
}

pub fn token_store() -> &'static JsonStore {
    TOKEN.get_or_init(|| JsonStore::new(paths::token_file, "保存 token 用量数据"))
}

/// 工作日志单独一份文件：本机读写是权威；多机共享走 `work_log_sync_*` 的分片同步（见 paths.rs 与 sync.rs）
pub fn work_log_store() -> &'static JsonStore {
    WORK_LOG.get_or_init(|| JsonStore::new(paths::work_log_file, "保存工作日志"))
}

// 笔记没有数据文件：它就是用户挑的那个文件夹里的 .md 文件（见 notes.rs），
// 所以这里没有第五份 JsonStore，也没有 load / save / flush。

/// 启动时载入各份数据（原始 JSON；收敛由 TS 侧负责）
pub fn load_all() {
    // 先做一次性的文件改名：必须早于 token_store().load()，否则会先按新名字读到空文件
    paths::migrate_legacy_files();
    // 载入失败不挡启动（渲染层拿 `*_load` 的 Err 决定怎么降级），但要在控制台留痕
    for (label, result) in [
        ("workbench-data", data_store().load()),
        ("theme", theme_store().load()),
        ("token-usage", token_store().load()),
        ("work-log", work_log_store().load()),
        ("ai-news", crate::ai_news::ai_news_store().load()),
        ("etf", crate::etf::etf_store().load()),
        ("vault", crate::vault::vault_store().load()),
        // 独立 Markdown 编辑窗口自己的明暗：首屏脚本要用到它（见 md_window.rs）
        ("markdown-window", crate::md_window::load_prefs()),
    ] {
        if let Err(err) = result {
            crate::error_log::error(label, format!("载入失败：{err}"));
        }
    }
}

/// 退出前同步落盘，防止防抖窗口内的改动丢失
pub fn flush_all() {
    data_store().flush_sync();
    theme_store().flush_sync();
    token_store().flush_sync();
    work_log_store().flush_sync();
    crate::ai_news::ai_news_store().flush_sync();
    crate::etf::etf_store().flush_sync();
    crate::vault::vault_store().flush_sync();
    crate::pin::pin_store().flush_sync();
    crate::ball::ball_store().flush_sync();
    crate::md_window::flush_prefs();
}

// ---------- 数据文件 ----------

#[tauri::command]
pub fn data_load() -> Result<Value, String> {
    data_store().read()
}

#[tauri::command]
pub fn data_save(value: Value) {
    data_store().set(value);
    data_store().schedule();
}

#[tauri::command]
pub fn theme_load() -> Result<Value, String> {
    theme_store().read()
}

#[tauri::command]
pub fn theme_save(value: Value) {
    theme_store().set(value);
    theme_store().schedule();
}

#[tauri::command]
pub fn token_load() -> Result<Value, String> {
    token_store().read()
}

#[tauri::command]
pub fn token_save(value: Value) {
    token_store().set(value);
    token_store().schedule();
}

// ---------- 工作日志（本机文件；多机共享走分片同步） ----------

#[tauri::command]
pub fn work_log_load() -> Result<Value, String> {
    work_log_store().read()
}

#[tauri::command]
pub fn work_log_save(value: Value) {
    work_log_store().set(value);
    work_log_store().schedule();
}

/// 读一个项目仓库的提交记录（只读、本地；工作日志的「从提交生成」用）。
/// 会起 git 子进程，异步执行 —— 阻塞在主线程上会把窗口消息循环一起堵住。
#[tauri::command(async)]
pub fn project_git_log(
    dir: String,
    since: Option<i64>,
    until: Option<i64>,
    branch: Option<String>,
) -> Result<Value, String> {
    crate::project_git::log(&dir, since, until, branch.as_deref())
}

/// 读一个项目仓库的本地分支清单（只读，给「从提交生成」的分支下拉用）。
#[tauri::command(async)]
pub fn project_git_branches(dir: String) -> Result<crate::project_git::ProjectGitBranches, String> {
    crate::project_git::branches(&dir)
}

/// 项目卡的 git pull：用户点它才在项目目录里跑一次 `git pull --ff-only`。
/// 要出网、要等 git，异步执行 —— 也只在用户明确点这一下时才会写项目工作区。
#[tauri::command(async)]
pub fn project_git_pull(
    dir: String,
) -> Result<crate::project_git::ProjectGitPull, String> {
    crate::project_git::pull(&dir)
}

// ---------- 笔记（用户自己挑的一个文件夹，见 notes.rs） ----------
//
// 这一组只认「相对笔记根的路径」，越界与非法名字在 notes.rs 里挡住。
// 一律异步：它们都是实打实的磁盘读写，笔记本还可能落在网络盘上。

/// 列目录（平铺的清单：文件夹 + markdown 文件）；树由渲染层组
#[tauri::command(async)]
pub fn note_scan(root: String) -> Result<Vec<Value>, String> {
    crate::notes::scan(&root)
}

/// 读正文；连此刻的 mtime 一起回来（写盘时当基准）
#[tauri::command(async)]
pub fn note_read(root: String, rel: String) -> Result<Value, String> {
    crate::notes::read(&root, &rel)
}

/// 写正文（编辑器防抖后落盘）：临时文件 + 改名，不留半篇。
/// 传了 expected_mtime_ms 就先核一遍——别处改过 / 文件没了就拒绝写，回来的是新 mtime
#[tauri::command(async)]
pub fn note_write(
    root: String,
    rel: String,
    content: String,
    expected_mtime_ms: Option<u64>,
) -> Result<u64, String> {
    crate::notes::write(&root, &rel, &content, expected_mtime_ms)
}

/// 新建一个文件夹或一篇空笔记
#[tauri::command(async)]
pub fn note_create(root: String, rel: String, is_dir: bool) -> Result<(), String> {
    crate::notes::create(&root, &rel, is_dir)
}

/// 改名；回来的是改完之后的相对路径（后缀由 Rust 补，见 notes.rs）
#[tauri::command(async)]
pub fn note_rename(root: String, rel: String, name: String) -> Result<String, String> {
    crate::notes::rename(&root, &rel, &name)
}

/// 把一个条目移进某个文件夹（拖动）；`target_dir` 为空串表示移到笔记根
#[tauri::command(async)]
pub fn note_move(root: String, rel: String, target_dir: String) -> Result<String, String> {
    crate::notes::move_entry(&root, &rel, &target_dir)
}

/// 删除；文件夹连整棵子树一起删（界面上先确认过）
#[tauri::command(async)]
pub fn note_delete(root: String, rel: String) -> Result<(), String> {
    crate::notes::delete(&root, &rel)
}

/// 上传一张图片到**图片仓库**（笔记里粘贴的图片走这条路）。
///
/// `data` 是整张图的 base64（渲染层从粘贴的图片里读到的字节，原样过来）。
/// 回来的是它在仓库里的相对路径与分支 —— 访问地址（raw URL）由渲染层按仓库地址拼，
/// 那是纯计算，留在有测试的那一侧（见 packages/notes/src/note-image.ts）。
#[tauri::command(async)]
pub fn note_image_upload(
    repo: String,
    dir: String,
    name: String,
    data: String,
) -> Result<Value, String> {
    let bytes = crate::encoding::base64_decode(&data)
        .ok_or_else(|| "图片数据读不出来（base64 解不开）".to_string())?;
    crate::sync::publish_image(&repo, &dir, &name, &bytes)
}

/// 素材管理：图片仓库里现有的图（顺手把本地克隆拉到最新）。
///
/// 只回仓库里那个图片子目录中的图片文件；「谁被引用了多少次」由渲染层拿笔记正文去算
/// （那是纯计算，见 packages/notes/src/note-image.ts）。
#[tauri::command(async)]
pub fn note_images_list(repo: String, dir: String) -> Result<Value, String> {
    crate::sync::list_images(&repo, &dir)
}

/// 素材管理：批量删掉仓库里的图片（一次提交、一次推送）。
///
/// `paths` 是列表回来的那种「仓库内相对路径」，越界与非法路径在 sync.rs 里逐条挡住。
/// `dirs` 是允许的目录（并集：共享层 + 旧层），删图只要落在其中之一即可。
#[tauri::command(async)]
pub fn note_images_delete(repo: String, dirs: Vec<String>, paths: Vec<String>) -> Result<Value, String> {
    crate::sync::delete_images(&repo, &dirs, &paths)
}

/// 把旧层的图搬到 origin 共享层，并改写笔记本正文里的图片 URL（两个仓库各提交一次）。
/// renames / replacements 由渲染层的纯函数算好，这里只做参数转发。
#[tauri::command(async)]
pub fn note_images_migrate(
    repo: String,
    root: String,
    old_dir: String,
    new_dir: String,
    renames: Vec<crate::sync_images::ImageMigrationRename>,
    replacements: Vec<crate::sync_images::ImageUrlReplacement>,
) -> Result<crate::sync_images::ImageMigrationResult, String> {
    crate::sync::migrate_images(&repo, &root, &old_dir, &new_dir, &renames, &replacements)
}

/// 笔记本里所有笔记的正文（引用计数用）：只读盘、不做任何过滤与统计
#[tauri::command(async)]
pub fn note_scan_texts(root: String) -> Result<Value, String> {
    crate::notes::scan_texts(&root)
}

/// 笔记同步：把**这个笔记文件夹本身**与它自己的 `origin` 对齐（提交 → pull --rebase → 推送）。
///
/// 远端不在参数里 —— 同步到哪儿就是这个文件夹连着的那个仓库（见 sync::sync_notes）。
/// 与另一个仓库（图片）一样，凭据要么是已登录账号的 token、要么是系统里 git 配好的那一套；
/// 冲突与「文件夹里还留着半截 rebase」这类情况一律收敛成一句给用户看的话。
#[tauri::command(async)]
pub fn note_sync(dir: String) -> Result<Value, String> {
    crate::sync::sync_notes(&dir)
}

/// 只拉不推（进笔记页 / 窗口聚焦时后台对齐远端用的那一下）：远端有新东西就落到本地工作树。
/// 不提交本机的改动 —— 推送是 note_sync 的事，只放在停笔 / 切页那几处
#[tauri::command(async)]
pub fn note_pull(dir: String) -> Result<Value, String> {
    crate::sync::pull_notes(&dir)
}

/// 探测笔记文件夹的 git 状态（有没有仓库、origin 是什么）：只读，界面拿它决定给不给同步入口
#[tauri::command(async)]
pub fn note_repo_state(dir: String) -> Result<crate::sync::NoteRepoStateWire, String> {
    crate::sync::repo_state(&dir)
}

// ---------- 视频（用户自己挑的一个文件夹里的 MP4，见 video.rs） ----------
//
// 扫描是实打实的磁盘遍历，异步；授权要读一次文件头，同样异步。

/// 递归列出视频文件夹（平铺的清单：文件夹 + MP4 文件，带字节数）；树由渲染层组
#[tauri::command(async)]
pub fn video_scan(root: String) -> Result<Vec<Value>, String> {
    crate::video::scan(&root)
}

/// 把一个视频交给 webview 播放（asset 协议）：核过它确实是 MP4 再按**单个文件**授权。
/// 与 allow_background 同一条边界 —— tauri.conf.json 的 assetProtocol.scope 保持为空，
/// 授权一律在运行时按文件给。
#[tauri::command(async)]
pub fn allow_video(app: AppHandle, path: String) -> Result<(), String> {
    crate::video::allow(&path)?;
    app.asset_protocol_scope()
        .allow_file(&path)
        .map_err(|err| format!("无法把这个视频交给界面播放：{err}"))
}

// ---------- 技能（skill：住在笔记仓库的一个子目录里，见 skills.rs） ----------
//
// 六条全是实打实的磁盘读写（还有本地 git 调用），一律异步。
// 名字的合法性在这里再挡一道（skills.rs 的 require_id / rel_of），
// 但「叫什么、装到哪」由渲染层决定 —— 这一层只认路径与动作。

/// 技能库里的技能（id / 文件数 / SKILL.md 原文）；名字与描述由渲染层解析
#[tauri::command(async)]
pub fn skill_list(root: String, dir: String) -> Result<Vec<Value>, String> {
    crate::skills::list(&root, &dir)
}

/// 技能库与它的仓库：从选中的技能库目录往上找最近的 `.git`（见 skills::state）。
/// 回的 `repo` / `libraryRel` 就是后面每条技能通道要用的那两个值
#[tauri::command(async)]
pub fn skill_state(dir: String) -> Result<Value, String> {
    crate::skills::state(&dir)
}

/// 同步技能库所在的仓库：只提交技能库那一层，再拉、再推（见 skills::sync）
#[tauri::command(async)]
pub fn skill_sync(root: String, dir: String) -> Result<Value, String> {
    crate::skills::sync(&root, &dir)
}

/// 只拉不推（进技能页 / 窗口聚焦时后台对齐远端用，见 skills::pull）：
/// 远端有新东西就落到本地工作树；不提交、不推本机改动
#[tauri::command(async)]
pub fn skill_pull(root: String, dir: String) -> Result<Value, String> {
    crate::skills::pull(&root, &dir)
}

/// 把技能库下的当前改动提交一次（内容没变、还不是仓库都不报错，见 skills::commit）
#[tauri::command(async)]
pub fn skill_commit(root: String, dir: String, message: String) -> Result<Value, String> {
    crate::skills::commit(&root, &dir, &message)
}

/// 某个技能的版本历史（它在笔记仓库里的提交记录，新的在前）
#[tauri::command(async)]
pub fn skill_history(
    root: String,
    dir: String,
    id: String,
    limit: Option<usize>,
) -> Result<Vec<Value>, String> {
    crate::skills::history(&root, &dir, &id, limit)
}

/// 恢复到指定版本（旧版内容检出并提交一次恢复记录）
#[tauri::command(async)]
pub fn skill_restore(root: String, dir: String, id: String, hash: String) -> Result<Value, String> {
    crate::skills::restore(&root, &dir, &id, &hash)
}

/// 版本对比：某个版本里这个技能的全部文件 + 工作区里现在的那份（两侧同一种形状），
/// 「版本历史」里点「对比」时走它 —— 恢复之前先看清楚改了什么
#[tauri::command(async)]
pub fn skill_version_compare(
    root: String,
    dir: String,
    id: String,
    hash: String,
) -> Result<Value, String> {
    crate::skills::version_compare(&root, &dir, &id, &hash)
}

/// 从本机一个文件夹把技能导入技能库（复制，同名已存在时报错）
#[tauri::command(async)]
pub fn skill_import(root: String, dir: String, source: String, id: String) -> Result<Value, String> {
    crate::skills::import_skill(&root, &dir, &source, &id)
}

/// 把技能安装到指定项目（`<项目>/.agents/skills/<id>/`）；目标已存在且未确认覆盖时报错
#[tauri::command(async)]
pub fn skill_install(
    root: String,
    dir: String,
    id: String,
    project_dir: String,
    overwrite: bool,
) -> Result<Value, String> {
    crate::skills::install(&root, &dir, &id, &project_dir, overwrite)
}

/// 库与各项目副本的全部文本文件（只读）：渲染层比对「项目里有没有要更新回来的内容」
#[tauri::command(async)]
pub fn skill_installed_versions(
    root: String,
    dir: String,
    id: String,
    project_dirs: Vec<String>,
) -> Result<Value, String> {
    crate::skills::installed_versions(&root, &dir, &id, &project_dirs)
}

/// 技能目录里的全部文件（相对路径 + 字节数）：多文件编辑的清单
#[tauri::command(async)]
pub fn skill_files(root: String, dir: String, id: String) -> Result<Vec<Value>, String> {
    crate::skills::files(&root, &dir, &id)
}

// ---------- 知识库（仓库里 raw/ + data/ 两层的独立项目，见 kb.rs） ----------
//
// 清单与正文读取是只读的；写全是受控动作（源头同步 / 删知识库 / 删文件 / 写清单 /
// 迁移 / 重建索引 / 删条目），各有明确的前缀边界。git 的提交与推送在 sync.rs
// （kb_sync / kb_pull），仓库探测复用 note_repo_state（它本来就是「对任意文件夹、
// 认它自己的 origin」的通用实现）。

/// 扫知识库文件夹：平铺清单（**任意后缀** —— 原始资料可能是 pdf / docx 任何东西）
/// + 清单文件 `raw/kb.json` 的原文（没有就是空串，不是错误）+ 本机关联的源头文件夹
/// 指纹（`links` 是「知识库名 → 本机文件夹」，状态判定「本地为准」用）
#[tauri::command(async)]
pub fn kb_scan(root: String, links: Vec<crate::kb::SourceLink>) -> Result<Value, String> {
    crate::kb::scan(&root, &links)
}

/// 读一个文件的文本：只认 raw/ 与 data/ 两层；越界一律挡。 是本机关联
/// （知识库名 → 源头文件夹）：raw 层的文件本机里有就读本机的（最新内容）
#[tauri::command(async)]
pub fn kb_read(root: String, rel: String, links: Vec<crate::kb::SourceLink>) -> Result<String, String> {
    crate::kb::read(&root, &rel, &links)
}

/// 重建 `data/_catalog.md` 与 `data/index.json`（索引只由应用生成）。
/// `generated_at` 由渲染层给：本机时区的今天，只有渲染层知道本机的今天。
#[tauri::command(async)]
pub fn kb_index_build(root: String, generated_at: String) -> Result<Value, String> {
    crate::kb::index_build(&root, &generated_at)
}

/// 一批原始文件的内容指纹（逻辑路径 → SHA-256）：跨设备判定「已入库 / 有更新」用，
/// 只算渲染层挑出来的那些（有条目指向的）。单个文件读不到就不放进结果，渲染层回落 mtime
#[tauri::command(async)]
pub fn kb_fingerprints(root: String, rels: Vec<String>) -> Result<Value, String> {
    crate::kb::fingerprints(&root, &rels)
}

/// 删除条目（受控例外）：只认 `data/` 下的 `.md`，生成物 `_catalog.md`、遗留的
/// `data/raw/` 与越界路径一律拒（见 kb.rs 的 delete_entries）
#[tauri::command(async)]
pub fn kb_entry_delete(root: String, rels: Vec<String>) -> Result<Value, String> {
    crate::kb::delete_entries(&root, &rels)
}

/// 源头同步：把本机关联的源头文件夹复制进 `raw/<名字>/`（新增 / 有变化才复制，
/// 不删除）。添加知识库（全量）与清洗前的源头同步（增量）共用
#[tauri::command(async)]
pub fn kb_source_sync(root: String, name: String, dir: String) -> Result<Value, String> {
    crate::kb::source_sync(&root, &name, &dir)
}

/// 删一个知识库的两层：`raw/<名字>/` 与 `data/<名字>/`（存在才删）；源头文件夹不动
#[tauri::command(async)]
pub fn kb_delete_tree(root: String, name: String) -> Result<Value, String> {
    crate::kb::delete_tree(&root, &name)
}

/// 删一个原始文件：仓库里那份与关联的源头文件夹里那份一起删（dir 为空串 = 没有关联）
#[tauri::command(async)]
pub fn kb_file_delete(
    root: String,
    name: String,
    dir: String,
    rels: Vec<String>,
) -> Result<Value, String> {
    crate::kb::file_delete(&root, &name, &dir, &rels)
}

/// 生成仓库根的 AGENTS.md（给进仓库的 AI 描述结构与用法）：已存在时不覆盖。
/// 添加知识库与迁移之后由渲染层调一次
#[tauri::command(async)]
pub fn kb_agents_doc(root: String) -> Result<Value, String> {
    crate::kb::agents_doc_write(&root)
}

/// 写清单文件 `raw/kb.json`（内容由渲染层拼好，这里挡一层「必须是合法 JSON」）
#[tauri::command(async)]
pub fn kb_config_write(root: String, content: String) -> Result<Value, String> {
    crate::kb::config_write(&root, &content)
}

/// 旧结构一次性迁移：来源复制进 raw/、kb/ 搬进 data/、source 前缀改写、旧 index/ 删除、
/// 清单落盘（见 kb.rs 的 migrate）。只能迁移一次
#[tauri::command(async)]
pub fn kb_migrate(
    root: String,
    sources: Vec<crate::kb::SourceLink>,
    manifest: String,
) -> Result<Value, String> {
    crate::kb::migrate(&root, &sources, &manifest)
}

/// 与知识库仓库自己的 origin 同步一次（提交 → 拉 → 推，提交信息 `kb: <设备名>`）。
/// 清洗前上传原始文件、清洗后推条目、用户手点同步，走的都是它
#[tauri::command(async)]
pub fn kb_sync(dir: String) -> Result<Value, String> {
    crate::sync::sync_kb(&dir)
}

/// 只拉不推（打开页面时后台对齐远端用的那一下）：远端有新东西就落到本地工作树。
/// 不提交本机的改动 —— 那是同步（kb_sync）的事
#[tauri::command(async)]
pub fn kb_pull(dir: String) -> Result<Value, String> {
    crate::sync::pull_kb(&dir)
}

// ---------- AI 助手（驱动本机的 Pi 整理知识库，见 ai.rs） ----------
//
// 这一组是全应用唯一会「写知识库内容」的地方，而且写的人是那个子进程、不是应用自己。
// 密钥与提示词都不经过渲染层：渲染层只报「用哪个提供方、什么模型、提示词是什么」，
// 取密钥与写提示词文件都在 Rust 侧（见 ai.rs 的文件头）。

/// 探测 AI 运行时：内置的 Pi（resources/pi）优先，退回 PATH 上的全局 pi。
/// 渲染层拿它决定 AI 助手页给哪种提示、命令怎么拼（内置时用 node 直跑 cli.js）。
#[tauri::command(async)]
pub fn ai_runtime(app: AppHandle) -> Result<crate::ai::AiRuntimeStatus, String> {
    crate::ai::runtime(&app)
}

/// 写 AI 服务的 models.json（模型管理弹窗里保存 / 增删 / 停用之后调；细则见 ai.rs 的
/// models_write）。传进来的是**当前启用着的那些服务**，整份重写。
/// 密钥不进这份文件 —— models.json 里只有 `$WORKBENCH_AI_KEY` 的环境变量引用。
#[tauri::command(async)]
pub fn ai_models_write(providers: Vec<crate::ai::ProviderInput>) -> Result<(), String> {
    crate::ai::models_write(&providers)
}

/// 从**用户自己那个端点**拉一份模型列表（「添加服务」里粘完 Key / 点「获取列表」时调）。
/// `secret` 空串表示用凭据管理器里存着的那把（编辑已经保存过的服务时不必重填）。
/// 地址由 baseUrl 与 API 形态推出来（`{baseUrl}/models`），见 ai.rs 的 models_url。
#[tauri::command(async)]
pub fn ai_models_fetch(
    base_url: String,
    api: String,
    provider: String,
    secret: String,
) -> Result<Vec<Value>, String> {
    crate::ai::models_fetch(&base_url, &api, &provider, &secret)
}

/// 在一条会话里跑一轮（会话没在跑就把它起起来）。输出与退出照旧走 `session:lines` /
/// `session:exit`，渲染层按会话 id 前缀 `ai:` 接住（它不属于任何项目终端）。
/// 提示词空串 = 只把进程起起来（打开旧会话读历史走这条）。
///
/// `images` 是用户随这一句贴的图（形状见 ai.rs 的 `ImageInput`）：与提示词进**同一行**
/// JSON（Pi 的 `prompt` 命令收 `images`）—— 只有图没有字的一句也算「发了话」。
///
/// `permission` 是权限模式（`auto-edit` / `full`，形状在 packages/ai/src/ai.ts）：自动编辑时
/// ai.rs 会加载一份 `tool_call` 钩子扩展，模型要执行命令时先回头问一次 —— 那次询问是
/// stdout 上的 `extension_ui_request`，答复经下面的 `session_write` 回给它。
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
pub fn ai_run(
    app: AppHandle,
    session_id: String,
    dir: String,
    prompt: String,
    images: Vec<crate::ai::ImageInput>,
    program: String,
    args: Vec<String>,
    provider: String,
    permission: String,
    skills: Vec<crate::ai::AiSkillRef>,
) -> Result<u32, String> {
    crate::ai::run(
        &app, session_id, dir, prompt, images, program, args, provider, permission, skills,
    )
}

/// 删掉一条会话的留档（Pi 写在数据目录下的会话文件），返回删掉几个。
/// **渲染层先收进程再调这里**：活着的进程还在往那个文件里写（见 ai.rs 的 session_delete）。
#[tauri::command(async)]
pub fn ai_session_delete(session_id: String) -> Result<usize, String> {
    crate::ai::session_delete(&session_id)
}

/// 存 / 覆盖某个提供方的 API Key（进 Windows 凭据管理器，不回显、不落 JSON）
#[tauri::command(async)]
pub fn ai_key_save(provider: String, secret: String) -> Result<(), String> {
    crate::ai::key_save(&provider, &secret)
}

/// 这个提供方配过 Key 没有（只回有没有，界面显示「已配置 / 未配置」）
#[tauri::command(async)]
pub fn ai_key_state(provider: String) -> Result<bool, String> {
    crate::ai::key_state(&provider)
}

/// 清掉某个提供方的 Key
#[tauri::command(async)]
pub fn ai_key_clear(provider: String) -> Result<(), String> {
    crate::ai::key_clear(&provider)
}

// ---------- Pi 的技能（AI 助手页那颗「技能」按钮，见 pi_skills.rs）----------
//
// 两条技能根（全局 `%USERPROFILE%\.agents\skills`、项目 `<工作目录>\.agents\skills`）由渲染层
// 各自拼好传进来 —— Rust 这侧只管「在这个根里列 / 装 / 卸」。装进来的东西只落盘：
// 包里的脚本一概不执行。

/// 一个技能根里的技能（根不存在就是空表）
#[tauri::command(async)]
pub fn pi_skill_list(root: String) -> Result<Vec<Value>, String> {
    crate::pi_skills::list(&root)
}

/// 装一个本地 zip 到某个技能根（同名先报错，确认过再带 overwrite 重调）
#[tauri::command(async)]
pub fn pi_skill_install_zip(
    root: String,
    zip: String,
    id: Option<String>,
    overwrite: bool,
) -> Result<Value, String> {
    crate::pi_skills::install_zip(&root, &zip, id, overwrite)
}

/// 装一个本地文件夹到某个技能根（那个文件夹本身就是一个技能：根上要有 SKILL.md）。
/// **不走 git** —— 装进用户目录这件事不该顺手替他在他的仓库里提交一次（见 pi_skills.rs）。
#[tauri::command(async)]
pub fn pi_skill_install_dir(
    root: String,
    source: String,
    id: Option<String>,
    overwrite: bool,
) -> Result<Value, String> {
    crate::pi_skills::install_dir(&root, &source, id, overwrite)
}

/// 从用户粘的地址装（GET 一次、跟随跳转；这是应用的一条出口，见 AGENTS.md 的清单）
#[tauri::command(async)]
pub fn pi_skill_install_url(
    root: String,
    url: String,
    id: Option<String>,
    overwrite: bool,
) -> Result<Value, String> {
    crate::pi_skills::install_url(&root, &url, id, overwrite)
}

/// 卸掉一个技能（删掉那个技能目录整棵；界面那一侧先问过一次）
#[tauri::command(async)]
pub fn pi_skill_remove(root: String, id: String) -> Result<(), String> {
    crate::pi_skills::remove(&root, &id)
}

/// 数据目录。**固定一个位置**（安装版 `%APPDATA%\Workbench\data`，开发版
/// `%APPDATA%\Workbench-dev\data`，见 paths.rs 的文件头），
/// 这里只是把它报给界面 —— 设置里「关于」那一屏要如实显示数据放在哪儿。
#[tauri::command]
pub fn data_dir() -> String {
    paths::data_dir().to_string_lossy().into_owned()
}

/// 渲染层的未捕获异常（入口上的 `window.onerror` / `unhandledrejection` / Vue 的
/// `errorHandler` 转发过来）。渲染层连 stderr 都没有，dev 控制台之外正式版一片空白 ——
/// 与 Rust 侧的失败进同一份 error.log，排查「白了一下 / 弹一下就没了」时有据可查。
#[tauri::command(async)]
pub fn frontend_error(message: String, stack: Option<String>) -> Result<(), String> {
    crate::error_log::error("渲染层", &match stack {
        Some(stack) if !stack.trim().is_empty() => format!("{message}\n{stack}"),
        _ => message,
    });
    Ok(())
}

// ---------- 窗口控制 ----------

#[tauri::command]
pub fn window_minimize(window: WebviewWindow) {
    let _ = window.minimize();
}

/// 自绘标题栏的第三个按钮：最大化 / 还原，返回切换后的状态
#[tauri::command]
pub fn window_toggle_maximize(window: WebviewWindow) -> bool {
    let maximized = window.is_maximized().unwrap_or(false);
    if maximized {
        let _ = window.unmaximize();
    } else {
        let _ = window.maximize();
    }
    !maximized
}

/// 关闭按钮 = 收进托盘（与 Electron 版一致），退出只能从托盘菜单走。
/// 只 hide：任务栏按钮由系统随隐藏自动摘掉，不要 set_skip_taskbar（理由见 main.rs 的 show_main_window）。
#[tauri::command]
pub fn window_close(window: WebviewWindow) {
    let _ = window.hide();
}

#[tauri::command]
pub fn window_is_maximized(window: WebviewWindow) -> bool {
    window.is_maximized().unwrap_or(false)
}

/// 程序名称，落在系统自己画的两处：**窗口标题**（任务栏悬停提示）与**托盘提示**。
/// 自绘的那条标题栏归渲染层，这里只管系统这两处 —— 少了它，改完名字任务栏上还是
/// 构建时那个名字，两边对不上。
///
/// 名称的收敛（去首尾空白、空串回默认名、截断到上限）在 `packages/appearance/src/app-name.ts`，
/// 到这里的一定是已经收好的值：两端各写一份判定迟早会分叉（那个文件的注释也是这么说的）。
///
/// 做成命令而不是启动时读一次 theme.json：设置里改完要立刻生效。
/// 启动那一次由渲染层同一个 watch 补上，而窗口要到页面加载完才显示（见 create_main_window），
/// 中间那一下本来也看不见。
#[tauri::command]
pub fn set_app_name(window: WebviewWindow, app: AppHandle, name: String) {
    let _ = window.set_title(&name);
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some(name.as_str()));
    }
}

/// 应用自身的版本号（「关于」那一屏要显示）。
///
/// 取自 `tauri.conf.json` 编译期内嵌的那一份，与安装包、`package.json` 同一个来源 ——
/// 界面上不写死，免得改了版本号只有一处忘。
#[tauri::command]
pub fn app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

// ---------- Token 用量 ----------

#[tauri::command(async)]
pub fn token_zcode_rows() -> Result<Vec<Value>, String> {
    token::zcode_rows()
}

/// DSH 会话文件的多帧 zstd 解压：浏览器没有 zstd 解码 API，只能留在 Rust
#[tauri::command(async)]
pub fn token_zstd_decode(path: String) -> Result<String, String> {
    let buf = std::fs::read(path.as_str()).map_err(|err| format!("读取失败: {err}"))?;
    Ok(token::zstd_decode_frames(&buf))
}

/// 本机设备标识（Token 同步用）；首次调用生成并落盘
#[tauri::command(async)]
pub fn token_device() -> Result<crate::sync::TokenDevice, String> {
    crate::sync::device_info()
}

/// 认领向导：本机设备身份 + 是否「刚生成还没认领」。
#[tauri::command(async)]
pub fn device_claim_state() -> Result<crate::sync::DeviceClaimState, String> {
    crate::sync::device_claim_state()
}

/// 认领向导：把本机设备 id 改回认领的那台旧设备（`fresh` 一并抹掉）。
#[tauri::command(async)]
pub fn device_claim_set(id: String) -> Result<(), String> {
    crate::sync::set_device(&id)
}

/// 认领向导：用户「暂不处理」——保留当前 id，只抹掉 `fresh`，不再提示。
#[tauri::command(async)]
pub fn device_claim_dismiss() -> Result<(), String> {
    crate::sync::clear_device_fresh()
}

/// 认领向导：删除「误生成的新 id」在同步仓库里的全部分片。
#[tauri::command(async)]
pub fn device_claim_delete_shards(
    repo: String,
    device: String,
) -> Result<crate::sync::DeviceShardsDeleted, String> {
    crate::sync::delete_device_shards(&repo, &device)
}

/// 认领向导：把指定旧设备的网关流水副本回灌本机 `usage.jsonl`，返回新增行数。
#[tauri::command(async)]
pub fn device_claim_import_gateway(repo: String, device: String) -> Result<usize, String> {
    crate::sync::claim_import_gateway_rows(&repo, &device)
}

/// CodeBuddy 扩展日志的文件清单（路径 / 修改时间 / 大小），不含文件内容。
/// 内容由渲染层按需再读（`fs_read_text`）——日志加起来有近十兆，
/// 闲着的时候没必要每分钟搬一遍（见适配层里的签名缓存）。
#[tauri::command(async)]
pub fn token_codebuddy_files() -> Result<Value, String> {
    token::codebuddy_log_files()
}

/// DeepSeek Harness 的会话文件清单（路径 / 修改时间 / 大小），不含内容。
/// 内容要先逐帧解压，走 `token_zstd_decode`（浏览器没有 zstd 解码 API）。
#[tauri::command(async)]
pub fn token_dsh_sessions() -> Result<Value, String> {
    token::dsh_session_files()
}

/// WorkBuddy 的会话正文清单（路径 / 修改时间 / 大小），不含内容。
/// 正文没有压缩，渲染层自己按路径读回来解析（`fs_read_text`），不用再经 Rust 一趟。
#[tauri::command(async)]
pub fn token_workbuddy_sessions() -> Result<Value, String> {
    token::workbuddy_session_files()
}

/// 把本机的用量快照写进同步仓库并推送（**只推用量**，外观配置走 `token_sync_config`）；
/// 返回 `{ changed, pushed, log }`。
///
/// 这里刻意**没有** config 参数：两个目录各是一个出口，用量这条通道碰不到 `config/` ——
/// 留一个可选参数在这儿，等于让「用量同步顺手把外观也推了」再次成为可能。
///
/// 凭据要么是已登录账号的 token、要么是系统里 git 配好的那一套（见 oauth::git_credentials）。
#[tauri::command(async)]
pub fn token_sync_publish(repo: String, device: String, shard: Value) -> Result<Value, String> {
    crate::sync::publish(&repo, &device, Some(&shard), None)
}

/// 把本机网关流水推进同步仓库：`gateway-usage/<设备id>/<YYYY-MM>.jsonl`。
///
/// 行由 Rust 侧从本地 `usage.jsonl` 现读并脱敏（`rows_for_sync`），不走 IPC ——
/// 流水会随时间变长，整份塞进命令参数没有好处。只碰自己设备的目录。
#[tauri::command(async)]
pub fn gateway_sync_publish(repo: String, device: String) -> Result<Value, String> {
    if repo.trim().is_empty() {
        return Err("没有配置同步仓库".into());
    }
    let rows = crate::wb_usage::rows_for_sync(&crate::sync::host_name());
    crate::sync::publish_gateway_usage(&repo, &device, &rows)
}

/// 只把同步克隆更新到最新（不写本机流水、不提交、不推送），读完刷新用量页。
///
/// 网关用量的读路径只读本地克隆；本机没有流水就不会触发推送，也就没人顺带把
/// 别的机器推上来的今天拉下来（见 `sync::refresh_clone`）。
#[tauri::command(async)]
pub fn gateway_sync_pull(repo: String) -> Result<Value, String> {
    crate::sync::refresh_clone(&repo)
}

/// ETF 缓存的多机复用：先拉一次克隆，再把别的机器那份读回来（合并由渲染层做）。
/// 返回 `{ own, files }`；`own` 表示仓库里有没有本机那一份（第一次同步完之前是 false，
/// 界面上据此知道这轮之前从没推过，诊断用）。
#[tauri::command(async)]
pub fn etf_sync_pull(repo: String, device: String) -> Result<Value, String> {
    if repo.trim().is_empty() {
        return Err("没有配置同步仓库".into());
    }
    crate::sync::refresh_clone(&repo)?;
    crate::sync::read_etf_shards(&repo, &device)
}

/// 把本机 ETF 缓存推进同步仓库：`etf/<设备id>.json`（只写自己那份，单写者）。
#[tauri::command(async)]
pub fn etf_sync_publish(repo: String, device: String, cache: Value) -> Result<Value, String> {
    if repo.trim().is_empty() {
        return Err("没有配置同步仓库".into());
    }
    crate::sync::publish_etf(&repo, &device, &cache)
}

/// 把本机的活跃度账本推进同步仓库：`activity/<设备id>.json`
/// （只有日期 → 各来源次数，没有操作明细；只写自己那份，单写者）。
#[tauri::command(async)]
pub fn activity_sync_publish(repo: String, device: String, shard: Value) -> Result<Value, String> {
    crate::sync::publish_activity(&repo, &device, &shard)
}

/// 读仓库里别的机器推上来的活跃度账本（不联网、不改克隆；本机那份跳过）。
/// 原始 JSON 回来，收敛与按天求和由渲染层做。
#[tauri::command(async)]
pub fn activity_sync_shards(repo: String, device: String) -> Result<Vec<Value>, String> {
    crate::sync::read_activity_shards(&repo, &device)
}

/// 把本机的工作日志分片推进同步仓库：`work-log/<设备id>.json`
/// （条目 + 删除墓碑；只写自己那份，单写者）。
#[tauri::command(async)]
pub fn work_log_sync_publish(repo: String, device: String, shard: Value) -> Result<Value, String> {
    if repo.trim().is_empty() {
        return Err("没有配置同步仓库".into());
    }
    crate::sync::publish_work_log(&repo, &device, &shard)
}

/// 拉最新克隆后读别的机器推上来的工作日志分片（本机那份跳过）。
/// 原始 JSON 回来，收敛与按 id 合并由渲染层做。
#[tauri::command(async)]
pub fn work_log_sync_pull(repo: String, device: String) -> Result<Vec<Value>, String> {
    if repo.trim().is_empty() {
        return Err("没有配置同步仓库".into());
    }
    crate::sync::refresh_clone(&repo)?;
    crate::sync::read_work_log_shards(&repo, &device)
}

/// 把本机的邮箱联系人分片推进同步仓库：`mail-contacts/<设备id>.json`
/// （记录 + 删除墓碑；只写自己那份，单写者）。
#[tauri::command(async)]
pub fn mail_contacts_sync_publish(repo: String, device: String, shard: Value) -> Result<Value, String> {
    if repo.trim().is_empty() {
        return Err("没有配置同步仓库".into());
    }
    crate::sync::publish_mail_contacts(&repo, &device, &shard)
}

/// 拉最新克隆后读别的机器推上来的邮箱联系人分片（本机那份跳过）。
/// 原始 JSON 回来，收敛与按地址合并由渲染层做。
#[tauri::command(async)]
pub fn mail_contacts_sync_pull(repo: String, device: String) -> Result<Vec<Value>, String> {
    if repo.trim().is_empty() {
        return Err("没有配置同步仓库".into());
    }
    crate::sync::refresh_clone(&repo)?;
    crate::sync::read_mail_contacts_shards(&repo, &device)
}

/// 把本机的外观配置（theme.json 整份副本）单独写进同步仓库并推送；
/// 设置界面「从别的机器取外观」旁的「同步一次」走它（且只有它 —— 没有自动同步）。
/// 返回 `{ changed, pushed, log }`。
#[tauri::command(async)]
pub fn token_sync_config(repo: String, device: String, config: Value) -> Result<Value, String> {
    crate::sync::publish_config(&repo, &device, &config)
}

/// 读同步仓库里各台机器的两个文件（原始 JSON，收敛与合并由渲染层负责）。
/// 带上仓库地址：克隆指向的不是这个仓库时返回空表，免得把老仓库的东西当成最新的。
#[tauri::command(async)]
pub fn token_sync_shards(repo: String) -> Result<crate::sync::SyncFiles, String> {
    crate::sync::read_shards(&repo)
}

// ---------- 账号 ----------

/// 登录状态：能不能登录（是否内置了凭据）、回环地址、已登录哪些 provider。
/// **不含任何 token** —— token 只在 Rust 侧流转（见 oauth.rs）。
#[tauri::command]
pub fn auth_status() -> Result<crate::oauth::AuthStatusWire, String> {
    Ok(crate::oauth::status())
}

/// 当前哪些平台的 OAuth 凭据已失效、需要重新登录（只读内存标记与凭据管理器，不联网）
#[tauri::command]
pub fn auth_invalid_credentials() -> Result<crate::oauth::AuthInvalidWire, String> {
    Ok(crate::oauth::auth_invalid_credentials())
}

/// 重新拉一次账号信息（启动时刷新头像与昵称）
#[tauri::command(async)]
pub fn auth_refresh_account(provider: String) -> Result<Value, String> {
    crate::oauth::refresh_account(&provider)
}

/// 起一次登录：起回环监听、拼授权页地址。拿到地址后由渲染层交给 `open_external` 打开
#[tauri::command(async)]
pub fn auth_login_start(provider: String) -> Result<Value, String> {
    crate::oauth::login_start(&provider)
}

/// 收一次回调。**非阻塞**：还没等到就返回 `{ status: "pending" }`，轮询节奏由渲染层控制
/// （这样命令不会占着工作线程等五分钟，取消也能立刻生效）。
#[tauri::command(async)]
pub fn auth_login_poll() -> Value {
    crate::oauth::login_poll()
}

/// 手动兜底：回调没跳回来时，把用户粘贴的整条回调地址直接交上来
#[tauri::command(async)]
pub fn auth_login_submit(url: String) -> Value {
    crate::oauth::login_submit(&url)
}

#[tauri::command]
pub fn auth_login_cancel() {
    crate::oauth::login_cancel()
}

#[tauri::command(async)]
pub fn auth_logout(provider: String) -> Result<(), String> {
    crate::oauth::logout(&provider)
}

// ---------- 禅道（token 仅保留在 managed 内存状态中） ----------

#[tauri::command(async)]
pub fn zentao_login(
    state: tauri::State<'_, crate::zentao::ZentaoState>,
) -> Result<crate::zentao::SessionInfo, String> {
    crate::zentao::login(&state)
}

#[tauri::command]
pub fn zentao_session(
    state: tauri::State<'_, crate::zentao::ZentaoState>,
) -> Result<Option<crate::zentao::SessionInfo>, String> {
    crate::zentao::session(&state)
}

#[tauri::command]
pub fn zentao_logout(
    state: tauri::State<'_, crate::zentao::ZentaoState>,
    session_id: String,
) -> Result<(), String> {
    crate::zentao::logout(&state, &session_id)
}

#[tauri::command(async)]
pub fn zentao_page(
    state: tauri::State<'_, crate::zentao::ZentaoState>,
    session_id: String,
    product_id: Option<u64>,
    page: u32,
    browse: String,
) -> Result<Value, String> {
    crate::zentao::page(&state, &session_id, product_id, page, &browse)
}

/// 登记后台检查周期（分钟，0 = 关闭）；间隔没变时不动计时。
#[tauri::command]
pub fn zentao_watch(
    watch: tauri::State<'_, crate::zentao::ZentaoWatch>,
    poll_minutes: u32,
) -> Result<(), String> {
    crate::zentao::register(&watch, poll_minutes)
}

/// 比出新增之后弹系统通知（点击唤出主窗口并切到禅道页）。
#[tauri::command(async)]
pub fn zentao_notify(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::zentao::ZentaoState>,
    session_id: String,
    count: u32,
    title: String,
) -> Result<(), String> {
    crate::zentao::notify_new_bugs(&app, &state, &session_id, count, &title)
}

/// 账号可见产品的 id 清单（后台检查要按产品逐个取 Bug）。
#[tauri::command(async)]
pub fn zentao_products(
    state: tauri::State<'_, crate::zentao::ZentaoState>,
    session_id: String,
) -> Result<Value, String> {
    crate::zentao::products(&state, &session_id)
}

// 禅道（右上角那颗图标与通知点击都走它）：交给系统浏览器打开部署根。

#[tauri::command(async)]
pub fn zentao_open_site() -> Result<(), String> {
    crate::zentao::open_site()
}

/// 测试连接：用设置页填的地址 / 账号 / 密码（密码留空沿用已存的那把）走一次登录，
/// 不落配置、不动当前会话。
#[tauri::command(async)]
pub fn zentao_verify(base_url: String, account: String, password: String) -> Result<(), String> {
    crate::zentao::verify(&base_url, &account, &password)
}

/// 保存运行期配置：校验地址与账号、写密码（留空沿用已存）、清掉现有 API 会话；
/// 返回规范化后的部署地址，设置页据此写回 `zentaoBaseUrl`。
#[tauri::command(async)]
pub fn zentao_config_save(
    state: tauri::State<'_, crate::zentao::ZentaoState>,
    base_url: String,
    account: String,
    password: String,
) -> Result<String, String> {
    crate::zentao::save_config(&state, &base_url, &account, &password)
}

/// 禅道密码有没有配过（界面只显示「已配置 / 未配置」，不回显）。
#[tauri::command]
pub fn zentao_key_state() -> Result<bool, String> {
    Ok(crate::zentao::key_configured())
}

// ---------- 系统能力 ----------

#[tauri::command(async)]
pub fn check_port(port: u16) -> Result<crate::system::PortCheckResult, String> {
    system::check_port(port)
}

#[tauri::command(async)]
pub fn kill_port_process(port: u16) -> Result<(), String> {
    system::kill_port_process(port)
}

/// 在资源管理器里选中一个路径。只发起、不等结果（explorer 是 spawn 出去的），
/// 但起进程本身仍算子进程操作 —— 按仓库规矩（见 features-and-architecture.md）
/// 一并走 async 上下文，与 `open_path` / `open_in_vscode` 同口径。
#[tauri::command(async)]
pub fn reveal(path: String) {
    system::reveal(&path)
}

#[tauri::command(async)]
pub fn open_external(url: String) -> Result<(), String> {
    system::open_external(&url)
}

/// 在 VS Code 里打开目录。要等 ShellExecute 返回（它得先把 VS Code 叫起来），所以走 async 上下文。
#[tauri::command(async)]
pub fn open_in_vscode(path: String) -> Result<(), String> {
    system::open_in_vscode(&path)
}

/// 探测 `<bin> --version`：可用返回版本串，不可用返回 null。
/// 包管理器检测与 Node 版本探测都走它。
///
/// 一次调用要起 `cmd /C <bin> --version`，Windows 上 npm 是 .cmd、还会再拉一个 node，
/// 冷启动能到秒级 —— 必须异步，否则启动时界面就是冻住的（这条是踩过的坑）。
#[tauri::command(async)]
pub fn probe_version(bin: String) -> Result<Option<String>, String> {
    crate::proc::probe_version_checked(&bin)
}

// ---------- 进程会话 ----------

// ---------- 进程会话 ----------

/// 起一条命令（整行交 shell 执行），返回子进程 pid。
/// 输出与退出经 `session:lines` / `session:exit` 两个事件回推，
/// 映射成渲染层认识的事件形状由适配层负责。
///
/// 环境变量参数传空：注入能力只留给 Rust 内部的调用方（AI 那条命令要带密钥，见 ai.rs）。
#[tauri::command(async)]
pub fn spawn_session(
    app: AppHandle,
    session_id: String,
    line: String,
    cwd: Option<String>,
    path_prepend: Option<String>,
) -> Result<u32, String> {
    crate::session::spawn(&app, session_id, line, cwd, path_prepend, &[])
}

/// 往一条会话的标准输入写一行 JSON。**目前只有 AI 那条 RPC 通道用得上**：
/// 提示词由 Rust 侧写（见 ai.rs），扩展问「这条命令让不让跑」时的答复由渲染层写回来
/// （形状见 packages/ai/src/ai.ts 的 confirmFrame）。别的会话起进程时给的是 null stdin，
/// 这里会回一句「这条会话不接受输入」，不会静默丢掉。
///
/// **必须是 `(async)`**：管道写会阻塞到对端来消费 —— Pi 忙着跑长工具调用或卡住时
/// 不读 stdin，缓冲一满 `write_all` 就停在那里；同步命令在主线程上内联执行，
/// 冻住的是整个窗口消息循环（正式版两次「无响应」即此，见 docs/modules/ai.md）。
#[tauri::command(async)]
pub fn session_write(app: AppHandle, session_id: String, line: String) -> Result<(), String> {
    crate::session::write_stdin(&app, &session_id, &line)
}

// ---------- nvm ----------

/// nvm 探测结果；形状由 Rust 生成（`NvmStatus`，见 contract.generated.ts）
#[tauri::command(async)]
pub fn nvm_status() -> Result<crate::nvm::NvmStatus, String> {
    Ok(crate::nvm::status())
}

/// 某个 nvm 版本对应的安装目录，用于给子进程前置 PATH
#[tauri::command(async)]
pub fn nvm_node_dir(version: String) -> Result<Option<String>, String> {
    Ok(crate::nvm::find_node_dir(&version)?
        .map(|dir| dir.to_string_lossy().into_owned()))
}

/// 全局切换 Node 版本：重建 NVM_SYMLINK 指向的 junction。需管理员（release 提权态）。
/// 返回切换后重新探测的状态（复用 `NvmStatus`，无需新契约类型）。
#[tauri::command(async)]
pub fn nvm_use(version: String) -> Result<crate::nvm::NvmStatus, String> {
    crate::nvm::use_version(&version)?;
    Ok(crate::nvm::status())
}

// ---------- nrm ----------

/// nrm（npm 镜像源管理器）状态：装没装、当前镜像、可切换的清单。
/// 一次调用要起 nrm（node 冷启动一秒上下），必须异步。
#[tauri::command(async)]
pub fn nrm_status() -> Result<crate::nrm::NrmStatus, String> {
    crate::nrm::status()
}

/// 换一个 npm 镜像源；失败时把 nrm 自己的输出带回去当提示
#[tauri::command(async)]
pub fn nrm_use(name: String) -> Result<(), String> {
    crate::nrm::use_registry(&name)
}

// ---------- 快捷启动 ----------

/// 抽一张程序图标（data URL）；失败时带出原因（文件里没有图标资源 / 编码失败）
#[tauri::command(async)]
pub fn extract_icon(source: String) -> Result<String, String> {
    crate::icon::extract(&source)
}

/// 读一张图片、压到最长边 `maxEdge` 以内再编码成 data URL。
/// 给内置壁纸的缩略图用（设置面板里铺一排，原尺寸图白占内存）。
///
/// 解码 + 缩放 + 编码都是实打实的 CPU 活（2560 那张要遍历几百万像素），
/// 跑在主线程上就是一次可感知的卡顿，所以异步。
#[tauri::command(async)]
pub fn image_data_url(path: String, max_edge: u32, quality: u8) -> Result<String, String> {
    crate::imaging::data_url(&path, max_edge, quality)
}

// ---------- 工作区背景图 ----------

/**
 * 把一张背景图交给 webview 直接加载（asset 协议），返回后渲染层就能拿它的 asset URL 当图片用。
 *
 * 为什么要这么绕：背景图原本是我们解码 → 缩到 2560 → 编成 JPEG → base64 成 data URL 再交给
 * 渲染层，实测一张 3824×2400 的壁纸要 249ms，而且每次启动都重算一遍，产物是 270KB 的字符串
 * （换来的是"界面先出来、背景图晚一步到"）。改走 asset 协议之后我们不碰像素：webview 按文件
 * 读、自己解码并缩放，Rust 这边只剩这一次授权。
 *
 * 授权是**按文件**给的（tauri.conf.json 里 assetProtocol.scope 刻意留空）：
 * 用户没选过的路径读不到，别为了省事在那儿写 `**`。
 *
 * 顺手只读文件头核一遍它确实是张能解码的图 —— webview 解码失败是静默的（画不出来，
 * 控制台也没有），用户会以为自己选的图没问题，所以坏文件必须在这里就报出来。
 */
#[tauri::command(async)]
pub fn allow_background(app: AppHandle, path: String) -> Result<(), String> {
    crate::imaging::check_decodable(&path)?;
    app.asset_protocol_scope()
        .allow_file(&path)
        .map_err(|err| format!("无法把这张图交给界面加载：{err}"))
}

/// 用系统最自然的方式打开路径（ShellExecute）：快捷启动就靠它
#[tauri::command(async)]
pub fn open_path(path: String) -> Result<(), String> {
    system::open_path(&path)
}

/// 当前应用进程的 PID：写进会话记录当 ownerPid，
/// 下次启动时用它判断那些记录是「还有主」还是「上次被强杀留下的」
#[tauri::command]
pub fn app_pid() -> u32 {
    std::process::id()
}

/// 开机自启任务的计划任务名。卸载脚本（`nsis-hooks.nsh`）按同一个名字删，改这里要一起改
const AUTOSTART_TASK: &str = "Workbench";

/// 老版本 Run 注册表项的迁移哨兵：清过一次之后不再每次启动都去删
const AUTOSTART_MIGRATED: &str = "autostart-run-cleanup-done";

const SCHTASKS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// 开机自启开关：托盘界面用任务计划程序的登录任务（最高权限），远程协助被控端用 Windows 服务
/// `WorkbenchRemote`（开机即起、不依赖用户登录），**不写 Run 注册表项**。
///
/// 发布档清单是 requireAdministrator（程序排行要管理员采 ETW），而 Windows 跑 Run 项用的是
/// CreateProcess：提权的 exe 会以 ERROR_ELEVATION_REQUIRED 直接失败 —— 不弹 UAC、也没有任何提示
/// （Shell-Core 的启动项事件里那条命令的结果是 PID 0），自启就这么静默失效了。
/// 任务计划程序里勾了「使用最高权限」的登录任务由它自己用管理员令牌拉起，登录时不经过 UAC。
/// 服务侧只跑无界面被控端（不启 Tauri/WebView2）：登录前（登录界面 / 锁屏）也能被远程控制。
#[tauri::command(async)]
pub fn set_autostart(enabled: bool) -> Result<(), String> {
    // 开发态不动系统启动项：把 target/debug 下的可执行文件写进开机启动没有任何意义，
    // 却会真的改变开发机的行为（Electron 版同样只在打包后生效）。
    if cfg!(dev) {
        return Ok(());
    }

    remove_legacy_run_entries_once();

    if enabled {
        // 托盘界面：登录任务以最高权限拉起（提权清单的 GUI 不能从 SYSTEM 服务静默拉起）
        create_logon_task()?;
        // 远程被控端：开机即起的系统服务（不依赖用户登录）
        crate::remote_service::install(&crate::paths::data_dir().join("remote"))
            .map_err(|err| format!("设置开机自启失败：{err}"))
    } else {
        let task = remove_logon_task();
        let service = crate::remote_service::uninstall().map_err(|err| format!("关闭开机自启失败：{err}"));
        task.and(service)
    }
}

/// 建 / 更新登录任务。
///
/// 用 XML 而不是 `schtasks /Create /SC ONLOGON`：命令行那套默认「电池供电时不启动」，还会给
/// 进程挂 72 小时运行上限 —— 一个常驻托盘的应用会被它到点结束。两条都只能在 XML 里关掉。
/// `/F` 每次启动都重写一遍：重装换了目录、用户手工删了任务，下一次启动都会对齐回设置里的值。
fn create_logon_task() -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|err| format!("设置开机自启失败：定位程序位置失败（{err}）"))?;
    // --hidden：登录启动只进托盘，不把主界面弹到前台（见 main.rs 的 show_on_load）
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Enabled>true</Enabled>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>--hidden</Arguments>
    </Exec>
  </Actions>
</Task>"#,
        exe = xml_escape(&exe.display().to_string()),
    );

    let path = std::env::temp_dir().join(format!("workbench-autostart-{}.xml", std::process::id()));
    write_utf16(&path, &xml)
        .map_err(|err| format!("设置开机自启失败：写任务描述失败（{err}）"))?;
    let args = vec![
        "/Create".to_string(),
        "/TN".to_string(),
        AUTOSTART_TASK.to_string(),
        "/XML".to_string(),
        path.display().to_string(),
        "/F".to_string(),
    ];
    let outcome = crate::proc::run_direct("schtasks.exe", &args, SCHTASKS_TIMEOUT, None, &[]);
    let _ = std::fs::remove_file(&path);

    match outcome {
        Ok(outcome) if outcome.ok() => Ok(()),
        Ok(outcome) => Err(format!("设置开机自启失败：{}", outcome_detail(&outcome))),
        Err(err) => Err(format!("设置开机自启失败：{err}")),
    }
}

/// 关掉登录任务。任务本来就不在不算失败（与插件的 disable 同一口径）。
fn remove_logon_task() -> Result<(), String> {
    let query = [
        "/Query".to_string(),
        "/TN".to_string(),
        AUTOSTART_TASK.to_string(),
    ];
    match crate::proc::run_direct("schtasks.exe", &query, SCHTASKS_TIMEOUT, None, &[]) {
        Ok(outcome) if !outcome.ok() => return Ok(()),
        Ok(_) => {}
        Err(err) => return Err(format!("关闭开机自启失败：{err}")),
    }

    let args = [
        "/Delete".to_string(),
        "/TN".to_string(),
        AUTOSTART_TASK.to_string(),
        "/F".to_string(),
    ];
    match crate::proc::run_direct("schtasks.exe", &args, SCHTASKS_TIMEOUT, None, &[]) {
        Ok(outcome) if outcome.ok() => Ok(()),
        Ok(outcome) => Err(format!("关闭开机自启失败：{}", outcome_detail(&outcome))),
        Err(err) => Err(format!("关闭开机自启失败：{err}")),
    }
}

/// 清掉老版本写下的 Run 项，只做一次。
///
/// 新版本不再碰 Run（上面说过提权进程从 Run 项起不来），但升级前那些条目还躺在本机：
/// HKLM 是插件在提权后写的，HKCU 两条来自更早的非提权构建（含指向已删安装目录的残留）。
/// 留着只会在每次登录时记一条启动失败，所以第一次运行新版时删干净，之后靠哨兵跳过。
fn remove_legacy_run_entries_once() {
    let marker = paths::data_dir().join(AUTOSTART_MIGRATED);
    if marker.is_file() {
        return;
    }

    let targets = [
        ("HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\Run", "Workbench"),
        ("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run", "Workbench"),
        ("HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Run", "com.muyian.workbench"),
        (
            "HKLM\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
            "Workbench",
        ),
        (
            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
            "Workbench",
        ),
        (
            "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run",
            "com.muyian.workbench",
        ),
    ];
    for (key, value) in targets {
        let args = [
            "delete".to_string(),
            key.to_string(),
            "/v".to_string(),
            value.to_string(),
            "/f".to_string(),
        ];
        let _ = crate::proc::run_direct("reg.exe", &args, SCHTASKS_TIMEOUT, None, &[]);
    }

    // 删失败也记哨兵：最坏是留下一条已经不会生效的 Run 项，不该每次启动都再试一遍
    let _ = std::fs::write(&marker, b"");
}

fn outcome_detail(outcome: &crate::proc::Outcome) -> String {
    if outcome.timed_out {
        return "命令超时".to_string();
    }
    let stderr = outcome.stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_string();
    }
    let stdout = outcome.stdout.trim();
    if !stdout.is_empty() {
        return stdout.to_string();
    }
    format!("退出码 {:?}", outcome.status)
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// 任务 XML 用 UTF-16LE + BOM 写：与 `schtasks /Query /XML` 导出的格式一致，路径里的中文不必经过编码猜测
fn write_utf16(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    std::fs::write(path, bytes)
}

/**
 * 重装一遍全部全局快捷键（唤起窗口 / 截图 / 语音识别 / 隐私屏 / 快捷面板），值由渲染层给。
 *
 * **五条一起传是有意的**：快捷键必须一次性装好（见 main.rs 的 register_hotkeys ——
 * 插件注册是「先全清再逐条注册」，分几次调就会互相注销）。空串 / null = 不要那一条。
 *
 * **为什么值不从数据文件里读**：默认值只活在 `@workbench/capture` 里（TS 侧的收敛处），
 * Rust 自己去盘上读的话，「刚加上的字段还没被写回盘」那一段读到的是空的 —— 首启按快捷键没反应，
 * 而且之后再也不会补注册。渲染层手里那份是收敛过的、带默认值的权威版本（见 workbench/index.ts）。
 */
#[tauri::command]
pub fn apply_hotkeys(
    app: AppHandle,
    main: Option<String>,
    capture: Option<String>,
    asr: Option<String>,
    privacy: Option<String>,
    quick_panel: Option<String>,
    file_search: Option<String>,
) -> Result<(), String> {
    let set = crate::parse_hotkeys(main, capture, asr, privacy, quick_panel, file_search)?;
    crate::register_hotkeys(&app, set)
}

/// 隐私屏开关：返回切换后的状态（true = 已黑屏）。
#[tauri::command]
pub fn privacy_screen_toggle() -> Result<bool, String> {
    crate::privacy_screen::toggle()
}

/// 隐私屏当前是否开启（给主界面按钮的图标 / 状态用）。
#[tauri::command]
pub fn privacy_screen_active() -> bool {
    crate::privacy_screen::is_active()
}

/// 隐私屏遮蔽情况：已关暗的物理屏数量与不支持 DDC/CI 的屏幕名。
#[tauri::command]
pub fn privacy_screen_status() -> crate::privacy_brightness::Status {
    crate::privacy_screen::status()
}

/// 渲染层回传的退出选择：stop（结束全部进程）/ direct（保留进程）/ cancel（不退出）
#[tauri::command]
pub fn resolve_quit_choice(app: AppHandle, choice: String) {
    let waiting = {
        let state = app.state::<crate::PendingQuit>();
        let mut guard = state.0.lock().expect("锁中毒");
        guard.take()
    };

    if let Some(sender) = waiting {
        let _ = sender.send(choice);
    }
}

// ---------- 残留进程清理 ----------

/// 进程创建时间（毫秒，Unix 纪元）。`Ok(None)` = 进程已退出 / 没有这个 PID；
/// `Err` = 查询本身失败（权限等）。残留清理用它判断「这个 PID 还是不是当初那个进程」。
#[tauri::command(async)]
pub fn process_created_at(pid: u32) -> Result<Option<u64>, String> {
    crate::proc::process_created_at_checked(pid)
}

/// 按进程树结束指定 PID（清理残留进程用；清理前必须先核对命令行）
#[tauri::command(async)]
pub fn kill_process_tree(pid: u32) -> Result<(), String> {
    crate::proc::kill_process_tree(pid)
}

/// 结束一个会话。`taskkill` 要一直等到整棵进程树消失才返回（dev server 底下挂着孙进程，
/// 树大时能到秒级），所以必须异步 —— 留在主线程上就是一次可感知的停帧。
#[tauri::command(async)]
pub fn stop_session(app: AppHandle, session_id: String) -> Result<(), String> {
    crate::session::stop(&app, &session_id)
}

// ---------- 文件读写（给渲染层的解析逻辑当数据源） ----------
//
// 这几个是批量调用的（每个项目 / 每个快捷启动各问一次），而项目目录可能落在
// 断开的网络盘上 —— 那时一次 `exists()` 要等 SMB 超时，几十秒起。一律异步。

#[tauri::command(async)]
pub fn fs_read_text(path: String) -> Result<String, String> {
    std::fs::read_to_string(&path).map_err(|err| format!("读取失败: {err}"))
}

/**
 * 把一段文本写到用户亲手挑的路径（笔记导出用）。路径来自「另存为」对话框，
 * 与 vault_key_export / mail_attachment_save 同一个信任模型：渲染层不给路径，
 * 这里也不替它猜名字。异步落盘，先写同目录临时文件再改名，断电不留半份。
 */
#[tauri::command(async)]
pub fn fs_write_text(path: String, content: String) -> Result<(), String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("保存路径是空的".into());
    }
    fs_util::write_atomic(std::path::Path::new(path), content.as_bytes())
}

/// 按路径读一个二进制文件、编成 base64 回传：AI 预览栏的 DOCX / PPTX 是 zip 容器，
/// 文本通道读不了。文件可能上十兆，一律异步。
#[tauri::command(async)]
pub fn fs_read_base64(path: String) -> Result<String, String> {
    let bytes = std::fs::read(&path).map_err(|err| format!("读取失败: {err}"))?;
    Ok(crate::encoding::base64(&bytes))
}

#[tauri::command(async)]
pub fn fs_exists(path: String) -> Result<bool, String> {
    match std::fs::metadata(&path) {
        Ok(_) => Ok(true),
        // 「不存在」是正常答案；其余（权限 / 路径不可达）说明这次没问到
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("检查路径失败（{path}）：{err}")),
    }
}

/// 路径存在且是目录（扫描项目、判断产物目录都要用）
#[tauri::command(async)]
pub fn fs_is_dir(path: String) -> Result<bool, String> {
    match std::fs::metadata(&path) {
        Ok(meta) => Ok(meta.is_dir()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("检查目录失败（{path}）：{err}")),
    }
}

/// 文件的最后修改时间（毫秒）。图标缓存靠它判断「程序升级换了图标」而失效。
#[tauri::command(async)]
pub fn fs_stat_mtime(path: String) -> Result<Option<u64>, String> {
    match std::fs::metadata(&path) {
        Ok(meta) => Ok(Some(fs_util::modified_ms(&meta))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("读取修改时间失败（{path}）：{err}")),
    }
}

/// 列目录：只回元数据，怎么用由渲染层决定
#[tauri::command(async)]
pub fn fs_list_dir(path: String) -> Result<Vec<Value>, String> {
    let entries = std::fs::read_dir(&path).map_err(|err| format!("读取目录失败: {err}"))?;
    let mut out = Vec::new();

    for entry in entries.flatten() {
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(_) => continue,
        };
        let mtime_ms = fs_util::modified_ms(&meta);

        out.push(json!({
            "name": entry.file_name().to_string_lossy(),
            "path": entry.path().to_string_lossy(),
            "isDir": meta.is_dir(),
            "mtimeMs": mtime_ms,
        }));
    }
    Ok(out)
}

/// 把一套设计规范写到项目根目录的 DESIGN.md。
/// 内容由渲染层按 token 现生成（见 packages/appearance/src/design-export.ts），这一侧只落盘；
/// 目标固定是 `<项目根>/DESIGN.md`，同名覆盖，回执里说明原本是否已有这个文件。
#[tauri::command(async)]
pub fn design_write(project_dir: String, content: String) -> Result<design::WriteOutcome, String> {
    crate::design::write(&project_dir, &content)
}

/// 内置壁纸目录：打包后走 resource_dir，开发态直接读仓库里的目录
/// （开发态资源不经过打包流程，不会出现在 target 下面）。
#[tauri::command(async)]
pub fn list_wallpapers(app: AppHandle) -> Result<Vec<String>, String> {
    fn candidates(app: &AppHandle) -> Vec<PathBuf> {
        let mut list = Vec::new();
        if let Ok(dir) = app.path().resource_dir() {
            list.push(dir.join("backgrounds"));
        }
        list.push(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("resources")
                .join("backgrounds"),
        );
        list
    }

    // 一个壁纸目录都没有是正常状态（便携 / 裁剪过的包），不是错误
    let Some(dir) = candidates(&app).into_iter().find(|path| path.is_dir()) else {
        return Ok(Vec::new());
    };

    let entries = std::fs::read_dir(&dir)
        .map_err(|err| format!("读取壁纸目录失败（{}）：{err}", dir.display()))?;

    let mut files: Vec<String> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    files.sort();
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个用例一个独立临时目录，用完就删
    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wb-cmd-{label}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fs_read_text_reads_content_and_reports_missing_files() {
        let dir = temp_dir("read-text");
        let file = dir.join("note.md");
        std::fs::write(&file, "# 标题\n正文").unwrap();

        let text = fs_read_text(file.to_string_lossy().into_owned()).unwrap();
        assert_eq!(text, "# 标题\n正文");

        let err = fs_read_text(dir.join("missing.md").to_string_lossy().into_owned()).unwrap_err();
        assert!(err.contains("读取失败"), "实际是 {err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_read_base64_returns_the_same_bytes() {
        let dir = temp_dir("read-b64");
        let file = dir.join("blob.bin");
        let bytes: Vec<u8> = (0..=255u8).collect();
        std::fs::write(&file, &bytes).unwrap();

        let encoded = fs_read_base64(file.to_string_lossy().into_owned()).unwrap();
        assert_eq!(encoded, crate::encoding::base64(&bytes));
        assert!(fs_read_base64(dir.join("nope.bin").to_string_lossy().into_owned()).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_exists_and_is_dir_tell_files_folders_and_ghosts_apart() {
        let dir = temp_dir("exists");
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();

        assert!(fs_exists(dir.to_string_lossy().into_owned()).expect("检查路径失败"));
        assert!(!fs_is_dir(file.to_string_lossy().into_owned()).expect("检查目录失败"));
        assert!(fs_is_dir(dir.to_string_lossy().into_owned()).expect("检查目录失败"));

        let ghost = dir.join("ghost");
        assert!(!fs_exists(ghost.to_string_lossy().into_owned()).expect("检查路径失败"));
        assert!(!fs_is_dir(ghost.to_string_lossy().into_owned()).expect("检查目录失败"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_stat_mtime_is_none_for_a_missing_file() {
        let dir = temp_dir("mtime");
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();

        assert!(fs_stat_mtime(file.to_string_lossy().into_owned())
            .expect("读取修改时间失败")
            .is_some());
        assert!(fs_stat_mtime(dir.join("ghost").to_string_lossy().into_owned())
            .expect("缺失文件不该算读取失败")
            .is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_list_dir_carries_metadata_and_reports_a_missing_dir() {
        let dir = temp_dir("list");
        std::fs::write(dir.join("a.txt"), "hello").unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();

        let mut entries = fs_list_dir(dir.to_string_lossy().into_owned()).unwrap();
        entries.sort_by_key(|entry| entry["name"].as_str().unwrap_or("").to_string());
        assert_eq!(entries.len(), 2, "实际 {entries:?}");

        assert_eq!(entries[0]["name"], "a.txt");
        assert_eq!(entries[0]["isDir"], false);
        assert!(entries[0]["path"].as_str().unwrap().ends_with("a.txt"));
        assert!(entries[0]["mtimeMs"].as_u64().is_some());

        assert_eq!(entries[1]["name"], "sub");
        assert_eq!(entries[1]["isDir"], true);

        let err = fs_list_dir(dir.join("ghost").to_string_lossy().into_owned()).unwrap_err();
        assert!(err.contains("读取目录失败"), "实际是 {err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn token_zstd_decode_reads_a_frame_and_rejects_unreadable_input() {
        let dir = temp_dir("zstd");
        let text = "会话标题：认识一下\n第二行\n";

        let frame = dir.join("frame.bin");
        std::fs::write(&frame, zstd::encode_all(text.as_bytes(), 0).unwrap()).unwrap();
        assert_eq!(token_zstd_decode(frame.to_string_lossy().into_owned()).unwrap(), text);

        // 没有 zstd 魔数 = 一帧都解不出来：回空串而不是报错（坏帧只丢那一帧）
        let garbage = dir.join("garbage.bin");
        std::fs::write(&garbage, b"not a zstd frame").unwrap();
        assert_eq!(token_zstd_decode(garbage.to_string_lossy().into_owned()).unwrap(), "");

        assert!(token_zstd_decode(dir.join("ghost").to_string_lossy().into_owned()).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_version_is_none_for_a_program_that_is_not_there() {
        // 走 `cmd /C <bin> --version`：命令起来了但没用（退出码非 0）时回 Ok(None)；
        // 只有连 shell 都起不来才是 Err
        assert_eq!(
            probe_version("workbench-no-such-binary-xyz".to_string()),
            Ok(None)
        );
    }

    #[test]
    fn process_created_at_knows_the_current_process() {
        assert!(process_created_at(std::process::id())
            .expect("查询当前进程失败")
            .is_some());
        assert_eq!(
            process_created_at(u32::MAX).expect("不存在的 PID 不该算查询失败"),
            None
        );
    }

    #[test]
    fn data_dir_sits_under_the_app_folder() {
        let dir = data_dir();
        assert!(dir.ends_with("data"), "实际是 {dir}");
        assert!(dir.contains("Workbench"), "实际是 {dir}");
    }
}

