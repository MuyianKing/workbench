# 用量与外观同步、账号登录

## 约束

关键落点：`apps/desktop/src-tauri/src/sync.rs`（git 操作与各域分片）、`sync_images.rs`（笔记图片）、`relay_core.rs`（TBuddy 网关的
配置 / 密钥 / 启停）、`oauth.rs` / `http.rs` / `credentials.rs`（登录与凭据）、
`packages/usage/src/token-usage.ts`、`packages/appearance/src/sync-config.ts`、`theme.ts`、`appearance.ts`（纯口径）、
`apps/desktop/src/renderer/src/workbench/` 下的 `index.ts` / `token.ts` / `auto-sync.ts` / `auth.ts` / `state.ts`。

调用 git 的方式（直启 `git.exe`、不经 `cmd /C`、带 `GIT_TERMINAL_PROMPT=0`、`-c core.quotepath=false` 与 `--no-pager`）
是全局规则，见 [AGENTS.md](../../AGENTS.md) 第 1 节。三条各有理由：`GIT_TERMINAL_PROMPT=0`（子进程没终端可问，挂着只会等
超时）；`core.quotepath=false`（git 默认把非 ASCII 路径转义成八进制，`周报.md` → `\345\221\250\346\212\245.md`，冲突提示
报的就是文件名，笔记多半中文名，转义后没法看）；`--no-pager`（管道里真起分页器，子进程会等一个没人按的键）。它们还是
**每台机器可能不同**的 git 全局项，不能指望用户设过，所以每次显式带上（`sync.rs` 的 `run()` 里一处拼好，别让调用方各带）。
跨模块通用事实见 [features-and-architecture.md](../features-and-architecture.md)，红线见 [AGENTS.md](../../AGENTS.md)。

### 开关与边界

- **没登录就没有同步**：适配层把同步仓库地址一律当空（[api-sync.ts](../../apps/desktop/src/renderer/src/workbench/api-sync.ts) 的
  `syncRepo()`），四条与用 / 拉相关的通道都经它取地址 —— 既推不上去，也读不到别人机器留在本地克隆里的分片，界面数字全出
  自本机。设置里只在登录后显示同步那几项（已填地址保留，登录回来接着用）。别在 `token.ts` 或 Rust 侧另开一条绕开它的路。

### 用量快照

- 合并规则分两层，改数据模型时别混：**分片内取 max**（同一台机器重复实读要幂等，上游清理旧会话时历史不缩水）、**分片之间
  求和**（每台机器各自消耗，取 max 会把另一台整个丢掉）。
- 计数只有 token 计数这一个口径：五类 token 相加成 `totalTokens`，`credits` 老字段自 v7 起由 `sanitize` 丢弃。
- 一台机器一份文件、文件名就是设备 id，设备 id 存在数据目录的 `device.json`（安装版 `%APPDATA%/Workbench/data/`，开发版
  `%APPDATA%/Workbench-dev/data/`；两边各一份），**不进同步仓库**（两台机器撞 id 会互相覆盖文件，且没有任何报错）。
- 版本号**不能**按「版本不等就整份弃用」：v4 起文件里装着别的机器历史，弃掉就再也读不回来（对端不开机就不会重写分片）。
  能接受哪些版本由 [token-usage.ts](../../packages/usage/src/token-usage.ts) 的 `TOKEN_DATA_COMPATIBLE_VERSIONS` 显式列出，
  新增口径版本要手工往表里加，别写成 `version >= N`。

### 同步仓库布局

- 「一个功能一个目录、一台机器一份」：`token-usage/<设备id>.json` 是用量快照、`config/<设备id>.json` 是 `theme.json` 的整份
  副本（见 [sync-config.ts](../../packages/appearance/src/sync-config.ts)）、`gateway-usage/<设备id>/<YYYY-MM>.jsonl` 是网关请求
  流水（一台机器一个目录、每月一个文件）、`etf/<设备id>.json` 是 ETF 份额 / 净值缓存（公开行情，读侧逐日并集，见
  [etf.md](etf.md)）、`activity/<设备id>.json` 是活跃度账本（日期 → 五类操作次数，只有计数、没有明细，读侧按天按来源求和，
  见 [home.md](home.md)）、`work-log/<设备id>.json` 是本机合并后的工作日志快照（条目 + 删除墓碑，读侧按 id 后写胜出，见
  [work-log.md](work-log.md)）、`mail-contacts/<设备id>.json` 是邮箱联系人分片（见 [mail.md](mail.md)）。
  **分片类文件保持单写者**（只写自己那份、只读别人的）—— 这是「不需要人工合并」的全部依据；唯一的多写者是仓库里的
  `vault/vault.json`（所有机器共写一份，按 id 取并集、取改动时间新的那份，见 [vault.md](vault.md)）。
