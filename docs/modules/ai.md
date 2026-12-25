# AI 助手（ai）

## 约束

跨模块通用事实见 [features-and-architecture.md](../features-and-architecture.md)，红线见 [AGENTS.md](../../AGENTS.md)。

关键落点：`packages/ai/src/ai.ts`（服务 / 模型 / 会话的形状与收敛、`thinkingLevelMap`、提示词、启动参数、RPC 帧解析、
历史消息 → 日志行，带单测）、`packages/ai/src/ai-preview.ts`（回答里的站内链接 → 预览目标的解析与画法判定，带单测）、
`packages/ai/src/pi-skills.ts`（技能的根与开关键、交给 Pi 的清单，带单测）、
`apps/desktop/src-tauri/src/pi_skills.rs`（技能的列 / 装 / 卸、手写 zip 与 `Location` 跳转，带单测）、
`apps/desktop/src-tauri/src/ai.rs`（提示词进 stdin、权限扩展、**网页扩展 `-e`**、models.json、拉模型列表、密钥、环境变量、起会话、拼 `--skill`、删会话；
`AiRuntimeStatus` 带 `// @contract`，TS 类型由 `pnpm run contract:gen` 生成），
`apps/desktop/scripts/vendor-pi.mjs`（内置 Pi **与最小网页扩展**，钉版本、裁剪；改动要 bump `PRUNE_REVISION` 并重跑 `pnpm run vendor:pi`），
`apps/desktop/scripts/pi-web-search/index.ts` + `package.json`（**随包内置的最小扩展源码**：注册 `web_search` / `fetch_content` / `report_artifact` 三个工具，依赖三个小包，进版本库），
`workbench/ai.ts`（按会话 id 认领进程事件、确认帧应答、`aiRequest` / `aiAbort` 与会话删除）、
`workbench/pi-skill.ts`（技能四条通道适配）、`stores/ai.ts`（编排：会话树、一轮的运行、进程收放与确认队列）、
`stores/ai-run-state.ts`（每会话运行态与流式 / 思考收尾）、`stores/ai-config.ts`（服务 / 模型清单与三颗选择）、
`stores/ai-runtime.ts`（Pi 与 Node 探测、密钥状态、装 Pi）、`stores/ai-providers.ts`（服务增删改与 models.json 对齐）、
`stores/ai-skills.ts`（两栏扫描、开关、装 / 卸；**两条技能根由 ai store 经 `setRoots` 注册进来**，
不反向 import ai store —— 那会成环，根变了 ai 推过来、这边按 `keyOf()` 自动重扫）；组件：`AiView.vue`（左树右对话，左栏底部一行是技能入口与收起开关）、
`AiSessionTree.vue`、`AiLocationBar.vue`（挑中会话那一屏）、`AiComposer.vue`（贴图缩略图与 `/skill:` 候选）、
`AiModelMenu.vue`（composer 那颗「模型」chip 与它的浮层：服务卡、模型清单、思考强度滑杆）、
`AiSkillDialog.vue`、`AiRunPanel.vue`（对话画法与确认条）、`AiPreviewPane.vue`（右侧预览栏）、
`AiModelDialog.vue` / `AiProviderDialog.vue` / `AiPresetGrid.vue` / `AiModelPicker.vue`（模型管理三层）。

**先读这一段就够了**——下面十一条红线，破一条就是 bug；每条的依据、边界与踩坑都在后面按主题分的九节里，改到哪块读哪块。

- Pi 是唯一的编码 Agent，只服务这一页；别引第二个 Agent。
- 起进程直启、不经 `cmd /C`；提示词走 stdin 一行 JSON，密钥只经环境变量。
- 一个会话一个进程、跑完不收；一轮的结束判据是 `agent_settled`，不是退出码。
- 会话留档由 Pi 写、落点钉在数据目录；应用不自己攒上下文。
- `PI_TELEMETRY=0` / `PI_SKIP_VERSION_CHECK=1` / `PI_OFFLINE=1` 三条不许删。
- 技能只认 `-ns` + 逐条 `--skill`（两头合起来才成立）；开关存「关掉的那些」。
- 工具面全开，问不问由 `aiPermission` 定（`full` = 不加载扩展，不是扩展里判一下）。
- 网页搜索 / 抓取 / 产物报告走随包内置的最小扩展（`scripts/pi-web-search/`，三个工具），以第二个 `-e` 无条件加载；缺了只是少工具，不阻断会话。
- 模型请求由 Pi 自己发；models.json 一次写整份，密钥只写环境变量引用。
- 渲染层与 Rust 的字段名必须一字不差（serde 静默丢弃认不出的键）。
- 这一页与知识库无关、不摆提示行；AI 写的 HTML 只走沙箱 iframe。

### 唯一的内置 Agent

