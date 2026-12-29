# 文件搜索（file-search）

Everything 式全盘文件名搜索：全局热键呼出独立搜索窗，输入即出结果，双击打开 / 右键在资源管理器定位。

## 约束

关键落点：`apps/desktop/src-tauri/src/file_search.rs`、`apps/desktop/src/renderer/src/components/SearchWindow.vue`、
`apps/desktop/src/renderer/src/search/main.ts`、`workbench/search-client.ts` + `workbench/search-host.ts`、
`packages/file-search/src/`（`query.ts` / `state.ts`）、`components/settings/FileSearchPane.vue`、`types/settings.ts`、
`persisted-data.ts`。

- **自建索引，不依赖外部 Everything / `es.exe`**：预装外部程序只有 git（AGENTS.md 第 1 节），
  也**不新增 Rust 编译单元** —— Win32 USN API 由既有的 `windows-sys` 加 feature（`Win32_System_Ioctl` /
  `Win32_System_IO` / `Win32_System_WindowsProgramming`）提供，索引库用已在图里的 `rusqlite`（bundled SQLite 3.55，
  自带 FTS5 trigram；额外开 `functions` feature 只为注册 `REGEXP`），正则用已在图里的 `regex`。
- **只索引文件名与路径，不读文件内容、不联网**：全在本机，索引库落数据目录 `file-search.sqlite`
  （安装版 `%APPDATA%\Workbench\data`，开发版 `%APPDATA%\Workbench-dev\data`），与 `assetProtocol.scope` 留空、CSP 不变的口径一致。
- **USN 仅覆盖 NTFS 固定盘**：`GetLogicalDriveStringsW` + `GetDriveTypeW(DRIVE_FIXED)` 枚举本地盘，
  不支持 USN 的卷（非 NTFS / 没开日志 / 打不开卷）在状态里如实标 `unsupported` 或 `error`，不谎称「全盘已索引」。
  发布态以管理员运行，USN 查询可用；普通权限下如实报错误。
- **独立搜索窗（label `search`，入口 `search.html`）只装 RPC 代理、不装 store、不 initState**：
  与主窗口 / 快捷面板同一条规矩 —— 窗口有独立 JS 上下文，`window.workbench` 由 `search-client.ts` 代理，
  经 Tauri 事件交给主窗口 `search-host.ts` 用真实适配层执行，主窗口是唯一写者。
  窗口的位置 / 尺寸 / 置顶 / 显隐全由 Rust 管（`capabilities/search.json` 不给窗口控制权限）。
- **默认热键 `Control+Shift+F`**，与其余五条全局快捷键一次性在 `parse_hotkeys` / `register_hotkeys` / `apply_hotkeys`
  里注册（插件先全清再逐条注册，不许单独 register）。空串 / 关闭开关收敛成 null。
- **索引与查询都不阻塞主线程**：首次建库与每 2 秒的 USN 增量同步都在 `file-search-index` 后台线程；
  `#[tauri::command(async)]` 用于所有磁盘 / SQL 命令。状态变化只推给开着的搜索窗与主窗口。
- **设置只对本机成立**：`fileSearchEnabled` / `fileSearchHotkey` / `fileSearch`（排除目录、隐藏 / 系统文件开关、
  查询历史与收藏）住 `workbench-data.json`，不进 `theme.json` 外观同步；收敛在 `@workbench/file-search` 的 `state.ts`。
  查询历史只保留最新 10 条（同串忽略大小写去重挪到最前），每条记 `{ query, path }`：`path` 是在该查询下最后一次
  打开 / 定位成功的文件路径（老数据的纯字符串条目迁移成 `path: ''`），搜索建议里用 `|` 分隔显示查询与路径。
  排除目录缺省给一组不太会搜索的系统目录（`DEFAULT_FILE_SEARCH_EXCLUDES`：`C:\Windows`、`C:\Program Files`、
  `C:\Program Files (x86)`、`C:\ProgramData`、`C:\$Recycle.Bin`、`C:\System Volume Information`、`C:\Recovery`）；
  老数据缺字段时补这份默认，用户显式保存过数组（含清空成 `[]`）则按保存值来，不回填。

## 实现