- **活跃度跟着用量这条出口走**（`activity_sync_publish` / `activity_sync_shards`）：推本机账本，读侧跳过本机那份，渲染层把
  别的机器合进来（`mergeActivityBreakdowns`）。它**不写回本机数据文件** —— 写回去下一次推送就把别人的算成自己的，两台机器
  互相翻倍。首页每分钟重取一次（合并只在内存），同步一小时一轮、由取活跃度顺带触发（见 `workbench/activity.ts`）；换仓库 /
  重新登录后下一次取数不再等节流窗口；没登录、没配仓库时只剩本机。不新增网络出口：同一个仓库、同一把锁、同一条 `enqueue`
  队列。**本机设备标识（`device.json`）别删 / 别换**：换了等于多出一台机器，仓库里旧那份还会被当成别人的再算一遍 ——
  用量分片同理（那边会互相覆盖，这边是重复计数）。**文件坏了现在是 `Err`，不再悄悄换一个新 id**
  （那会让这台机器在仓库里换一条分片、旧流水再也合不进来）：`token_device` 回错，界面按「同步不可用」提示。
  **`device.json` 多写一个 `fresh` 标记**：文件不存在而新生成的 id 带 `fresh=true`，认领向导据此提示把旧设备认回来；
  用户认领 / 忽略后抹掉（`device_claim_set` / `device_claim_dismiss`）。这是持久化的，不受首屏谁先调 `token_device` 影响。
- **设备认领向导（重装 / 清数据目录后恢复历史）**：只安装版（`import.meta.env.DEV` 时整条不跑）。启动后检测
  `fresh=true` + 设置里 `deviceClaimGuideDone=false` + 填了同步仓库 + 仓库里除本机外有别的设备 → 弹一次，列出旧设备。
  认领顺序固定：**先把旧 id 的分片回灌本机各权威文件，再改 `device.json` 的 id 回旧值，最后删新 id 已推的空分片**
  （改 id 后旧分片会被读侧当成 own 跳过，顺序反了历史就看不到）。回灌范围：用量 / 工作日志 / 外观 / ETF / 活跃度
  用各域包的 sanitize + 合并写回（biz 语义在 `workbench/device-claim.ts`），网关流水走 Rust 的
  `device_claim_import_gateway`（读指定设备分片、去重、按价表补回估算花费）。
  网关分片是脱敏副本：**条数、token、模型、时间、估算花费可恢复，`apiKey` 尾号找不回来**。
  单个域失败只记一条、继续其余域；改 id 失败则整体失败让用户重试（fresh 还在，下次启动仍提示）。完成提示重启应用。
- **工作日志跟着用量这条出口走**（`work_log_sync_publish` / `work_log_sync_pull`）：推本机合并后的分片，读侧跳过本机那份，
  按条目 id 后写胜出、墓碑不复活（见 [work-log.md](work-log.md) 约束）。与活跃度相反：合并结果**要写回本机** —— 工作日志
  可编辑、可删除，只在内存合并就没有落点。进工作页与每次增删改后自动一轮，失败只在工具带留一行字；同一个仓库、同一把锁、
  同一条 `enqueue`。
- **ETF 是第三条独立的出口**：只由 ETF 页自己推拉（进页面先拉、刷新完推，见 [etf.md](etf.md)），面板按钮、一小时一轮的
  用量同步、外观的「同步一次」都不碰它。内容是交易所 / 天天基金的公开数据，与用量、外观、网关流水都不相干，别折进任何一条
  现有流程。
- **用量与外观是两条互不相干的出口，别合回一条**：用量那条（`token_sync_publish` 推 `token-usage/<自己>.json`，
  `gateway_sync_publish` 推 `gateway-usage/<自己>/`，面板按钮与一小时一轮的自动同步顺带跑）只 add / diff 自己设备的那几条
  路径；外观那条（`token_sync_config`，设置 → 外观 →「同步一次」）只 add / diff `config/<自己>.json`。`sync.rs` 的
  `publish_at` 按传进来的几个 `Option` 决定这次碰哪几个文件，传 `None` 的那个**这次完全不碰** —— 两处都别再把 `config` 塞回
  `token_sync_publish`：那正是「用量同步顺手把外观也推了」的来路。
- **网关流水先脱敏再进仓库**：`wb_usage::rows_for_sync` 把 `apiKey` 清空、`costCny` 置空；仓库里不出现密钥尾号。
  `gateway-usage` 只加不删（`git add --ignore-removal`），本机丢文件不会抹掉仓库里的旧月份。
- **外观没有自动同步这一档**：唯一入口是设置界面那颗「同步一次」（`syncThemeConfig`）。用量是只增的计数，重复推无害；外观是
  「以谁的为准」，自动推只会往仓库里堆没意义的提交，两台机器互相自动采用更是永远收敛不了。
- **旧 `devices/` 目录不读**：升级后仓库里那些老文件就是读不到的，要手工删。
- 应用侧克隆目录在数据根目录下的 `token-sync/`（安装版 `%APPDATA%/Workbench/token-sync/`，开发版
  `%APPDATA%/Workbench-dev/token-sync/`；与笔记图片那个 `image-sync` 分开两份），是应用自己的缓存，可以整个删掉重来 ——
  与笔记同步相反，那边动的是用户自己的文件夹。