- **Pi 是应用里唯一的编码 Agent**：只服务 AI 助手页，**别照着再引第二个 Agent**（另一个网关 /
  另一个 CLI / 另一套云端助手都不算「接个模型」那么简单，会各自带来新的出网与权限面）。
  它**随包内置**（`apps/desktop/scripts/vendor-pi.mjs` 在构建 / 开发前生成瘦身的 `apps/desktop/resources/pi/`，钉死版本、
  删掉运行时用不到的云厂商 SDK），Node 用系统里的（≥ 22.19，门槛判定在 `nodeSatisfiesPi`）。
  跑 **RPC 模式**、**一个会话一个进程**（一轮跑完不收：连续对话靠它），会话留档由 Pi 自己写在
  `data\pi\sessions\`（起进程传 `--session-id` 与 `--session-dir`，**不要传 `--no-session`**；
  两档工具权限见下）。子进程必须带 `PI_TELEMETRY=0`、`PI_SKIP_VERSION_CHECK=1` 与 `PI_OFFLINE=1`
  （那三条默认行为不在任何已登记的出口里），密钥只经环境变量给、界面读不回来，
  **进程直启不经 `cmd /C`**（`session::spawn_args`，行内层引号会被 cmd 拆坏）。

### 页面形态（两屏、左树右对话）

- **会话是头等对象**：一个会话 = 一个工作目录里的一段连续对话，与 Pi 的会话文件一一对应。
  `aiSessions` 存调度字段（id / dir / title / createdAt / updatedAt，收敛见 `sanitizeAiSessions`）
  **加这个会话自己的一份配置**（provider / model / thinking / permission 四个可选字段，
  同函数收敛 —— 认得出才记，坏值不写字段）：**composer 那一栏（权限 / 模型 / 档位）每个会话
  各自独立**，起进程参数（`--provider` / `--model` / `--thinking` 与那份权限扩展）按会话自己的
  生效配置取（stores/ai.ts 的 `configOf`）；没记过的回落设置里的默认（老会话不用迁移），
  在会话上改任何一样就把**那一刻生效的四样一起快照**进它；起始屏（还没建会话）改的才是
  设置默认 —— 之后新建的对话用它起步。配置变了要收进程重开：按会话精确收（哪个会话变了
  收哪个），改服务那种整份 models.json 重写的入口仍旧全收。
  对话本身不在应用的数据文件里；左栏按 `dir` 分组（`aiSessionGroups`），第一层项目、第二层会话。
  **工作目录创建后定死**（Pi 按目录分组，换目录等于换对话），要换就新建；`aiActiveSession` 记上次打开的那个
  （认不出回最近说过话的）。**「起一段新的」只是切屏**（`drafting` / `startNew`），**不先建空会话**；
  `drafting` 期间 `activeId` 为空（左栏哪行都不铺底色）；选中那行铺 `--bg-selected`、字与图标取
  `--ink-on-selected`（设置里那档「主题色文字」，自动 / 白字 / 黑字；没配主题色时回落 `--ink`）。
- **这一页是通用控制台，与知识库无关**：目录由用户挑（与 `kbDir` 互不相干）、指令由用户写（`taskPrompt` 只把「在哪儿干活」说清楚）；
  **不内置任务提示词、跑完不做任何与任务绑定的事**（不重建索引、不刷新列表）——要做专用任务就在这层上面加模板。起始屏**不摆「用过的指令」**（`aiHistory` 已去掉），
  别加回来，也别拿预设模板填。
- **起始屏是「开场白 + 一行目录 + 一条 composer」**：开场白「有什么想让我帮忙的吗」居中（顶栏已在问时段）；下面是**目录与分支那一行**（在 composer **外面**，
  不进它的玻璃面；最近目录与「选择其他目录…」在目录键的下拉里，只记在 `newDir`、不建会话），再是那条 composer；**没选定目录（`newDir` 为空）也画**：
  发送按钮按不动、悬停里说差什么（`blocking`）。**会话在发出第一句时才建**（`run` → `ensureSession`，用那一屏挑好的目录）—— 别改回「先建会话再跳过去」。
  空会话时左栏也是一副空态（不缩 compact：窄栏里那张小卡淡得像没画图）。
- **位置栏（`AiLocationBar.vue`）只在挑中会话那一屏**：目录定死（下拉只有「打开 / 复制路径」），贴着左缘与 composer 对齐。
  那格 git 分支是**页面自己的显示**：AiView 拿着 `watchedDir` 去探（`aiRepoState`），store 只留「当前盯着的目录」那一位 —— `ai-skills` 的项目技能根也跟着它走，
  **别把它挪进组件**。
- **两屏分界是「挑中了没有」**（`AiView.vue` 的模板）；装 Pi 的输出画在运行面板里。**「安装 Pi」两屏各一颗**（控制台在运行面板顶部通知条，
  起始屏在 composer 底下），发送按钮的悬停里说的也是它。
- **命令类工具把命令原文贴出来**（`toolLineText`）：bash / powershell 那两行是「执行 <命令原文>」，不是一个「调用 bash」了事 —— 光说工具名看不出跑了什么（命令可多行，
  那行是 `white-space: pre-wrap` 原样铺开）。实时那条（`parsePiEvent`）与读历史那条（`sessionMessagesToLines`）共用同一个函数，
  重开会话说法不变；参数里没有 `command` 时退回「执行 bash」。
- **控制台画的是聊天不是步骤流**（`AiRunPanel.vue`）：用户几句靠右（气泡限宽 72%），助手正文在左、**无气泡框**（正文框住只少阅读面积）；
  工具与系统行是浅灰窄行注脚；轮尾补「用时 …」，端点报了消耗同轮带上 token（`parsePiUsage` 拆 `usage`、按轮累加，输入含缓存读 / 写；
  没报就只有用时）。**回话流式长出**（`message_update` ›`text_delta`）：增量攒到 `STREAM_TICK`（80ms）发布一次（逐字重画白烧钱）；
  `message_end` 的整段为准；块首尾不画；被停的那轮保留已吐出的部分（`endStream` 的 `keep`）。**一轮 = 用户那句 + 过程 + 答案 + 收据**（`aiTurns` 切轮、`AiProcess.vue` 画，
  都有单测）：过程默认收着、跑着摊开、跑完自动收，点标题再摊（标题只报步数）；跑着的那点动静（转圈 + 状态词）跟在**这轮对话内容的末尾**（`AiRunPanel.vue` 滚动区里的最后一条：内容没撑满时紧挨最后一行，涨满时自然落到最底 —— 不钉在面板下沿留大块空白，也不在过程块标题上）；**答案只认收尾时紧挨收据的那段正文**（后面还跟工具 / 思考行的都是旁白，旁白照常渲染 markdown、跟着过程收）；
  收据只收轮尾成串的「用时 …」，报错不进收据。**只有跑着的那轮（最后一轮）不摘答案**，收尾才弹出；历史轮照常摘 ——
  `aiTurns` 的 `live` 只挡末轮，若广播到全部轮，新一轮一开跑历史答案就被塞回过程块收起（曾出此 bug，回归用例在 ai.test.ts）。想的几段（`thinking_delta`，同一节流）走**纯文本**，
  一段以 `thinking_end` 整块为准；历史里的 `thinking` 块同样认（脱敏空块不画）。**顶部状态行只说等确认 / 接历史 / 在停 / 装 Pi / 出错**，
  「运行中」的动静在对话内容末尾那行转圈（+ 正文末尾竖条）。**轮间「开始执行 / 执行结束」不画**（`isTurnMarker`）—— 连续对话里是噪音。
  **对话区不铺底色、不描边**（底色归 `.panel` 与卡片不透明度，再铺一层就是灰压在对话上）。
- **正文里的站内链接与结果区的「产物」都点得动，开进右侧预览栏**（`AiPreviewPane.vue`，DOCX / PPTX / Excel / HTML 四个画法各是 `AiPreviewDoc` / `AiPreviewSlides` / `XlsxPreview` / `AiPreviewHtml`）；产物是模型用 `report_artifact` 报告的最终文件，过程里 write/edit 的临时脚本不当结果列。
  这是**页内的分栏面板，不是弹层**（读文件与看对话要同时进行，AppDialog 那套不适用）。**一个文件一个 Tab**（`previews` + `activeKey`，
  行上的 × 关那一个，全关了整栏收起、对话占满整行；切 Tab 是 v-show 保活，PPTX 不重解析；再点同一个文件 = 摊开它并重读一遍）；**宽度拖预览栏左缘那条缝改**（`use-pointer-drag`，
  280 起、给对话留一截，不落盘重启回默认）。只有非 http(s) / mailto 的地址会进预览（外部地址照旧交系统浏览器，见 MarkdownView 的 `internalLinks`），
  相对地址一律对到**会话工作目录**解析（口径唯一出处 `resolveAiPreview`，`../` 出目录是本意）；画法按扩展名：markdown / html 按正文渲染（html 走**沙箱 iframe**，
  `sandbox` 全禁 —— AI 写的HTML 里若有脚本，绝不能在带宿主能力的 webview 里执行，这是硬边界）、图片显示原图、docx / pptx 交给渲染库（`docx-preview` / `@aiden0z/pptx-renderer`，
  二者**不出网**：资源都出自文件 本身，pptx 两个缺省就开着的出口必须显式关掉 —— pdf.js 兜底 `pdfjs: false`（EMF 媒体的降级
  渲染会去拿 pdf.js）、外部媒体 `externalMedia: 'block'`（外部图片 / 填充 / 音视频与封面关系默认 allow，包内带的媒体不受影响）；库都是动态引的，
  不用就不进包）、其余文本等宽原文；docx / pptx / Excel 的二进制经 `fs_read_base64`（commands.rs，base64 已在依赖图里）回传，
  解码用 `decodeBase64ToBuffer`；Excel（xlsx / xlsm / xls，老 BIFF 也认）交给 `XlsxPreview`（SheetJS，与邮件附件共用那一份；
  老 xls 中文的 codepage 表随包带、显式 `set_cptable`，从官方源 `cdn.sheetjs.com` 钉版本安装期取一次、运行时零外部取数）；
  读不到 / 超限（文本 2 MB、二进制约 24 MB，`AI_PREVIEW_MAX_*`）就地给一行错因；
  **老二进制格式（.doc/.ppt）明确不支持**，解析那层就给出理由、不掉进文本通道读乱码。换会话（换工作目录）预览整栏收起。
- **这一页不摆提示行，弹窗里也不写说明段**：缺什么由 `blocking` 说（长在 composer 上，与 `canRun` 一处 ——「能不能发、还差什么」是那条输入框自己的事），
  只出现在**发送按钮的悬停**里（`sendTitle`）；页面上只留控件自己的字（栏名、placeholder、composer 里那句工具边界），与首页「不打招呼不问好」同一条语气。
  弹窗里说明句、空态提示、生效时机说明全不写，只有控件与数据；例外是**技能弹窗组头的根路径与计数徽标**（那是数据不是说明句）。别加「点这里开始」类引导。

### 进程：直启、stdin、内置 cli.js

- **干活的不是应用，是本机 Pi**：**随包内置**，Node 用系统里的（≥ 22.19，判定在 `nodeSatisfiesPi`，跑不起来整页明说原因）。
  内置形态由 [vendor-pi.mjs](../../apps/desktop/scripts/vendor-pi.mjs) 在构建 / 开发前生成到 `apps/desktop/resources/pi/`（不进版本库）：
  **不整棵 `npm install`** —— `npm pack` 只取 Pi 本体的 tarball，预填表的数据源（`pi-ai`）单下一份、读完就删（版本钉在 `CATALOG_VERSION`），
  再装 `jiti` / `photon-node` 两个运行期小包；然后按**保留清单**（`KEEP`）裁到运行时加载的那**三个**包：`pi-coding-agent` 的 `dist/bundle/`（实际执行的就是它的 `cli.js`，
  提供方实现已内联在 chunks 里）、`jiti`（扩展加载器，删了 `-e` 那份扩展会静默不加载、权限确认整条消失）、`@silvia-odwyer/photon-node`（贴图缩放）。
  其余整包（云厂商 SDK、protobuf、gaxios、highlight.js、quickjs-wasi…）与树里的 `*.map` / `*.d.ts` / `*.d.mts` / `*.d.cts` / `docs/images` / `examples/` /`CHANGELOG.md` / `bundle` 之外的 `dist` 全删
  （类型声明按整名后缀判：`extname('x.d.ts')` 只回到 `.ts`，用扩展名比会全部放过）；
  `docs/*.md` 留着（系统提示词会把 `docs/` 指给模型）。**`typebox` / `pi-ai` / `pi-tui` / `pi-agent-core` / `chord` 也不留**：
  它们是「扩展里 import Pi SDK」时的 alias 目标，只有 `getAliases()` 被调到时才用得上，当前那份 permission.js 一个 import 都没有。
  树里只有一层（`npm pack` 直接解到 `node_modules/@earendil-works/pi-coding-agent`），不再有 npm 那种「整棵树嵌进自己的 `node_modules`」的嵌套。
  裁完 **整棵 14.9MB / 426 个文件**（Pi 本体 10.5MB / 144 个文件，Pi 1.10.0，2026-12-18 实测；
  连网页扩展（0.8MB / 258 个文件）整棵 tar.gz 约 3.7MB；1.6.0 时整棵 16MB / 415 个文件，没裁前 55.6MB 的树是 9.7MB，Pi 1.0.4），
  脚本末尾跑一次 `cli.js --version` 自检（裁错包时 Pi 往往还能启动，只查文件存在拦不住）。**加回条件**：哪天应用带会 import Pi SDK 的扩展，
  把那几个包名放回 `KEEP` 重跑探针。**升级 Pi 或改裁剪规则** = 改版本常量 / `PRUNE_REVISION` + 重跑 `pnpm run vendor:pi` + 瘦身验证重做（假 key 打一轮每个提供方），
  会话 / 续聊 / 权限扩展 / 确认帧那条链照[dev-notes/pi-session-probe.md](../dev-notes/pi-session-probe.md) 的假端点探针重跑。
- **Pi 1.6 起贴图多一道 resize，photon 的 wasm 必须在树里**：`processImage` 先 `resizeImage`（`photon_rs_bg.wasm`，靠 `loadPhoton()` 动态 import）
  再按 `image_url` data URL 发给端点，wasm 丢了会静默变成一句 `[Image omitted: could not be resized below the inline image size limit.]`。
  `@silvia-odwyer/photon-node` 整包（含 wasm）在 `KEEP` 里，升级换版本要重跑带图那条探针确认 base64 一字不差
  （**探针的图得是合法 PNG**：一张 1x1 的假 PNG 在 resize 那步必失败，会误报成裁剪问题）。
- **Pi 1.6 把 `cacheWarming` 默认改成 `idle`（轮次之间也保温、最多 30 分钟、要走模型端点花钱）—— 对我们不生效**：保温器只在模型带
  `promptCache` TTL 时启动（`getPromptCacheTtlMs` 读 `model.promptCache`，缺字段就 `stop("cache lifetime unavailable")`），
  我们 `models.json` 里的自定义端点模型从不写这个字段，应用也不写 Pi 的 `settings.json`；所以不新增写盘、不新增出口。
  若哪天给模型加了 `promptCache`，要重新拍板（改 settings 或明确接受空闲请求，并同步 [privacy.md](../privacy.md)）。
- **进程直启、不经 `cmd /C`**（`session::spawn_args`，带一根可写 stdin）：整行交给 cmd 会被它的引号剥离规则拆坏。
  提示词与确认答复都走那根 stdin，不落临时文件、不走 shell。
- **写 stdin 一律落在工作线程**（`ai_run` 与 `session_write` 都标 `(async)`）：管道写要阻塞到对端来消费 ——
  Pi 忙着跑长工具调用或卡住时不去读 stdin，缓冲一满 `write_all` 就停在那里；写大提示词（含图的帧可达数 MB，
  远超管道缓冲）的 `ai_run` 工作线程还会一直握着 `session.stdin` 锁，让后来的写入先卡锁、再卡管道。
  同步命令在主线程上内联执行，冻住的是整个窗口消息循环 —— 正式版 v0.3 / v0.4 的多次「无响应被关掉」
  （Windows 事件日志 AppHang，ID 1002）即此，`session_write` 是唯一漏标的一处。
- **内置 cli.js 路径两处候选**（`resolve_cli`，与内置壁纸同一条路子）：打包走 `resource_dir()/pi/...`，开发态读仓库 `apps/desktop/resources/pi/`，
  都没有才退回全局 `pi`。**`resource_dir` 给的 `\\?\` 前缀必须剥掉再用**。两个都没有是正常状态（`source: none`）；
  探测本身失败（命令起不来 / 超时）回 `Err`，界面提示「探测失败」而不是「没装」。

### 模型与配置

- **模型管理是「服务 + 模型」两层**：一个服务 = 名称 + Base URL + API 形态 + 密钥 + 模型清单，每条模型带 上下文窗口、最大输出、思考档位、能看图（形状见 [ai.ts](../../packages/ai/src/ai.ts) 的`AiProvider` / `sanitizeAiProviders`）。
  落点：名称 / 地址 / 形态 / 清单进设置（`aiProviders`）；密钥进凭据管理器（`Workbench/ai/<服务名>/token`，只写不回显）；
  端点由 `models_write` **一次写整份**成`models.json`（数据目录下的 `pi\`：安装版 `%APPDATA%\Workbench\data\pi\`，
  开发版 `%APPDATA%\Workbench-dev\data\pi\`；不做增量 —— 增量会留残影）；**停用的服务与模型不进文件**（`aiProviderPayload`），
  界面能挑的与 Pi 看到的一致。**`apiKey` 是环境变量引用**（`$WORKBENCH_AI_KEY`），文件里不落明文（几个服务共用一个变量名是安全的：
  一轮只起一个进程）。**API 形态只认`openai-completions` / `anthropic-messages` / `openai-responses`**（`AI_API_FORMATS`），
  三个 id 都来自 Pi 自己的实现（Responses 走它 api/openai-responses 的 `client.responses.create`，自动往 baseUrl 拼 `/responses`），别凭印象加。**三形态都用假端点验过**（1.10.0，见 [dev-notes/pi-session-probe.md](../dev-notes/pi-session-probe.md)）。**服务名只收小写字母 /数字 / 连字符**（`sanitizeAiName`）—— 它同时是 models.json 键、凭据名与 `--provider` 值，
  别放宽。
- **厂商预设只填地址**（`AI_PROVIDER_PRESETS`）：收进去的判据是**地址与形态都没争议**，宁可少列（地址写错 用户会以为 key 不对）；
  **清单由端点自己报**（不内置模型清单），但**能力默认值从随包 Pi 的内置目录预填**（见下条「四层」）—— 端点只报 id 不报能力，不预填会把视觉模型配成纯文本。
- **模型列表从端点拉**（`ai_models_fetch`）：`openai-completions` / `openai-responses` 走 `{baseUrl}/models`，`anthropic-messages` 的 baseUrl 到主机为止、走 `/v1/models`（`models_url`），
  带 `/v1` 的中转地址不再补一层。打的是用户自己的端点（同主机同 Key），只有粘 Key / 点「获取列表」才走。回包几种形状都认（`data` / `models` /顶层数组）；
  端点没报的给 0 / null 由渲染层兜底；密钥先用草稿里刚粘的那把。
- **上下文 / 最大输出 / 思考 / 图片按「端点报 → 内置目录认 → 按名字认 → 留空」四层**：
  1. 端点报了就用（`context_length` / `max_completion_tokens` / `supported_parameters`）；
  2. 从随包 Pi 的模型目录认（`builtinModelMeta`，表是 vendor 剪出的 `ai-builtin-models.generated.ts`）——
     **Pi 跑同一 id 用的就是这张表**；图片能力只在这层认得出，端点不报、名字也猜不得；
  3. 按模型 id 认确定的家族（`inferModelMeta`），**宁缺毋滥**、认不出留空别编数字；
  4. 都认不出：上下文 / 最大输出**不写字段**（写 0 被 Pi schema 挡），Pi 按 128000 / 16384 兜底。
  **勾了「能看图」才写 `input: ["text","image"]`，不写 Pi 按 `["text"]` 算** —— read 读图、工具结果里的截图都会被丢。**渲染层 payload 与 Rust `ModelInput` 字段名一字不差**（`imageInput` /
  `maxTokens`）—— serde 静默丢弃认不出的键，名字对不上**两边单测都绿**（曾致「图片」写不进 models.json）。
  思考档位落成 `thinkingLevelMap`：`reasoning: true` 时 off–high 默认支持（不写），`xhigh` / `max` 必须显式给，
  不支持的写 `null`；下拉只列支持的档位，挑了不支持的退默认档（`pickAiThinking`）。
- **默认模型一条设置**（`aiDefaultProvider` + `aiDefaultModel`，行为记忆）：它是**起始屏与 新对话的默认** —— 会话建起来之后 composer 那一栏就各自独立了（见「会话是头等对象」那条），
  模型管理弹窗顶上那一栏写的仍是这个默认。挑的没了退回第一个能挑的（`pickAiChoice`）。**只由 `--provider <服务名> --model <模型 id>` 钉住**（piLaunch，
  有单测）：内置 Pi **不读`PI_MODEL`**、`models.json` 的清单只当候选，两处都不给它退到自己那张内置默认表（曾把 `opencode-go` 按内置表 发了 `kimi-k2.6`，
  端点回 410）。**验法**：把 models.json 指向本地假端点（回 400 即可）看实际请求的 `model` 字段；换 Pi 版本后重验。
- **思考档位总是显式给**（`--thinking <level>`）：七档 id 是 Pi 认的（off / minimal / low / medium / high /xhigh / max），
  **一个字符都不能改**（不认的值它直接报错退出）；界面名由 `AI_THINKING_LEVELS` 定（默认 `medium`，与 Pi 一致）。给的是该模型支持的档位里挑的那档（不支持思考的只有 `off`，
  Pi 自己也会夹档）。

### 提示词、贴图与脚手架

- **别把「读懂并改写内容」搬进应用**：怎么拆怎么组织由用户与目录里的规范说了算；应用只交目录与指令、备好模型与密钥、把过程与结果画出来。
- **提示词与密钥都不经过渲染层**：RPC 模式（`--mode rpc`），提示词是 **stdin 的一行 JSON**（`prompt_frame`）——含中文与换行，
  走命令行必炸。**一句一轮、同一根 stdin**（第一句由 `ai_run` 写，之后每句都是同一条命令）。密钥只在起进程时注入环境变量（命令行参数在进程列表是明文）。
- **贴图随这一句走**（composer Ctrl+V，缩略图画在输入框上、角上 × 删一张，**点开 `el-image` 看大图** ——56px 缩略图连截图上的字都认不出）：
  只收 png / jpeg / webp / gif（`AI_IMAGE_TYPES`），一次最多 `AI_IMAGE_MAX` 张。与提示词同一行 JSON：
  `{"type":"prompt","message":…,"images":[{type:"image",data,mimeType}]}`，`data` 是 base64、**不带 `data:` 前缀**（`aiImagePayload`）。
  **渲染层 → Rust 字段是 `data` / `mimeType`**（serde 静默丢弃，改名两边一起改并各留单测）；**一张都没有时不发 `images` 键**；
  只贴图没字也发得出去（标题记「（N 张图）」——标题空着等于「还没说过话」）。图随会话文件落盘（Pi 自己存），读历史由 `sessionMessagesToLines` 换回数据 URL 画进气泡 —— 形状对不上图会静默不显示，
  这条也有单测。形状已用假端点探针验过（[dev-notes/pi-session-probe.md](../dev-notes/pi-session-probe.md)），
  换 Pi 版本重跑。
- **贴图前提是当前模型能看图**（`AiModelChoice.imageInput`）：不能看图的模型 Pi 会把图换成「图被略去」占位发出去—— 用户以为发过去了。
  挑中不能看图的模型时贴的图照收、**发送按钮按不动**（理由在悬停里）；格式不认的图在**贴进来那一刻**就拦下（`notifyWarning`）。
- **提示词开头那行脚手架不进界面**：`taskPrompt` 造的是「`你在下面这个目录里工作：<目录>` + 空行 + 用户原文」（`AI_PROMPT_PREFIX`），
  模型看见与落盘的都是整份；**界面只显示用户那段** —— 读历史用 `visibleInstruction` 剥掉（否则气泡里有一句用户没写过的话）。
  改字面量连 `AI_PROMPT_PREFIX` 一起改。

### 会话留档与进程数

- **会话留档由 Pi 写，落点由我们钉住**：起进程传 `--session-id` 与 `--session-dir <数据目录>/pi/sessions`（`sessions_dir`），
  **不传 `--no-session`**；默认落点是全局 `~/.pi/agent/sessions/`，必须拨到应用数据目录下（与 `PI_CODING_AGENT_DIR` 同一条理由）。
  **续聊与重启后还在 = 同一 id 再起进程**（`get_messages` 读得回 全部历史，杀在半路不留坏数据），应用不自己攒上下文。**删会话认的是会话文件首行 header 的 id**（不认文件名 ——时间戳与目录分组是 Pi 的实现细节），
  删之前**先收进程**（活进程在写文件，Windows 删不掉）。
- **打开会话先读历史**：`get_messages` → `sessionMessagesToLines` → 对话区。**只有活进程答得出来**，所以先按空提示词起一次进程再要消息；
  读过的（`hydrated`）不再读，之后由事件流接上。系统消息与**成功的**工具结果整条丢掉（前者是提示词与工具清单、后者一次几百行）；**失败的工具结果留一行错因**（与实时那条共用`failureLine`）。
  **没说过话的会话跳过这一趟**（没有历史，不必白起一次进程）。「在哪个目录里工作」那行插在**最后一句用户消息之后**（与实时起进程同一处）—— 接在轮尾会把`aiTurns` 该摘的答案顶进过程块，
  重开一看整段回话都收在折叠的「过程」里。Pi 起进程那句 `Warning: No project session found` 是我们要求的（新会话就这么建），
  别画进对话（`BENIGN_STARTUP`）。
- **一个会话一个进程**（进程会话 id `ai:<会话 id>`）：一轮跑完**不收**（上下文在它那儿），所以能一句一句聊下去；几个会话可同时在跑（`runs` 按会话 id 分，
  界面一次画一个）。模型 / 档位 / 权限在起进程时定死：改设置后闲着的 当场收、跑着的等这轮结束收（`stale`），下一句按新参数重开、历史从会话文件接上。
  **别把「跑完就杀」写回来**。
- **替 Pi 关掉三条出网旁路**：`PI_TELEMETRY=0`、`PI_SKIP_VERSION_CHECK=1`、`PI_OFFLINE=1` —— 它默认报遥测、向 pi.dev 查版本，
  RPC 启动还会刷模型目录（关掉后真正请求照常）。这三条不在任何已登记出口里，**不许删**。

### 权限、一轮与收尾

- **工具面全开，问不问由权限模式定**（`aiPermission`，默认 `auto-edit`）：`auto-edit` 时 `ai.rs` 写 Pi 扩展（`permission.js`：
  `tool_call` 钩子对 bash / powershell 调 `ctx.ui.confirm`，答否 `{ block: true, reason }` 挡回）以 `-e` 加载；
  `full` 不加载任何扩展 —— **「不问」是「没有扩展」，不是扩展里判了一下**。两档的差别只有「执行命令问不问」，读写文件两档都不问。**扩展只在内容变了时重写**（多会话同时起进程，
  每次截断重写会让 别的进程读到半份）。
- **扩展问的那句要答得回去**：`ctx.ui.confirm` 是 stdout 上的 `extension_ui_request`（`parsePiConfirm`），
  确认条画在对话末尾，答复 `{"type":"extension_ui_response","id","confirmed"}` 经 `session_write` 写回同一条 stdin。
  确认可能同时压几条（一轮的工具调用是并发的），`stores/ai.ts` 用队列按 id 应答；**确认排在会话上**（切走再切回来还在原会话里等着）。
  **别做 print 模式兜底**：print 下扩展 UI 是空实现（一律 false），命令会被全挡掉 —— 要问一句就得跑 RPC。
- **一轮的结束判据是 `agent_settled`，不是退出码**：RPC 进程跑完不退，收到那条事件就是这轮完了，**进程留着**。退出码只在**没跑完**时算数：
  我们让它停的不算失败，它自己退的非零要如实说「这一轮没跑完」。事件流与 print 模式是同一份序列化，画步骤那套照旧。
- **这一轮跑完就是首页活跃度里的一笔**（来源 `ai`，记在 `stores/ai.ts` 的 `settle`，即 `agent_settled` 那一处）：
  **不挂在起进程那一趟** —— 起得来不代表跑得完，起完就崩的那些不该进图，半途 abort 的那轮照记（用户确实用它做了一件事）。也正因为挂在 store 这一层，
  它只认这个页面里的会话：**知识库一键清洗走的是自己那条 Pi 路子**（同一套 `ai.rs` 驱动，但编排在 kb store 里），那一笔在知识库那边记，
  两边不会重复（见 [home.md](home.md)、[kb.md](kb.md)）。
- **要读结果的命令靠应答配对**：`get_messages` / `abort` 的应答是 stdout 的 `response` 帧，请求带 id、应答带回来（`parsePiResponse` + `aiRequest`）。
  **配上对的应答不再当日志画**（读回来的数据不是给人看的）；超时与进程退出都算失败，别让一条等不到应答的命令把界面吊死。
- **模型请求由 Pi 自己发**（直连用户配的端点；第 8 条出口、用户显式开启）：名称 / 地址 / 形态 / 模型 / 密钥 缺一样跑不起来（composer 的 `canRun` 拦）。
  **它在这个目录里读到的内容与这段会话的历史都会发给端点**，文档里要如实写。
- **一个会话一次一轮**：跑着时发送按钮是停止，按会话挡重复提交；几条会话互不相干。**停止走 `abort`**（进程与上下文留着、这轮正常收尾），应答没回来再按进程树杀（复用 `stop`）—— 那颗按钮什么时候都得有用。
  换参数重开时对话里写一行「在哪个目录里工作」，那串命令行（cli.js 绝对路径 + 开关）收进这行的悬停（`AiLogLine.detail`），同进程续聊不重复。
  **失败落错误行，来源两处**：模型侧在 message 的 `errorMessage`，工具侧在事件 `result.content[].text`（`tool_execution_end` **没有 `error` 字段** —— 只认 error 会把「找不到 bash」「EISDIR」全显示成同一句兜底文案），
  多行只留第一句、全文进悬停。**有报错不能装顺利；顺利跑完不留状态行**。

### 网页搜索 / 抓取 / 产物报告

- **随包内置一个最小扩展**（源码 `apps/desktop/scripts/pi-web-search/index.ts`，进版本库；由 `vendor-pi.mjs` 复制到 `resources/pi/web-search/`）：
  给 Pi 注册 **`web_search`** / **`fetch_content`** / **`report_artifact`** 三个工具 —— 没有 48 后端 / key 配置 / `source_check` / `get_search_content` / 斜杠命令 / 全局快捷键。
  前两个联网、**不受 `PI_OFFLINE=1` 影响**（那条只管遥测 / 版本检查 / 模型目录刷新）；第三个完全离线，纯读本地文件元数据。
  它是**扩展**，不是第二个 Agent —— 跑在同一条 Pi 进程里。
- **三个工具怎么干**：
  - `web_search`：直接对 Exa 匿名 MCP（`https://mcp.exa.ai/mcp` 的 `web_search_exa`）发 JSON-RPC，**零 key、零配置**，解析 SSE / JSON 后把标题 / URL / 摘要交给模型；带速率限制提示。
  - `fetch_content`：只收一个 URL，校验 http/https（限 5 跳重定向）→ 全局 `fetch` → `linkedom.parseHTML` → `@mozilla/readability` 抽正文 → `turndown` 转 Markdown 交给模型。抽不到正文（动态渲染页）就如实报错，不做动态渲染兜底。
  - `report_artifact`：模型**产出最终文件**后报一次路径（绝对或相对工作目录 —— Pi 进程的 cwd 就是会话目录），扩展把它解成绝对路径、`statSync` 确认是文件，回 `details.path`；
    路径经 `tool_execution_start` 事件的 `args.path` 进 `parsePiEvent`，收进日志行的 `artifact`（与过程文件 `path` 分开）—— 结果区据此列可点产物（见上文「正文里的站内链接与结果区的产物」）。失败带 `isError: true`，界面会画错误行。
    这一步是让 LLM **明确声明产物**，比从回答文本里正则猜路径可靠；它不校验文件内容、不执行命令，只是一个登记动作。
- **落位与加载**：扩展自己带三个运行时依赖（`linkedom` / `@mozilla/readability` / `turndown`，版本钉在 `scripts/pi-web-search/package.json`），
  由 `vendor-pi.mjs` 装进 `resources/pi/web-search/node_modules`，**自包含、不进 Pi 本体的 `prune()`**；`typebox` 不装（由 Pi 捆绑版 jiti 虚拟模块提供）。
  **`turndown` 的传递依赖 `@mixmark-io/domino`（8.9MB，含 7.2MB test/）在 vendor 时被实体 stub 替换**：扩展把 Readability 出的正文字符串
  用 linkedom 再解析成 DOM node 传给 `turndown.turndown()`（走它的 node 分支），不触发 domino 的 `createDocument`（那条只在传 HTML 字符串时用）；
  stub 是一个能被 require 的 `main` + 抛错的 `createDocument`（真被调到说明传了字符串、会破坏瘦身，立刻暴露）。不放 symlink（resources/pi 整树打包）。
  **只留 CJS 链**：Pi 捆绑版的 jiti 不带 `esmResolve`（`tryNative: !1`，解析走 package.json 的 `main`），
  所以各包的 `esm/` 副本、`linkedom` 的 `worker.js`、`turndown` 的 browser / umd / es 变体、readability 的 `JSDOMParser` 都删掉，
  类型声明与 README / CHANGELOG / tsconfig 一并清（清单在 `vendor-pi.mjs` 的 `WEB_DROP_FILES` / `WEB_DROP_FILENAMES`）。
  这样 web-search 依赖树从 13MB 压到约 **1.4MB**，整棵 `resources/pi` 27MB→16MB（tar.gz 4.0MB→3.6MB）。
  删完用 Pi 自带的 jiti + babel 实跑一遍 `parseHTML → Readability → turndown` 验过（2026-11-25）。
  `ai.rs` 以**第二个 `-e`** 加载 `web-search/index.ts`（与 `resolve_cli` 同源推导 dev / 打包两处路径），**与权限档无关** —— 它不执行本地命令，问不问是 `permission.js` 那一条的事。
  缺了这棵树（没跑 vendor / 退到 PATH 上的全局 pi）就跳过，只是少这三个工具，不阻断会话。旧的整棵 pi-web-access（61MB / 211 包）已弃用，vendor 时清场。
- **改它要验证**：改扩展源码 / package.json 后重跑 `pnpm run vendor:pi`；**改了扩展源码必须 bump `PRUNE_REVISION`**，否则 stamp 命中会 early-exit、新代码 copy 不进 `resources/pi`（改 KEEP / 文件规则同理，本轮加 `report_artifact` 已从 9 bump 到 10）。
  工具注册用 `docs/dev-notes/pi-session-probe.md` 的假端点探针：发一句话、抓发给模型的请求体，断言 `tools` 数组含 `web_search` / `fetch_content` / `report_artifact` 且不含 `source_check`；
  `get_tools` 这个 RPC 命令不存在，`cli.js --version` 也只看得到 CLI、看不到扩展，两者都不够。真机联网可直连 Exa 匿名 MCP 发一次 `web_search_exa` 验检索与解析。

### 技能

- **技能 = `--no-skills` + 逐条 `--skill`，两头合起来才成立**：Pi（1.10.0）有显式 `--skill <路径>`（可重复）与**自动发现**（`~/.agents/skills`、信任项目的 `.agents/skills`（还往上找）、`<agentDir>/skills`、`<cwd>/.pi/skills`、package 与扩展）。
  **1.10 起 SKILL.md 必须有 frontmatter（含 `description`）才加载**：裸 markdown 在 1.6.0 会被认成技能、1.10 直接不加载（`docs/skills.md` 明说 "declared skills without descriptions are not loaded"）。
  应用装进来的技能都带 frontmatter（技能库与 Rust 安装器都写 `name`/`description`），不受影响；自己写探针技能时别用裸 `# 标题` 了事。
  **自动发现必须关**（`-ns`），否则「关掉」是假的（只给 `--skill` 时 `~/.agents/skills` 仍在清单里，加 `-ns` 才只剩给出去的；
  `get_commands` 里另会列 `llama` / `mcp` 两条内置命令，它们不随技能表变，应用也不读这份清单）。于是**应用那份表是唯一真源**：
  起进程先 `-ns`，再把开着的逐个`--skill <目录>`（目录不存在跳过、按整条路径去重、上限 200）。代价：**用户在应用之外装给 Pi 的技能 在应用的会话里看不见**，
  想用就在弹窗里装一份。`--skill` 认「一个目录 + SKILL.md」、不往里递归；项目技能**不依赖「项目被信任」**（显式路径总是加载）。
- **两条技能根，都是用户自己的目录**（口径唯一出处 `packages/ai/src/pi-skills.ts`）：**全局** `%USERPROFILE%\.agents\skills`（`pi_skills::global_root` 探出，
  跟 `ai_runtime` 回渲染层）、**项目** `<工作目录>\.agents\skills`。一个技能 = 根下带 `SKILL.md` 的子目录（裸 `.md` 不算）。
  全局那份与别的 agent 共用、项目那份就是技能页「安装到项目」写的 —— 两处共用有意为之，**别改成「应用自己另存一份」**，也**别写** `skills-lock.json`（那是别的 agent 的账本，
  两边对不上是预期）。`<cwd>/.pi/skills` 应用不碰、不承诺读。
- **开关是「关掉的那些」，只对下次起进程生效**：`aiSkillsOff`（键「根 + 技能名」，`skillKey` 统一写法；收敛 `sanitizeAiSkillsOff`）存数据文件，
  新技能默认开着 —— **不要改成「登记开着的」**（那样每加一个都要补一笔）。进程活着时装 / 卸 / 开关不生效，界面不解释也没有「结束它」按钮：要新表生效就结束这段会话的进程再续聊（`ai.recycle`，
  等价停止那轮进程树、会话文件不动）。
- **装进来的东西只落盘，脚本一概不执行**（`pi_skills.rs`）：zip 解包手写（中央目录 + deflate，压缩交 `flate2`），
  **条目名逐段过 `fs_util::is_plain_segment`**（挡 `..` / 盘符 / 通配；`sync` 转发同一个实现）、跳过符号链接，
  解到 `<根>/.tmp-…` 再整棵改名（同盘原子，半路失败不留半个技能）。上限：包 64 MB、解压后 256 MB、4000 条目；不支持 zip64 / 加密 /非 deflate（说清楚，
  别硬猜）；没有 SKILL.md 的包不是技能包。**「导入目录」也不碰 git** —— 两条根是用户自己的 目录（项目那份多半就在他仓库里），替他提交不是应用该做的事。
- **`/skill:名字` 必须摆在提示词最前面**：Pi 只在文本**开头**认它（`startsWith('/skill:')`，一次一条，名字取到第一个空白）。
  `taskPrompt` 在指令以命令开头时把脚手架**挪进命令参数位**，`visibleInstruction` 对称还原（**技能名留着**、脚手架去掉），
  `aiSessionTitle` 把命令剥掉当标题。**别把命令插到中间** ——Pi 不认，整条会原样发给模型当普通文本。
- **装技能这条出口**（第 9 条，清单见 [privacy.md](../privacy.md)）：
  只有「粘地址」出网 —— 地址用户粘、点「装上」才 GET 一次，**主机不设白名单**（与「用户自己填的 git 仓库」同类），跟 `Location` 最多 5 跳，
  只收 zip、超 64 MB 停（`http::request_url_limited` —— 那个 8 MiB 阀门是所有出口共用的，**别调大**）。
  导入本地 zip / 目录、装卸开关、`--skill` 注入全在本机；这趟除地址本身不带任何用户数据。http.rs 因此多了 `location`（**不自动跟重定向**，
  跟不跟由调用方定）与 `request_url_limited`。

### 索引与明确不做

- **索引重建归应用**：`kb.rs` 的 `index_build` 是 `data/_catalog.md` 与 `data/index.json` 的唯一生成者，
  格式与既有生成物一致（CRLF、文件头、JSON 键序），`generated_at` 由渲染层按本机时区算（`todayIsoDate`）；改输出格式只改 kb.rs 一处，
  断言在其测试里。**别把索引交回 Agent**：清洗的提示词同样明令 Pi 不碰生成物。
- **明确不做**：订阅登录（Pi 的 `/login`）、云厂商原生协议（Bedrock / Vertex / Azure —— 鉴权要装回各家 SDK，
  与瘦身冲突）、**拉 models.dev 的目录**（清单由端点报；能力默认值只认随包 Pi 那份目录）。会话续跑在做；**不做**：会话改名（标题取第一条指令）、跨目录搬会话（搬了等于换对话）、`/tree` / `/fork` /`/clone`（要做就得把 Pi 会话树整套搬来，
  现在只做「一段对话接着聊」）。

## 实现

### 两屏与 composer

- 导航栏第七项（名字跟设置里的程序名走 —— 用户把程序叫什么，这个智能体就叫什么，见 stores/settings.ts 的 viewLabelOf）：**通用 agent 控制台** —— 在一个目录里跟一段对话，请内置的 Pi 干活。
  版式**左树右对话**（与笔记 / 视频页同一副分栏，宽度住 `aiTreeWidth`，缝可拖）；**左栏能整栏收起**
  （开关在左栏底部那一行，收起后右栏左上角浮出「展开」，落 `aiTreeCollapsed`，0 宽过渡与视频页同一套）。
  - **左栏**是两层树：第一层**项目**（工作目录）、第二层**会话**。项目行右侧「在这里起一段新的」（悬停出）、
    会话行右侧「删除」（悬停出，删前问一句）；顶上「+」不挑目录、接着最近用过的那个。
    会话行的小圆点表示正在跑（几个会话可同时在跑）。一段会话都没有时左栏给一句空态说明。
    **底部一行是两个不跟会话走的入口**：**技能**（管理弹窗）与**收起整栏** —— 不占 composer 工具行。
  - **右栏**挑中会话即**控制台**（上面对话、下面目录与分支 + 同一条 composer）；没挑中是**起始屏**
    （一句居中的开场白 + 一行目录与分支 + 同一条 composer，目录那一行在 composer **外面**；没选目录也画）。
    **「起一段新的」只是切屏**（`drafting` / `startNew`），**会话在发出第一句时才建**（`run` → `ensureSession`）——
    还没说过话的会话不在左栏占一行。
    两屏都没有顶部工具条（标题与导航栏重复）。
  `AiLocationBar.vue` 只在挑中会话那一屏：目录定死（没有「换一个工作目录」—— 目录跟着会话走，
  Pi 按目录分组，换目录 = 新建会话；下拉只有「打开 / 复制路径」）—— 起始屏的目录键在 composer
  上面那一行（最近目录 + 「选择其他目录…」，只记在 `newDir`）；不是仓库或分离头指针时分支格
  不出现（分支来自 `note_repo_state` 那条通用探测，见 [notes.md](notes.md)；
  探测是 AiView 的 `refreshRepo`，分支值作 prop 递进位置栏）。
  `AiComposer.vue`：输入框 + 一行控件（左权限，右「模型」chip 与发送-停止），Enter 发送
  （Shift+Enter 换行，输入法选字的 Enter 不算）。**挑模型与换思考档合成一颗 chip**：点开
  `AiModelMenu.vue` 的浮层（照用户点名的参考设计画）—— 顶行是**当前服务**（字母头像 + 服务名 + API 小签 + 右箭头）：
  点开主面板**左边**那张服务卡（主面板贴着窗口右缘，往右开就出去了），
  卡里列启用的服务（行上名称 + API 小签，当前那个打勾；服务多了在卡里滚），点一个就落到这个
  服务的第一个能挑的模型，卡底「管理模型」报给页面开模型管理弹层；中间「模型」清单**只列当前服务**的模型
  （模型名 +「视觉」小签，选中行末尾打勾、清单多了自己滚）；底部思考强度滑杆（只列这个模型支持的档位；
  照参考设计做成 12px 细药丸跑道 + 18px 白圆钮，**已过的那段取主题色**（`--el-color-primary`，没配主题色就是中性色）、
  余下取跑道灰，每个档位一颗小点（位置与钮同刻度，已过段上的取反色、余下的取浅灰，选中那颗压在钮下）；
  **换档时钮横向滑过去** —— 点跑道那一下由 `pickLevel` 自己算档位写值（经 EP 的拖动会被 `.dragging` 掐掉过渡、
  钮会瞬移），钮上那条 `left` 过渡只在非拖动时生效；**钮不跟悬停 / 拖动缩放**（EP 默认 `scale(1.2)` 与 button 的
  all 过渡都按掉），这一块只留滑这一处动画；不支持思考的模型只有档名没有滑杆）；收放走
  `use-floating-dismiss`（点别处 / Esc / 面板外滚轮收，**面板里的滚轮不收** —— 清单要能滚），**指令与贴的图归 AiView 持有**（两屏各一条 composer
  实例，放页面这层才换屏不丢；composer 经 `update:instruction` / `add-images` / `remove-image` 回报，
  `send` 事件把那句交给页面、页面转 `run`，store 说收下了才清空输入框），`canRun` / `blocking` 也长在
  composer 上。贴图（Ctrl+V）一行缩略图、上限 `AI_IMAGE_MAX` 张、点开 `el-image` 看大图、只收 png / jpeg / webp / gif ——
  形状与边界见上面「约束」。**这一页不摆提示行**：缺什么（目录 / Node / Pi / 模型 / 密钥）由
  `blocking` 一次说一件、只出现在发送按钮悬停里；页面上剩的字都是控件自己的。
  **这一页与知识库无关**：不内置任务提示词（`taskPrompt` 那行「你在下面这个目录里工作：」脚手架只给模型看，
  读历史由 `visibleInstruction` 剥掉）、跑完不做任务绑定的事（见上面「约束」）。干活的不是应用，
  是内置的 Pi（[vendor-pi.mjs](../../apps/desktop/scripts/vendor-pi.mjs) 生成到 `apps/desktop/resources/pi/`，Node 用系统里的）。

### 模型管理一屏

- **模型管理是一屏「服务 + 模型」**（`AiModelDialog.vue`，从「模型」下拉底部进）：顶栏写默认模型
  （`服务 · 模型`，点一下换），下面列服务，能加改停删；服务的形状与落点、`models.json` 的写法见上面「约束」。加服务三步（`AiProviderDialog.vue`）：挑厂商（预设网格 `AI_PROVIDER_PRESETS`，
  「自定义端点」在最前）→ 粘 Key（粘上即自动拉一次端点的模型列表）→ 挑模型（左栏点进右栏，行上预显「加进来会填成什么」，
  端点没报而靠认出的带 ≈）；行上「高级」摊开 `AiModelPicker.vue` 编辑面板：别名（清空回 id）、
  上下文与最大输出（快捷档位 + 认 `128k` 写法）、思考 chips、能力（图片）。高级设置那四格（显示名称 / 服务名称 /
  Base URL / API 形态）**标签与输入框同一行**（两列网格、标签定宽 96px），下方模型两栏高 480px（内容多了正文自己滚）。默认值的「四层」认法与 `thinkingLevelMap` 的写法见上面「约束」。跑哪个模型在 composer 挑（`aiDefaultProvider` /
  `aiDefaultModel`，行为记忆，挑的没了退回第一个能挑的）；服务名撞上 Pi 内置的几个（`opencode-go` / `deepseek` /
  `zai`）时它的内置模型目录也进候选，只影响可选范围。历史包袱：更早的单端点设置
  （`aiProviderName` / `aiBaseUrl` / `aiApiFormat` / `aiModels`）在收敛时搬成一条服务（`legacyAiProvider`）
  后清掉；`aiWorkDir` 已废弃（目录跟着会话走）。

### 会话与留档

- **会话：一段对话一份留档，接着聊就是接着那个进程**。`aiSessions` 只存调度字段；留档由 Pi 写
  （`--session-id` + `--session-dir`）、续聊与重启后还在靠同一 id 再起进程、打开先读历史（`get_messages`，
  只有活进程答得出来）、删除先收进程再按 header id 删 —— 规矩见上面「约束」。

### 权限与一轮的流程

- **工具权限是 composer 左边那一栏**（`aiPermission`，默认「自动编辑」，两档差别只有「执行命令问不问」，
  机制见上面「约束」）：确认条画在**对话的末尾**（命令原文 + 允许 / 拒绝 + 后面还压几条），
  顶部状态这时说「等你确认这条命令…」；确认可能同时压几条（一轮的工具调用是并发的），
  `stores/ai.ts` 用队列按 id 应答，答与不答都在对话里留一行（「允许执行：…」/「拒绝执行：…」）；
  **确认排在会话上** —— 切到别的会话干别的，它还在原来那段里等着。
- **一轮的流程**：写一句 → 交给那条会话的进程（没在跑先起，同一会话一句一轮、同一根 stdin）→
  事件流翻成对话行（失败也落错误行）→ `agent_settled` 收尾但进程留着；停止走 `abort`、应答没回来再按进程树杀。
  画法（气泡、过程块、收据、流式）见 [AiProcess.vue](../../apps/desktop/src/renderer/src/components/AiProcess.vue)；规矩见上面「约束」；正文里的站内链接与结果区「产物」点开在右侧预览栏（`AiView` 编排取数与图片授权、
  `AiPreviewPane.vue` 画，DOCX / PPTX / Excel / HTML 四个画法在 `AiPreviewDoc` / `AiPreviewSlides` / `XlsxPreview` / `AiPreviewHtml`，
  解析口径见 `packages/ai/src/ai-preview.ts`）。

### Pi 与 Node

- **Pi 已随包内置，Node 用系统里的**：资源解析与内置壁纸同一条路子（打包走 `resource_dir`、开发态读仓库目录，
  `\\?\` 前缀要剥）；两处都没有才退回 PATH 上的全局 `pi`，再没有才显示「安装 Pi」（`npm install -g`，
  与包管理器安装同一条会话通道）—— 打包出的安装包里内置那份永远在，这颗按钮只在开发态可能见到。

### 技能弹窗

- **技能**：「技能」按钮弹出的弹窗，两条技能根各一栏（**全局** `%USERPROFILE%\.agents\skills` 与别的 agent
  共用、**项目** `<工作目录>\.agents\skills` 就是技能页「安装到项目」写的那份 —— 两处共用有意为之），
  每栏导入文件 / 导入目录 / 粘地址三颗按钮，行内开关、看 `SKILL.md` 原文、文件管理器、卸载（要确认，
  删的是用户自己的目录，应用不替他提交 git）；**应用不内置任何技能**。装卸边界、`-ns` + 逐条 `--skill`、
  `/skill:` 注入与开关表见上面「约束」；出网只有「粘地址」
  （第九条出口，见[「数据与隐私」](../privacy.md)）。

### 页面结构

- 页面结构：左栏两层树归
  [AiSessionTree.vue](../../apps/desktop/src/renderer/src/components/AiSessionTree.vue)（手写两层列表：固定两层、
  行上悬停按钮、展开态自己说了算 —— 笔记树用 `el-tree` 为的是拖拽与任意深度，这儿用不上）；两屏排版与 composer 归
  [AiView.vue](../../apps/desktop/src/renderer/src/components/AiView.vue) 与
  [AiComposer.vue](../../apps/desktop/src/renderer/src/components/AiComposer.vue)（composer 自己一张卡片，父级只决定摆哪儿）；
  起始屏里开场白与 composer 是**一组**（`.landing__group` 用 auto 上下
  外边距居中，不写 `justify-content: center` —— 窗口矮时那半截会滚不到）；目录与分支那一行
  **是 composer 的同级**（`.landing__dir`，在卡片外面，与挑中会话那一屏的位置栏同一位）；
  回答里的文件链接点开的右侧预览栏归
  [AiPreviewPane.vue](../../apps/desktop/src/renderer/src/components/AiPreviewPane.vue)（页内分栏不是弹层，取数与授权都在 AiView）；
  Excel 画法 [XlsxPreview.vue](../../apps/desktop/src/renderer/src/components/XlsxPreview.vue) 与邮件附件共用；
  模型管理两屏各自一个组件：[AiModelDialog.vue](../../apps/desktop/src/renderer/src/components/AiModelDialog.vue)
  （默认模型 + 服务列表）与 [AiProviderDialog.vue](../../apps/desktop/src/renderer/src/components/AiProviderDialog.vue)
  （加 / 改服务），后者的两半又是
  [AiPresetGrid.vue](../../apps/desktop/src/renderer/src/components/AiPresetGrid.vue)（预设网格与搜索）与
  [AiModelPicker.vue](../../apps/desktop/src/renderer/src/components/AiModelPicker.vue)（模型 / 设置两栏）；技能弹窗归
  [AiSkillDialog.vue](../../apps/desktop/src/renderer/src/components/AiSkillDialog.vue)（「全部 / 全局 / 项目」
  分段筛选与搜索，组头级名 + 根路径 + 计数徽标 + 三颗导入按钮，行内看 / 更多菜单 / 开关；
  详情与「粘地址」各再一层，共三层弹窗）。这些组件都不碰通道：拉列表、写设置、存密钥、写 models.json 定义在
  `stores/ai-providers.ts`（`fetchModels` / `saveProvider` / `removeProvider` / `toggleProvider`），经 `stores/ai.ts` 对外暴露；
  技能那几件事全在 `stores/ai-skills.ts`。


## 涉及文件

```
  src/ai.rs             AI 助手的宿主侧：把提示词写成子进程 stdin 的第一行（RPC 的 prompt、
                        含中文与换行的东西走命令行必炸）、写「自动编辑」那份权限扩展
                        （permission.js，`tool_call` 钩子问宿主）、把 AI 服务整份写成 Pi 的
                        models.json（多服务一份文件，数据目录下的 pi\，
                        安装版 %APPDATA%\Workbench\data\pi\、开发版
                        %APPDATA%\Workbench-dev\data\pi\，
                        apiKey 只写环境变量引用；模型那几条带上下文 / 最大输出 /
                        thinkingLevelMap / 能看图的 input）、
                        **按用户填的 Base URL 拉一次模型列表**（`{baseUrl}/models`，
                        同一个主机同一把 Key，几种回包形状都认，只有人点了那一下才走）、
                        从凭据管理器取密钥并**只经环境变量**注入、替 Pi 关掉它自己的遥测 /
                        版本检查 / RPC 启动时的模型目录刷新，再复用 session.rs 直启进程
                        （带一根可写的 stdin，不经 cmd /C）。模型的形状、提示词与
                        事件 / RPC 帧的读法都在 packages/ai/src/ai.ts；密钥的存 / 查 / 清也在这里
  src/pi_skills.rs       Pi 的技能（AI 助手页那颗「技能」按钮）：两条技能根（全局
                        `%USERPROFILE%\.agents\skills` / 项目 `<工作目录>\.agents\skills`）的
                        列 / 装 / 卸。zip 解包手写（中央目录 + deflate，flate2 已在编译图里）——
                        条目名逐段过越界检查（`..` / 盘符 / 通配字符）、跳过符号链接、解到
                        `.tmp-…` 再整棵改名；「粘地址」那条自己跟着 Location 跳（最多 5 跳，
                        上限 64 MB，只 http/https）。**装进来的脚本只落盘、不执行**，
                        **也不碰 git**（与技能页那条「从文件夹导入」的差别就在这儿）
```

渲染层四处（原注解）：

```
    pi-skill.ts（Pi 的技能：列 / 装（zip / 目录 / 地址）/ 卸四条通道的包装，见 packages/ai/src/pi-skills.ts）
    ai.ts（AI 助手：在一段会话里说一句 / 起进程、按会话 id 前缀认领进程事件、认扩展的确认帧
    并把答复写回那条会话的 stdin、命令应答的配对（`aiRequest`）、停止与会话删除、密钥的存 / 查 / 清）
    ai.ts                AI 助手：环境探测（Pi / Node 在不在）、工作目录的分支探测、
                          AI 服务清单 / 默认模型 / 思考档位 / 工具权限 / 密钥状态
                         这些设置项、服务的增删改（落设置 + 写 models.json + 存密钥三处一起对齐）、
                         从端点拉模型列表、跑一轮的编排（起进程 → 事件流进日志 → 等用户答确认 →
                         跑完不收进程）、确认队列、装 Pi（复用包管理器安装那条会话通道）（stores/）
    ai-skills.ts         Pi 的技能：两条技能根的扫描结果（全局 / 项目）、每个技能的开关
                         （落设置里的 `aiSkillsOff`）、装 / 卸 / 粘地址的编排；起进程那一趟把
                         开着的那些交给 stores/ai.ts（见 packages/ai/src/pi-skills.ts）（stores/）
```