- **建库**：对每个 NTFS 卷用 `GetLogicalDriveStringsW` + `GetDriveTypeW(DRIVE_FIXED)` 枚举盘符，
  但打开卷时必须转成卷设备路径 `\\.\C:`（FSCTL 发到目录路径 `C:\` 会失败，卷会被全部标成 unsupported），
  再 `FSCTL_ENUM_USN_DATA` 遍历 MFT 记录，先按行数暂存 `pending` 表，
  再由 `resolve_paths` 沿 `parent_key` 拼出绝对路径（最多回溯 64 层，防止环状引用；按 `(root, record_key)` 定位，
  避免跨卷文件引用号撞车），按排除目录 / 隐藏系统开关过滤后写 `files` 表。
  文件引用号（FRN）高 16 位是序列号、低 48 位才是 MFT 记录号，索引键统一取低 48 位：父引用号里的序列号与记录自身
  并不总一致（根目录实测是 `0x0005_0000_0000_0005`），不规范化就回溯不到根目录；`pending` 主键必须带 `root`，
  路径解析从条目自身名字起沿父目录链（文件也要能解析，不能只从目录表起查）。
  USN 记录按真实固定头长度（V2 60 字节、V3 76 字节）校验，不能拿带对齐填充的 `std::mem::size_of`：1 个字符的文件名记录
  只有 62 字节，会被误判成残缺记录把后面整批截掉；字段按固定偏移读，不整结构体 `read_unaligned`。
  `files_fts` 只索引 **文件名**（`tokenize='trigram'` 的外部内容 FTS5 表，不含整条 path：路径前缀会在
  trigram 里按层级重复，体积和写入都贵数倍）；靠三个 trigger 用 `rowid` 同步增删改（`files` 表没有 `id` 列），
  trigger 看 `meta.fts_sync`：全量重建先置 `0`、批量写完后 `INSERT INTO files_fts(files_fts) VALUES('rebuild')`
  一次性建索引，增量时触发器恢复同步。结构版本记在 `PRAGMA user_version`（当前 3），低版本整库重建
  （旧版 FTS 含 path / 触发器用过不存在的 id，全部丢弃重来）。`apply_entries` 落库前先把整批 upserts 按顺序
  归一化成互不冲突的最终集合（同路径后到者顶掉先到者身份、同记录键后到者替换路径），再清掉库里将被覆盖的
  同路径 / 同记录键旧行、纯批量 `INSERT` 写入：不能在一条语句里同时用 `ON CONFLICT(root, record_key)` 与
  `ON CONFLICT(path)` 两条 DO UPDATE —— 枚举期间文件被替换会出现不同记录号落到同一路径，增量里改名交换 /
  覆盖已有文件时还会出现「旧记录键改到另一行占着的路径」，SQLite 的 DO UPDATE 撞到另一条唯一约束会直接报
  `UNIQUE constraint failed: files.path`（改名前先改名后清旧行的顺序掩盖不了同批交换）。
  各卷打开 / 探测 / 建库失败除写进卷状态外也落 `error.log`（`[文件搜索] 卷 X：…`）。
- **重启恢复与元数据**：`meta` 表存 `config`（归一化排除目录 + includeHidden）、`cursors`（各卷 journal id /
  next_usn）与 `building` / `fts_sync` 标记。启动时配置没变且没有 `building` 残留（上次正常完成）就直接用落盘游标
  做增量，不再每次启动都重扫全盘；配置变了或上次建库中途崩了才全量重建。`resolve_paths` 按 rowid 分页读 pending、
  每批 5000 条提交并推进 `indexed`，写入用多行 `INSERT ... ON CONFLICT`（每语句 4000 行，6 参数 × 4000 低于
  SQLite 变量上限）；目录路径带 memo（每个目录只回溯一次）。
- **增量**：每 2 秒 `FSCTL_READ_USN_JOURNAL` 从上次 `next_usn` 读起，按 `(root, record_key)` 合并同批变更，
  处理删除 / 改名 / 目录子树前缀迁移（`USN_REASON_FILE_DELETE` / `Rename_New_Name`）；游标变化落盘 `meta.cursors`；
  USN 日志失效时记错误并回到外层重建整库（索引线程不退出）。
- **查询**：`@workbench/file-search` 的 `parseQuery` 拆出裸词、引号短语、`ext:` / `path:` / `file:` / `dir:` /
  `case:` / `nocase:`；长度 >= 3 个 **Unicode 字符**的词走 FTS5 trigram `MATCH`（不能按字节数判：中文单字 3 字节但
  只有 1 个字符，`trigram` 只索引 >= 3 个字符，命中必为空），短词与区分大小写的查询退化为 `LIKE`；裸词只匹配
  文件名（与本地 `matchesQuery` 一致），路径过滤用 `path:` 单独走 `files.path LIKE`，扩展名走 `name LIKE`；
  可选 `REGEXP`（SQLite 自定义标量函数）；按 `length(name) / length(path) / name` 排序，最多 500 条。
  结果列表按 30px 固定行高做虚拟切片。
- **视觉跟首页同一套**：搜索窗铺与首页 / 快捷面板相同的工作区壁纸 + 蒙版（`workspaceBackground` 经
  `loadBackground` 解析成 URL，`workspaceBackgroundOpacity` 换算 `--ws-veil-alpha`），内容层是
  `--card-alpha` + `--glass-filter` 的毛玻璃卡片；明暗、主题色、毛玻璃描边随 `getSettings` 写回 `:root`
  （`writeTheme` / `writeAccentColor` / `writeGlassBorder`），启动、每次呼出与 `settingsChanged` 时同步。
  主题色接管搜索图标、输入光标、正则激活态（20% 淡底）与选中行左侧 2px 指示条；选中行底色走 `--bg-selected`、
  路径与图标走 `--ink-accent`。
- **交互**：Enter 打开（文件交给系统默认程序，文件夹在资源管理器里打开该文件夹）、Shift+Enter / 右键在资源管理器定位、
  Esc 收起、失焦自动收起；打开 / 定位都不做存在性预检、失败不弹提示（索引里的条目应都可打开）；
  空查询时显示收藏与历史（只在输入框聚焦时显示，失焦即收起）：收藏用 `el-tag` 标签展示，点标签即搜索该查询、
  点标签上的关闭按钮取消收藏；历史项右侧可单条删除；输入即搜记入历史；设置页「文件搜索」配总开关、热键、排除目录、
  隐藏 / 系统文件开关、索引状态与「重建索引」。排除目录按路径段前缀匹配（`C:\Windows` 不误排 `C:\WindowsApps`），
  全量建库与增量同步都生效。状态事件同时推主窗口与开着的搜索窗（搜索窗每次呼出再主动拉一次当前状态）；
  后台线程异常退出后「重建索引」会重新拉起线程，报错显示在状态栏而不是只留「已索引 0 项」。

## 涉及文件

```
  packages/file-search/src/query.ts              查询语法拆分与本地匹配（+ query.test.ts）
  packages/file-search/src/state.ts              排除目录 / 隐藏开关 / 历史 / 收藏收敛（+ state.test.ts）
  apps/desktop/src-tauri/src/file_search.rs      USN 全盘索引、FTS5 查询、独立搜索窗与命令（+ 单测）
  apps/desktop/src-tauri/capabilities/search.json
  apps/desktop/src-tauri/Cargo.toml              windows-sys feature / rusqlite functions / regex
  apps/desktop/src-tauri/src/main.rs             第六热键、命令注册、setup 预建搜索窗
  apps/desktop/src-tauri/src/commands.rs         apply_hotkeys 增加 file_search 参数
  apps/desktop/vite.config.ts                    新增 search.html 入口
  apps/desktop/src/renderer/search.html
  apps/desktop/src/renderer/src/search/main.ts
  apps/desktop/src/renderer/src/components/SearchWindow.vue
  apps/desktop/src/renderer/src/components/settings/FileSearchPane.vue
  apps/desktop/src/renderer/src/components/SettingsDialog.vue
  apps/desktop/src/renderer/src/types/api/file-search.ts
  apps/desktop/src/renderer/src/types/settings.ts
  apps/desktop/src/renderer/src/types/contract.generated.ts
  apps/desktop/src/renderer/src/persisted-data.ts
  apps/desktop/src/renderer/src/workbench/file-search.ts
  apps/desktop/src/renderer/src/workbench/search-client.ts
  apps/desktop/src/renderer/src/workbench/search-host.ts
  apps/desktop/src/renderer/src/workbench/index.ts / api-events.ts / api-system.ts / events.ts
  apps/desktop/src/renderer/src/main.ts
```