### 同一个克隆上的并发

- **几条同步共用同一个克隆，必须排队**：用量 / 外观 / 网关 / 保险库 / ETF / 活跃度 / 工作日志 / 邮箱联系人（及笔记 / 知识库 / 技能库各自文件夹的仓库）各走各线程，落在同一个 `token-sync` 上；
  两条同时跑时 git 步骤会互相踩 —— 一条在 pull 的当口另一条提交了，pull 会以为工作区要从旧提交快进，die 出
  `Cannot fast-forward your working tree`（`builtin/pull.c`）；两条同时 `add` / `commit` 还会撞 `index.lock`。所以每个入口
  在动 git 前先拿 `sync::lock_workflow(dir)`：`publish_at` / `publish_gateway_at` / 图片的读、写、删 / `sync_notes` /
  保险库的 `pull_at` 与 `push_at` / `refresh_clone` / 工作日志与邮箱联系人的读写入口 / `skills.rs` 的 sync、pull。**新增一条同步路径要照这个来**（锁按目录分，不同仓库互不牵连）；锁要
  一直拿在整段流程上，不能只包 `ensure_clone` —— 危险窗口是「拉完到提交完」这一段。
- **另一个窗口不在同一把锁里**：安装版与 dev 可以同时开着（见 AGENTS.md），各拿各的进程内锁。跨窗口撞车由
  `sync::pull_with_race_retry` 兜底：只在「这次 pull 期间 HEAD 被挪过、且没留下 rebase 现场」时才重拉（最多
  `PULL_RACE_RETRIES` 次），真冲突照旧原样交回用户。**别把它换成「失败就当没看见」**。
- 那句 `Cannot fast-forward` 的英文（教用户 `git diff` / `git reset --hard`）**不上屏**：`describe` 把它换成「另一条同步
  正在同一个仓库上提交，这次没接上；稍后再同步一次即可」。原文标题行在倒数第五行，按「最后四行」裁完只剩一句带 40 位提交号
  的 `$ git diff …` —— 2026-10-21 保险库工具带上那行红字就是这么来的。

### 外观与首页布局（theme.json）

- 外观设置与首页布局都住在 [theme.json](../../packages/appearance/src/theme.ts) 里（哪些项算外观由
  [appearance.ts](../../packages/appearance/src/appearance.ts) 的白名单定义）。宿主读时把两份文件合成渲染层认的 `AppSettings`、
  写时按白名单分流（`splitSettingsPatch`），组件永远只看一份完整设置。三条不能破：
  1. **采用别人的配置只能由用户手动点**（它是「以谁的为准」而非可相加的数据，自动套用会在两台机器来回覆盖；同理，**推上去
     也只有设置里那次手动同步**，用量那条自动同步不碰 `config/`）；
  2. **只带换台机器仍然成立的项**（快捷键、开机自启、同步仓库地址一律不进 theme.json —— 把仓库地址带过去等于让另一台机器
     往一个它没填过的地址推东西）；
  3. **`updatedAt` 只在内容真的变过时才刷新**（`sameThemeContent`），它是「内容没变就不产生提交」的唯一依据，每轮都刷就会
     堆一串只改了时间的提交。布局那一半是 `layoutSignature` 把栏与行压成一行字符串比的：**给布局加字段（栏 / 行的属性）要
     同时加进那个签名**，漏了就会出现「改是改了，同步那边当没变」—— 不报错、只是不推送，最难查的一种。
- **布局结构的版本号（`THEME_VERSION`）动一次，老配置要能跟上**：`sanitizeThemeFile` 不按版本拦，版本不同的交给
  `sanitizeTheme` 先走迁移（`migrateLegacyLayout`）、再走同一条收敛 —— 所以改结构时**必须补迁移**（照 v3 → v4 那个例子把
  「不重置」做实），迁移补上了另一台机器的旧配置就照常可「应用」；没补迁移的版本差异会被收敛回默认布局。
- 挪动设置项落点（比如把某项从数据文件搬进 theme.json）时，读侧必须**兼容老数据**：`migrateAppearanceIntoTheme` 负责把还在旧
  settings 里的外观搬进主题，而且搬完**要立刻落盘主题文件** —— 数据文件下一次落盘就会把那些键摘掉，慢半拍用户的主题色 /
  背景就再也搬不了。

### 账号与凭据

- **账号 access_token 绝不进渲染层**：它在 Rust 侧从授权码换出来，直接写进 Windows 凭据管理器（`credentials.rs`），回前端
  的只有昵称 / 头像 / 登录名。机密进凭据管理器，非机密（client_id、账号资料、开关）才进数据文件 —— `workbench-data.json`
  是明文 JSON。
- **凭据管理器里存的是一组机密，不是一个 token**：`TokenSet`（access_token + refresh_token + 到期时刻）序列化成 JSON，存在
  `Workbench/<平台>/token` 这一条普通凭据里。**必须一起存** —— access_token 会过期（Gitee 官方写明一天），手里没有
  refresh_token 就没法在过期那天自己缓过来；老版本存的是裸 token，读的时候按「有 token、但不知道有效期」兼容（那种凭据
  过期后只能重新登录，提示里会说清）。
- **写入用 `CRED_PERSIST_LOCAL_MACHINE`**，凭据随机器留存、仍由 DPAPI 按当前用户加密。少数 Windows 登录会话
  （LSA 登录会话与当前桌面脱钩）会让 `CredWriteW` 报 `ERROR_NO_SUCH_LOGON_SESSION`（1312），此时读写用例
  （`credentials::tests::stores_reads_and_removes_a_secret`）按环境限制跳过并打印原因；其余写入失败照常报错。
- 同步时把 token 交给 git 必须用 **host 限定**的配置键（`http.https://github.com/.extraheader`），经 `GIT_CONFIG_*` 环境变量
  注入（见 `oauth::git_credentials`）。写成全局 `http.extraheader` 会把 token 发给**任何**远端；写成 `-c` 参数会让它出现在进程
  命令行里。
- 注入**没有开关**，但有两道闸：**到期（含 60 秒余量）的先续期**（`renew` 走换 token 那个端点；回包里新的 refresh_token
  必须落盘 —— Gitee 是轮换的，旧的那张随即作废）；**过期又续不上的那一支不注入**，退回系统 git 凭据那条路。后者不是洁癖：
  Gitee 对过期 token 回 403 而不是 401，git 因此不会去问系统凭据，一支坏 token 会把本来能成的同步（公开仓库、或系统里本来
  就配好了凭据）一起拖死。所以「没登录才不注入」不够，得是**用不了就不注入** —— 系统凭据那条退路必须一直通。
- 认证失败要自己解释账号这件事：`sync.rs` 的 `describe` 只在「本次确实注入了账号凭据 + git 的话看着像认证被拒」
  （`looks_like_auth_failure`）时补一句「去设置 → 账号里重新登录」。别指望用户从 HTTP 403 想到账号；反过来，走系统凭据的
  那次失败不该被这句话甩锅给账号。
- **续期被平台明确拒绝要弹窗提示重新登录**：`oauth.rs` 维护进程内的失效 provider 集合（`invalid_providers`），
  只在 `renew()` 的错误命中「凭据本身失效」文案（`refresh_token` 无效 / 已撤销 / `invalid_grant` / `incorrect_client_credentials`
  / 没有 `refresh_token`）时记入；网络超时、看不懂的 HTTP 403 不算，避免网络抖动误报。重新登录成功或退出登录清掉对应项。
  `auth_invalid_credentials`（`AuthInvalidWire`）只读这个集合与凭据管理器，不联网、不续期；渲染层在启动后与任意同步失败时
  查一次（`App.vue` 订阅 `onSyncFailed` 与 `authChanged`），有失效平台就弹一次全局 `AuthInvalidDialog`，提供「去重新登录」
  直接走 `auth.login(provider)`；同一组平台点过「稍后」不再重复打扰。这条与上面的「续不上不注入、退回系统凭据」并存：
  同步尽量不中断，但用户必须知道登录账号已经不能自动续期。
- **陈旧 `index.lock` 自动清理**：`sync.rs` 的 `lock_workflow(dir)` 拿到按目录分的进程内锁后调 `drop_stale_index_lock`，
  按 `fs_util::modified_ms` 判 `.git/index.lock` 超过 30 分钟（远大于 `GIT_TIMEOUT=60s` / `CLONE_TIMEOUT=120s`）才删，
  只 `error_log::warn` 留痕、不阻断同步。落点选在 `lock_workflow` 是因为所有写 index 的路径（token-sync 各同步、
  notes / kb / skills、vault、sync_images）都先拿这把锁，持锁清理不会和本进程其它同步撞；镜像 `vault::drop_stale_rebase`
  的保守范式。`describe` 另识别 `Unable to create ... index.lock` 给出中文兜底。背景：2026-12-09 残留的一枚 0 字节锁
  让同步克隆静默停摆 13 天，TBuddy 用量页因此一直只有本机数据（见 [gateway.md](gateway.md) 的「多机流水同步」）。

### 技能（skill）

- 技能库是**它自己的一个目录**（设置里的 `skillDir`，技能页「选择技能文件夹」挑的，记在本机数据文件）：**与笔记文件夹互不
  相干** —— 两边各自挑各自的，可以正好是同一处、同一仓库，也可以不是。所以**不要再把技能与笔记绑在一起**（曾有过「技能库
  住在笔记仓库某一层」的设计）。
- 「它在哪个仓库里」不用配、也不许猜：从技能库目录开始看有没有 `.git`，没有就往上找最近的（`skills.rs` 的 `state`，8 层
  为限）。它给出「仓库根 + 库在仓库里的相对路径」，各条技能通道拿的正是这两样；**库自己就是仓库根**时相对路径是空串（专门的
  技能仓库就是这种，`rel_of` 必须收空串）。与笔记**故意不同**：笔记同步只认「这个文件夹自己有 `.git`」，因为 `commit_notes`
  是 `git add -A` 不带 pathspec；技能这边提交**带 pathspec**（只动技能库那一条路径），所以往上找是安全的 —— 两者别互相「对齐」。
- 增删改只在本机提交（`skills.rs` 的 `commit`），推上去走 `skills.rs` 的 `sync`：**先提交技能库那一层**（`add -A -- <库>`），
  再 `pull --rebase --autostash`、`push` —— 拉与推是整条分支（git 没有「半个分支」），但**提交范围只限技能库**：同一仓库里
  别的东西一概不捎带。凭据走 `set_git_auth`（与笔记同步同一套：账号 token 或系统 git 凭据）。
- **提交身份**：`commit` 与 `sync` 都要先 `ensure_commit_identity`（用户没配过全局 git 身份时的兜底）—— 这条路不经过笔记
  同步，不能指望那边顺手写进去。
- 技能的「版本」就是技能库所在仓库的提交历史（每次改动由适配层提交一次，信息 `skill: <id> 动作`）；恢复是「`git rm` 已跟踪内容
  → 检出旧版 → 再提交」，不是裸 `checkout <hash> -- <目录>`（那只盖回旧版文件，后来新增的会残留）。技能库不在仓库里时这些
  动作如实返回「没有版本」（sync / pull 由 store 按 `canSync` 跳过），**不算错误** —— 技能的增删改不依赖仓库存在。
- **取某个版本的文件内容（`version_compare` / `read_commit_files`）有两条不能改的口径**，坏掉时界面不报错、只显示一条并不
  存在的差异，而「恢复」按钮就摆在那张表下面：
  1. **内容按原始字节收**，绝不能走 `sync::run_git` —— 它把 stdout 收尾 trim 掉，文件末尾那个换行一没，内容一模一样的两版
     就会比出差异（所以另开了 `git_stdout`，直接走 `proc::run_direct`）；
  2. **清单用 `git ls-tree -r -l -z`**：不加 `-z`，git 会把非 ASCII 路径转义成八进制（中文名的附属文件变乱码），带换行的路径
     还会把一条记录劈成两行。`-l` 报的字节数顺带当二进制判据（字节数对不上 = 读成字符串时中断在非法 UTF-8 上；再加「内容
     里有 NUL」一条）。
- 对比两侧的**方向与并集**是 [skills.ts](../../packages/skills/src/skills.ts) 里 `mergeVersionCopies` 的契约：`base` 永远是
  库里现在这份（会被换掉）、`incoming` 永远是要采纳的那份，清单取两侧**并集**（那一版里有、现在删掉的同样是差异，恢复会把
  它们带回来）。反了或漏了都不报错，只是红绿两栏的含义整个变样 —— 那里有单测钉着，改口径先改测试。

### 登录流程

- 回环端口（`oauth.rs` 的 `REDIRECT_PORT`）必须与两家平台上注册的回调地址**逐字一致**，那里有一条测试钉住这个串；Gitee 要求
  完全一致，所以不能改成随机端口。
- **两家的授权码流程都必须带 `client_secret`**（GitHub 支持 PKCE，但没有因此把它变成可选项）—— 别为了「少内嵌一个 secret」
  改成选填：那会让浏览器授权成功、换 token 却在 `incorrect_client_credentials` 上失败，表现成「点了登录没反应」。
- 回调等待是**轮询**而不是阻塞：`auth_login_poll` 每次非阻塞收一次，没消息就回 `pending`，节奏由渲染层定
  （[workbench/auth.ts](../../apps/desktop/src/renderer/src/workbench/auth.ts)）。别改成在命令里等几分钟 —— 那会占着工作
  线程，取消也没法立刻生效。

## 实现

### Coding 用量

读取本机 AI 编程工具（ZCode / DeepSeek Harness / CodeBuddy / WorkBuddy）的本地用量，展示 今日 / 本周 / 当前窗口、
趋势条形图（悬停一行一个口径：输入给出「缓存命中 / 全部输入」与命中率，再是输出、思考、请求次数）与模型占比、
「项目 / 工具」占比（同一块里 tab 切换，**默认项目**）。计数只有 token 计数这一个口径。

- 概览那一行：前两格是「此刻」的口径（今天 / 本周至今），**第三格跟着趋势窗口走** —— 标签取当前档位（近 7 天 / 近 30 天 /
  本月 / 上月 / 全部 / 自定义），数字是那段窗口的合计（= 图上柱子之和），悬停给收敛后的确切起止日。档位换成上月或自定义时
  它不再是「本月」，所以标签只能跟着档位变。
- 趋势窗口：近 7 天 / 近 30 天 / 本月 / 上月 / 全部五档预设（默认「近 30 天」），「自定义」在面板右侧展开双月日历（第一下
  定起点、第二下定终点）；预设按「今天」解析、跨午夜自己跟钟走。下拉旁小字是实际生效的起止日 —— 快照不够长时预设收敛到最早
  那天，以这行为准。「全部」没有字面区间，起点取快照里最早有数的那天（**是留档里的全部**：分片只保留 53 周，更早
  的历史不在快照里），选它时若当前是「天」会自动落到「月」—— 53 周铺不下逐日柱子。右侧天 / 周 / 月页签只切柱子分桶宽度；
  柱子最宽 10px。占比默认统计整窗，点柱子只统计那个天 / 周 / 月，再点回全部。
- **打开程序先出上次的数据**：先读本地快照（几毫秒）摆出来、再实读覆盖 —— 冷读一轮要一秒上下，没这一步那段空窗只能显示
  「暂无记录」，有数据的人会以为记录丢了。
- **刷新只在首页可见时跑，切回首页立刻补读一次**：可见期间每 60 秒实读一轮，切去别的页就停表（首页在 KeepAlive 里，只等
  卸载才清会变成开一整天就每分钟空读一天盘）；切回来先补读、再重新起表 —— 停表期间跑完的请求不必再干等一个整分钟。首次激活
  那一下由 `boot` 承担（快照 → 实读），插进去并发一条实读会让先到的快照盖掉后到的实读（数字往回缩），所以等 `readOnce` 再补。
  `refresh()` 再做一层**单飞**（2026-12-18）：定时器与 `onTokenSynced` 广播可能同时触发，同一时刻只跑一次实读，
  在途期间的新触发记下来、收尾后补一次 —— 不重复读盘也不丢触发期间的新数据（`use-token-usage.test.ts` 钉住）。
- 四个来源都只读、只取用量数字与会话的工作目录，日志与会话正文不进快照：ZCode 读本地 sqlite（`model_usage` JOIN `session`
  取 `directory`，SQL 直接按天 × 项目 × 模型聚合）；DeepSeek Harness 读 `~/.dsh/sessions` 的多帧
  zstd 会话（Rust 逐帧解压后渲染层解析；会话目录里 v4 / v3 / 旧版文件可能并存，**只读版本最高的那一个** —— 桌面端升级后新会话
  只写 v4、老会话整卷迁到 v4，读错版本用量就停在那天）；CodeBuddy 解析 IDE 扩展日志里的 usage 记录（模型从请求链路反推）；
  WorkBuddy 读 `~/.workbuddy/projects` 的会话正文（用量写在行里，带模型名）。快照按天聚合落盘 `token-usage.json`，上游清理旧会话也不丢历史；某个工具读取失败只对它提示原因。
- **项目 = 会话的工作目录，且只列项目页列表里的项目**：ZCode 取 `session.directory`、DSH 取会话事件里的 `cwd`，
  WorkBuddy 取用量事件自带的 `cwd`；CodeBuddy 的扩展日志
  没有工作目录，不产生项目归属。路径先归一（分隔符 / 末尾分隔符 / 比对时忽略大小写，见
  `normalizeProjectPath` 与 `projectKeyOf`）再与项目列表比对：路径相同或落在项目目录之下（子目录里起的会话也算这个项目，
  嵌套项目取最具体的那个）；跨工具合起来是同一行，显示名取项目页的名字，点开一行看它由哪些工具产生。
  **不在项目列表里的用量不占一行，但照样统计** —— 总览、趋势、工具 / 模型占比都算它，只是没有项目归属；
  老快照没存过项目层、上游又已经清掉的那部分天数同理（只在趋势图里）。
  快照从 v8 起每个来源多一份同形状的 `projects`（天 → 工作目录 → 计数），片内取 max、片间求和的规则与 `days` 完全一致；
  v7 及更早的分片读进来时这一层是空的，下一次实读按本机日志补上（上游还留着的历史能重新归到项目）。
  多机同步时项目层随分片一起推、一起求和；**工作目录路径会进同步仓库**（见 [privacy.md](../privacy.md)）。

### Token 用量的多机同步

登录后在设置里填一个 git 仓库地址，每台机器把**自己那份快照**推到 `token-usage/<设备id>.json`，读时把各台机器的合起来算。
**没登录就没有同步**（读数只认本机）；填过的地址退出登录不丢，登录回来接着用。一个设备一个文件、单写者，永远没有同文件冲突；
分片内取较大者、分片间相加（规则见「用量快照」）。

- 面板标题行的小字说明状态（更新于 / 同步失败），悬停看已合进来的设备；开同步后多一颗同步按钮，平时后台**每 1 小时**自动推
  一次（按小时计是「推送」节奏 —— 分片一变就推会让仓库堆满没信息量的提交）；内容没变的文件不产生提交。**同步不挡出数**：
  取数只读本地，首屏先出来，「推 + 拉」后台跑、跑完自动再取一次；只有手动点的那次等结果（按钮要给成功 / 失败提示）。
- 凭据默认用**登录账号**的 token（按 host 限定注入），私有仓库不必先配凭据；没有注入开关，未登录 / 续期失败时自动不注入并
  退回系统 git 凭据 —— 那条退路针对 token 过期 / 被撤销，不是「没登录也能同步」。**改了地址不用手动清理**：下次刷新就按新地址同步，读的时候核对克隆指向的仓库
  （换仓库却还在读上一个的数据 —— 踩过）。

### 网关请求流水的多机同步

网关的 `usage.jsonl` 是本机权威账本；同步只把它的一份脱敏副本推到 `gateway-usage/<设备id>/<YYYY-MM>.jsonl`，读取时只合入
**别的设备**的目录（本机目录跳过，避免双计）。月份键按 UTC+8，与网关用量页的分桶一致。

- 一小时一轮的 token 用量同步在同一个 `enqueue` 里顺带调 `gateway_sync_publish`；网关用量页**没有手动同步按钮**，
  只在 30 天总 token 每新增 10M 时由 GatewayView 自动推一次。内容没变不产生提交。
- **节流状态机只有一份**：用量 / 活跃度 / 网关流水三处都是「换仓库立刻跑、到点才跑、同一时刻只跑一条」，收在
  `workbench/auto-sync.ts` 的 `createAutoSync`（`intervalMs` 一小时；网关那一路传 `shouldMark: r => r.ok`，失败不进窗口）。
  手点的那一次（`now`）会等结果、**不**广播「同步完成」；后台那轮（`schedule`）跑完广播一次。新增同类同步别再抄一遍计时器。
- `machine` 仍保留在流水与搜索条件里（`UsageRow.machine`），但请求记录页不再单独画「机器」列；新流水记账时写主机名，旧流水在同步 / 读取时补（远端行缺这一项时用设备目录名）。
- 清理历史只能先删本机 `usage.jsonl` 里那个月的行，再手工删仓库文件；只删仓库会被下一次同步写回。
- 克隆、凭据、登录门禁与单写者布局全部沿用 Token 用量那一套；`gateway-usage/` 只由 `gateway_sync_publish` 写。

### 外观配置同步

跨机器同步的那份配置认版本（`sync-config.ts`）：v3 及更早的旧结构会先走 `migrateLegacyLayout` 迁移再收敛，仍可「应用」；
只有缺 / 坏到无法解析出可用 `theme` 时才显示「没有可用配置」，不会把坏结构套到本机。

- 设置 → 外观顶部的「同步一次」把本机 `theme.json` 整份推上去并读回别台的：明暗、主题色、顶部样式、卡片不透明度、毛玻璃描边、
  终端高度、程序名称、工作区背景、导航菜单、首页布局、笔记页左栏宽度都在里面。**只有手动这一次** —— 面板按钮与一小时自动同步
  都只碰 `token-usage/`（理由见「外观与首页布局」）。
- 换机器 / 重装后：填同一个仓库地址，到外观屏点一次「同步一次」，「从别的机器取外观」列出仓库里有文件的机器（本机也列、标
  「本机」，相当于取回上次推送的外观），逐台「应用」；本机那份留在仓库里随时可取回。**本机才成立的项刻意不进这份文件**：
  开机自启、全局快捷键、数据目录、同步仓库地址、`terminalButtonTop`（落在屏幕哪处只对本机成立）；项目列表、快捷启动、独立
  命令这类带本机路径的数据与「上次看的那一档」行为习惯同理。
- 如实说明的代价：配置整份复制，对方若用**它本机磁盘上的一张图**当背景，那条路径会跟着过来、这边读不出来 —— 界面照实显示
  「图片读不出来」（内置壁纸没有这个问题，两台机器指向同一张随包图）。

### 账号登录

- 顶栏右上角用已有的 GitHub / Gitee 账号登录：OAuth 应用构建期内置（与 VS Code 同路），使用者什么都不用配。流程：点登录 →
  系统浏览器授权 → 跳回应用 —— 应用在本机 `127.0.0.1:45871` 起一个极小 HTTP 服务当回调地址，**不需要自定义协议、也不需要
  管理员权限**。
- 登录的用途是**授权 Token 同步的私有仓库**：登录后设置里才出现同步仓库地址；凭据用账号 token 推送，省掉「先给 git 配一次
  凭据」。不登录也能同步、走系统 git 凭据 —— **那条退路一直通**（用不了的凭据跳过不注入，等于自动退回它）。
- **凭据是 TokenSet**（access_token + refresh_token + 到期时刻）存 Windows 凭据管理器 `Workbench/<平台>/token`，**不落数据
  文件、不进渲染层**（界面只拿昵称与头像）；续期、轮换与「到期又续不上」的提示见「账号与凭据」。一次只保留一个账号（换一家
  清掉上一家）。
- 回调没跳回来时（端口被占、浏览器拦截）弹窗里有**手动入口**：把浏览器地址栏那条地址粘回去即可。
- 真发请求那条用例（`http.rs` 的 `fetches_a_real_https_endpoint`）打 `example.com`：GitHub 的根接口按 IP 限流未认证请求
  （60 次/小时），CI 的 runner 是共享 IP，常年直接 403 —— 换靶子是为了让它只验 WinHTTP 本身，而不是验对面给不给面子。

### 启用账号登录（只做一次，只有开发者需要）

OAuth 应用构建期内置，所以使用者零配置；代价是**打包的人**要先去两家各注册一个应用（自用也一样 —— 凭据得有来源）。

1. 把 [`apps/desktop/src-tauri/oauth.example.json`](../../apps/desktop/src-tauri/oauth.example.json) 复制成
   `apps/desktop/src-tauri/oauth.local.json`（已在 `.gitignore`，**不要提交**）
2. **GitHub** → [github.com/settings/developers](https://github.com/settings/developers) → OAuth Apps → New OAuth App
   - 回调 URL 填 `http://127.0.0.1:45871/callback`（必填）
   - **取消勾选 "Expire user access tokens"**：勾着的话 token **8 小时**就过期（勾着也能用，但多存一张每天要换的票没有好处）
   - `clientId` 与 `clientSecret` **两项都要**（GitHub 支持 PKCE，但授权码流程里 client_secret 仍是必需）—— 只填 clientId
     会「浏览器授权成功、换 token 被 `incorrect_client_credentials` 挡回」，表现成点了没反应
3. **Gitee** → [gitee.com/oauth/applications](https://gitee.com/oauth/applications) → 创建应用
   - 回调地址同样填 `http://127.0.0.1:45871/callback`
   - **权限至少勾 `user_info` 与 `projects`**（Gitee 的权限是注册时勾死的，漏勾 `projects` 同步私有仓库 403）
   - `clientId` 与 `clientSecret` 都要填
4. 重新构建（凭据编译期注入，改了不重构建不生效）。没填凭据照样能编译，账号弹窗显示「当前构建未内置 OAuth 凭据」

改回调端口要同时改 `apps/desktop/src-tauri/src/oauth.rs` 的 `REDIRECT_PORT` 与两家平台上注册的地址，两边逐字一致（有一条
测试钉住这个串）。

### 禅道不走这份配置

`oauth.local.json` 里**没有**禅道节：部署地址与账号在运行期由「设置 → 禅道」写进本机设置（`zentaoBaseUrl` / `zentaoAccount`），
密码只进 Windows 凭据管理器（`Workbench/zentao/token`），改配置不需要重新构建。流程与边界见 [zentao.md](zentao.md)。

## 涉及文件

```
  src/token.rs           ZCode sqlite 聚合 + DSH 多帧 zstd（会话文件用 walkdir 递归找）
  src/sync.rs            同步仓库的 git 操作（克隆 / 拉 / 提交 / 推、读回别人的用量与配置），
                        网关请求流水的按月写入与读取（publish_gateway_usage / read_gateway_rows），
                        活跃度账本的推送与读取（publish_activity / read_activity_shards：
                        一台机器一份 activity/<设备id>.json，读侧跳过本机那份），
                        以及笔记图片的上传与清理（sync_images.rs；同一个机制、另一个仓库：
                        publish_image / list_images / delete_images —— 删图也是一次提交 + 一次推送），
                        还有笔记本身的同步（sync_notes：没有克隆目录，就在用户那个笔记
                        文件夹里就地跑 git，冲突时中止 rebase 而不替用户挑边）与那条只读探测
                        repo_state（那个文件夹有没有仓库、origin 是谁 —— 同步到哪儿由它决定，
                        应用不 init、不改 origin）。
                        所有 git 调用都经一个 `run()`，那里固定拼上 `GIT_GLOBAL_ARGS`
                        （`-c core.quotepath=false`：不然中文文件名在提示里是八进制转义）。
                        另有设备认领：device_info 的 `fresh` 标记、set_device / clear_device_fresh、
                        delete_device_shards（git rm 指定设备全部分片）、
                        claim_import_gateway_rows（读指定设备分片 + 回灌本机）
  src/wb_usage.rs        网关流水的 append / 读窗口 / 脱敏副本；import_rows 是认领回灌
                        （按 5 元组去重、按价表补回估算花费）
  src/oauth.rs           账号登录：两家的授权流程、回环回调、换 token 与账号信息
                         （百分号编解码与 URL 拆分走 url / form_urlencoded，见 http.rs 同一条取舍），
                         以及失效凭据集合与 `auth_invalid_credentials` 命令
```

渲染层两处（原注解）：

```
    auth.ts             账号登录的适配包装（workbench/）
    activity.ts         活跃度的记一笔与多机合并（workbench/：本机账本推上去、别人的读回来
                        只在内存里求和，不写回本机文件）
    device-claim.ts     设备认领编排（workbench/：按旧 id 过滤各域分片、用域包 sanitize + merge
                        回灌本机、改 id、删新分片，单域失败隔离）
    device-claim.ts     认领向导状态机（composables/：启动检测门槛、候选设备、认领 / 忽略收口）
    DeviceClaimDialog.vue 认领弹窗（components/，App.vue 全局挂载）
    auth.ts              账号状态与登录流程（stores/）
```
