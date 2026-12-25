# 邮箱（mail）

## 约束

关键落点：`packages/mail/src/`（账户配置形状与收敛、通讯录 `contacts.ts`、RFC 2047 编解码、发信报文 `mime.ts`、
收信解析与沙箱正文 `parse.ts`、广告识别与发件人黑名单 `bulk.ts`，全部带单测；MIME 解析用 postal-mime）、
`apps/desktop/src-tauri/src/mail.rs`（Schannel TLS + 手写的 IMAP/SMTP 命令子集 + 全部 `mail_*` 命令）、
`apps/desktop/src-tauri/src/mail_watch.rs`（后台监视）、`apps/desktop/src-tauri/src/notify.rs`（Windows toast 的
WinRT FFI）、`apps/desktop/src/renderer/src/workbench/mail.ts`（适配）、
`apps/desktop/src/renderer/src/stores/mail.ts`（缓存与策略）。
跨模块通用事实见 [features-and-architecture.md](../features-and-architecture.md)，红线见 [AGENTS.md](../../AGENTS.md)。

**先读这一段就够了**——下面十条红线，破一条就是 bug；每条的依据与边界在下面按主题分的七节里，改到哪块读哪块。

- 地址留空 = 整条出口关闭；填了才连用户自己配的那两台，主机名不设白名单。
- 授权码只进凭据管理器，绝不落 JSON、绝不回渲染层。
- Rust 只做传输，MIME / 编码 / 展示拆解全在 TS。
- 两个逻辑文件夹（收件箱 / 已发送），服务器名靠 `\Sent` 认；发件箱只读、不发 APPEND。
- 连接现连现断，后台只有邮件监视这一条。
- HTML 正文走 sandbox iframe：脚本全禁；附件那档给脚本但**绝不能给 `allow-same-origin`**。
- 外链图片放行（CSP `img-src *` + no-referrer），其余外链资源一律掐死。
- 广告识别：误伤一封真信比放过一封广告难看得多，用户标记远在前。
- 大小上限两侧同源（发信 30 MB、拉正文 24 MB），改就两边一起改。
- PDF 自己用 pdf.js 画，不改 iframe / embed，也不为它开 `wasm-unsafe-eval`。
- Excel（xlsx / xlsm / xls）自己用 SheetJS 读成表格画，动态引、不出网、随包带 codepage 表（老 xls 中文）。

### 出口与凭据

- **第十条出口，「地址由用户给」**：地址留空 = 整条出口关闭；填了地址（且授权码进凭据管理器）才连**用户配置的那两台**
  收发服务器，主机名不设白名单 —— 与 AI 助手的 Base URL 同类。**外链图片跟着信里的地址加载**（营销信主视觉可见，
  请求不带 Referer —— htmlBody 注入 CSP `img-src *` + no-referrer，iframe 再补 `referrerpolicy`），脚本 / 字体 /
  音视频 / iframe 等其余外链一律不许加载；网络目标只有收发服务器与信里引用的图片主机，渲染层照实传 `htmlBody`
  的产物，不要把 CSP 收回「只放行 data:」。
- **授权码只进凭据管理器，绝不落 JSON、绝不回渲染层**：`mail_key_save` 存 `Workbench/mail/<地址>/token`
  （credentials.rs，DPAPI 按用户加密，按地址一条 —— 天然多账户），之后 Rust 命令自己读（`auth_code`）；渲染层只在
  「验证并保存」那一次经参数递它。界面只显示「已配置 / 未配置」。连接参数（地址 / 主机 / 端口）走
  `settings.mailAccounts` 落 workbench-data.json，由 `sanitizeMailAccounts` 收敛 —— 两条不同的落盘，别混。
- **通讯录随同步仓库跨设备共享（明文）**：联系人（名字 + 地址）住 `settings.mailContacts` 明文 JSON
  （不进凭据管理器、不参与外观同步），形状与收敛在 packages/mail/src/contacts.ts（地址是身份，按地址去重）。
  它**走工作日志那条出口**：登录且填了同步仓库时按设备分片推到 `mail-contacts/<设备id>.json`，
  别的设备按地址做后写胜出（删除留墓碑）并写回本机（见「通讯录」实现节与 privacy.md）。**不新增网络出口**，
  但名字与地址以明文进仓库，建议私有仓库；只服务写信时的收件人下拉，不往任何第三方服务发。

### 账户与文件夹

- **多账户**：账户是一份清单（`settings.mailAccounts`，上限 5 —— 逐项收敛、按地址去重，没地址的半截丢掉），
  当前文件夹里各账户合并成**一条按时间排的时间线**（按头部日期新在前，不按来源分组），每封摘要带来源账户：多账户时
  清单行标 `accountTag`（本地部分 + 域名第一段）、阅读栏标全地址，只有一个账户时什么都不标。清单操作都认
  **(文件夹, 账户, uid) 复合身份**（`key`）—— uid 只单文件夹内唯一，收件箱与已发送各是一套 UID 序列；删信按
  (文件夹, 账户) 分组（一个账户一条连接，各自整批 EXPUNGE），某个账户拉取或删除失败只记它一句话，不挡别人。
- **两个文件夹：收件箱 / 已发送**，渲染层只说这两个逻辑名（`@workbench/mail` 的 `MailFolder`）。**服务器文件夹名
  不写死**：网易报成 modified UTF-7 的 `&XfJT0ZAB-`、腾讯报成 `Sent Messages`、自定义服务器什么都可能 —— mail.rs 先
  `LIST "" "*"` 认 RFC 6154 的 `\Sent` 特殊用途属性（服务器自己说的，最可靠），认不出再按候选名比
  （`SENT_MAILBOX_NAMES`），最后按层级末段比（`INBOX.Sent`），都认不出就报「这个账户里没找到已发送文件夹」。
  **不做任意文件夹列表**（草稿 / 垃圾 / 已删除都不进界面），也**不发 APPEND**：163 / QQ 的 SMTP 发完服务器自己会
  存一份，客户端再塞一次会出两封，所以发件箱只读。
- **已读标记只对收件箱发**：发件箱的信本来就读过，别白写一趟服务器；界面也不画未读点、不摆「标记未读」，右键菜单
  里广告与已读两项都不出现（那儿的发件人是自己）。

### 职责切分与 MIME

- **职责切分：Rust 只做传输，邮件语义全在 TS**：Rust 按「现连现断」跑 IMAP/SMTP 命令子集，回结构化摘要与原始报文
  （base64）；MIME 解析（postal-mime 包装）、发信报文构建（buildMime）、RFC 2047、展示拆解全在 @workbench/mail
  （字节级的 base64 工具在 `@workbench/core` 的 `base64.ts`，mail 的桶照旧 re-export）。不要往 Rust 侧加 MIME / 编码逻辑。
- **附件名：两份参数都在时认 RFC 2231 的扩展那份**（`filename*=` / `name*=`）。postal-mime 口径正相反 —— 同名纯参数
  优先（它 decodeParameterValueContinuations 里那条守卫，changelog 4.0.3 明说的），于是自己发的
  `filename="__ DOCX __.docx"; filename*=utf-8''…` 读回来只剩那串下划线，中文名全成 `__`。所以 `parseMessage` 在把
  字节递给它前先跑 `preferExtendedFilenames`（摘掉同名纯参数、只摘这两行头，报文体一个字节不碰）。**别摘这一层**，
  也别把纯参数写回去 —— 只有扩展参数的来信（大多数客户端）本来就解得对。

### 连接策略

- **网易 IMAP 必须先报身份**：不发 `ID` 命令，SELECT 直接 `Unsafe Login` 闭门羹（rust-imap 不支持这条，这就是手写
  协议子集的原因）。流程是 LOGIN 后发 ID、SELECT 被拒且错误带 Unsafe 时补发 ID 重试一次。改这段别把 ID 弄丢。
- **连接现连现断，后台只有一件事**：进页面 / 手动刷新 / 发信 / 切文件夹各是一次独立连接，不缓存到磁盘（正文按
  (文件夹, 账户, uid) 缓存在页面会话内存）；后台**只**有邮件监视这一条。明确不做任意文件夹、邮件搜索、STARTTLS
  （只用隐式 TLS 端口 993 / 465）。

### 后台监视与通知

- **后台监视（mail_watch.rs）**：配了账户（渲染层 `startWatch` 登记）就按登记周期对每个账户现连现断查一轮**收件箱**
  最近 50 封摘要（只查收件箱 —— 新邮件提醒跟自己发的信没关系）—— 周期是 `mailPollMinutes`（默认 30，下限 1 / 上限
  1440 分钟即 24 小时，0 = 关闭；账户弹层末尾「新邮件检查」下拉改，改了立即重登）。判「基准之后到达且**未读**」的新信，判定
  刻意保守：手机读过的不再吵；广告黑名单（`mailBulkSenders`，用户亲手标的）里的不弹；`isBulkMail` 的完整启发式不在
  这里重复。UID 基准连同 UIDVALIDITY 落 `data/mail-watch.json`（只是通知记账，不进同步仓库；丢了无非多弹或少弹一条）。
  轮询放 Rust：窗口收进托盘后 WebView 定时器会被节流。清单为空 = 监视空转。
- **导航栏角标只算正常邮件**：后台监视每轮把各账户收件箱的**未读摘要**推给渲染层
  （`mail:unread`，只带 uid / 主题 / 发件人，另带本轮**开始取数**的 `checkedAt`），渲染层按与清单同一套
  `isBulkMail` 过滤后计数 —— **推广段与黑名单发件人不计入**（广告识别启发式不搬进 Rust）。登记时账户清单变了或监控
  从关到开**立刻补查一轮**（`refresh_now`），否则角标要等满一个周期才出现；`checkedAt` 比本地读信 / 删信 / 清单同步
  更早的结果整批丢弃，防止慢半拍的轮询把刚读完的信刷回未读。角标只覆盖最近 50 封窗口；监控周期设成 0 时没有后台来源
  （进过邮箱页 / 手动刷新之后才更新）。
- **系统通知（notify.rs）是手写 WinRT toast**：不给 tauri-plugin-notification 那串新编译单元开口子 —— 与 Schannel /
  Hello 同一条口径，只给已有的 `windows` crate 加 feature。非打包应用弹 toast 的前提是开始菜单有挂 AUMID 的快捷方式：
  安装器建的那条自带 identifier（tauri-bundler 模板的 `${BUNDLEID}`），dev / 便携由 `ensure_aumid_shortcut` 补。
  点击挂 in-process 的 `Activated` —— 进程死了 toast 也不在场，不存在「点了没反应」；点击后 Rust 唤出主窗口并发
  `mail:notify-click`（账户, uid），渲染层换到邮箱页、打开那封（找不到只开页面）。**排查过的坑（2026-10-07）**：
  Windows 对每个 AUMID 有一条**按应用的通知开关**，关着时 `Show()` 照样成功、通知却静默消失（事件日志
  `Microsoft-Windows-PushNotification-Platform/Operational` 记 `ToastSettingDisabled`）。权威存储是通知库
  `%LOCALAPPDATA%\Microsoft\Windows\Notifications\wpndatabase.db` 的 `HandlerSettings.s:toast`（每个 AUMID 一行，
  0 = 禁），注册表 `HKCU\...\Notifications\Settings\<AUMID>` 的 `Enabled` 只是镜像 —— 只改镜像平台不认。notify.rs
  弹前用 `ToastNotifier.Setting` 自查，被禁给出指路「设置 > 系统 > 通知」的报错而不是静默。ZCode 的通知能用不是因为
  代码不同（同为系统 toast），是它的 `s:toast` 没被关过。

### HTML 正文与附件（沙箱）

- **HTML 正文渲染是 sandbox iframe**：脚本、同源、表单、弹窗全禁（只放行 `allow-top-navigation-by-user-activation`）
  —— 与 AI 预览栏（AiPreviewHtml.vue）同一条硬边界：邮件 HTML 绝不能在带宿主能力的 webview 里执行。没有 HTML 正文
  时按纯文本排版，两者不混（纯文本那档走 `--ink`，明暗跟着主题走，不用另做）。
  **暗色主题下正文整页反色**（`htmlBody` 的 `dark` 选项，MailReaderPane 按 `effectiveTheme` 传入）：信是照浅色纸
  设计的别人家的文档，注入的只有一段 `<style>` —— `html` 整页 `invert(1) + hue-rotate(180deg)`（明暗翻转、色相不偏）
  带 `!important`；`img / video / canvas` 二重反色连元素底色一起抵消（照片按原样画，透明像素底下仍是白纸、透明的黑色
  logo 不会消失在暗底上），行内 svg 刻意不反 —— 黑图标跟着页面翻白；信里自己给图片垫的底色仍以它为准（图片那条
  `background-color` 不带 `!important`），CSS `background-image` 与深色配色的信不单独识别、跟着一起翻。
  **HTML 附件那一档不注入**（`attachmentHtml`）：显式打开的文档按原样看。这段样式不碰 CSP，「正文一行脚本都不跑」
  不变。**边界上两个刻意的口子**：① **外链图片** —— CSP `img-src * data:`（htmlBody 注入）放行，
  请求不带 Referer；其余外链资源照样掐死。② **链接** —— 三处配套：`htmlBody`（parse.ts）把每个 `<a>` 改写成
  `target="_top"`（iframe 里点链接走不通，只能往顶层导航）→ MailReaderPane.vue 的 iframe 只放行「用户点出来的顶层导航」
  （脚本自动跳转照样被沙箱掐死）→ main.rs 的 `on_navigation` 拦下这次导航：应用自己的页面照常放行，http(s) /
  mailto 交给系统浏览器，其余 scheme 一律取消。改任何一处都要三处一起看。
- **HTML 附件：给脚本、不给宿主能力**（2026-10-16 用户点头放开的那一档，正文不受影响）。背景：应用自己的 CSP
  （`tauri.conf.json`，由 Tauri 按 **meta** 注入页面）**会被子框架继承** —— srcdoc / `blob:` / `data:` 三种装载实测
  一样，所以「让附件脚本跑起来」只能靠放宽应用自己的 `script-src`。三件必须同时成立、缺一件附件就是死版面：
  ① `tauri.conf.json` 的 `script-src` 带 **`'unsafe-inline'`**（csp 与 devCsp 两处都要）；② 承载附件的 iframe 给
  **`allow-scripts`**（MailAttachmentDialog）；③ 附件文档自己那份 CSP 放行内联脚本（`ATTACHMENT_CSP`，`attachmentHtml`
  用）。**三条边界别动**：1）iframe **绝不能加 `allow-same-origin`** —— 加了就跟宿主同源，能直接摸到 `window.workbench`；
  现在是不透明源，摸不到父窗口、表单 / 弹窗 / 下载全禁。2）`ATTACHMENT_CSP` 的 `script-src` **只许有 `'unsafe-inline'`**，
  不许加 http(s) / `'self'` / 通配（附件跑自己带的代码可以，去 CDN 取代码不行）；`default-src 'none'` 也留着 —— 它
  同时兜住 `connect-src`，脚本连不上 `http://ipc.localhost` 那条 IPC 口。3）**正文那一档一行脚本都不跑**
  （`SANDBOX_CSP` 里没有 `script-src`、iframe 也不给 `allow-scripts`）—— 放开的是「附件」这一路，不是「读信」这一路，
  别把两份 CSP 合成一份。代价：`'unsafe-inline'` 是给**整个界面**开的 —— 今后任何进到应用自己那份文档里的标签都能
  执行脚本（现有渲染路径都不注入原文标签：markdown 走 `html: false`、正文与附件都在沙箱里）。要再加 `'unsafe-eval'`
  得单独说一声；**这条改动只能在生产态真应用里验**（dev 下页面来自 Vite，CSP 不生效），验法：拿一个带 `<script>` 的
  html 附件点开，脚本跑起来就成。
- **HTML / Excel 的弹窗按窗口给足宽度**：两档共走 `--wide` 的 class —— 宽度 `min(1680px, 100vw-32px)`
  （由组件传 `width`，EP 落成 `--el-dialog-width`），**上边距压成标题栏那 36px、下边距 12px**
  （样式在 global.css）。高度分两档：**HTML 按窗口铺满**（`calc(100vh - 标题栏 - 24px)`，整页别人的东西）；
  **Excel 按内容长**（`--sheet`，height auto，表格往往只有几十行，铺满会在底下留一大片空白），
  到上界 `min(900px, 100vh - 标题栏 - 24px)` 为止，超出由画面自己滚。**上边距必须一起改**：EP 自己那条是
  `margin: var(--el-dialog-margin-top, 15vh) auto 50px`，15vh + 整屏高 + 50px 一定撑破视口，对话框就成了「比窗口还高」
  那个 —— 页脚「关闭 / 另存为」要滚遮罩才看得见（2026-10-16 用户截图里就是这样）。上边距小于标题栏高度会被浮在遮罩
  之上的标题栏压住，所以取 `var(--h-titlebar)`。md / docx / pptx / pdf 四档照旧按文稿一页定宽 920px、EP 原边距。
### 上限与 PDF 画法

- **大小上限两侧同源**：发信 30 MB（`mime.ts` 的 `MAX_MESSAGE_BYTES` = Rust `mail.rs` 的 `MAX_MESSAGE_BYTES`，构建
  这一步就拦）、拉正文 24 MB（与 AI 预览栏二进制同一口径）。改就两边一起改。
- **PDF 在页面里自己画**（`PdfPreview.vue`，pdf.js / `pdfjs-dist`）：**不要改成 iframe 或 embed 内嵌系统查看器** ——
  webview 认不认那套（PDF viewer 在不在、CSP 放不放行子框架）靠不住，而 pdf.js 画出来的东西在哪都一样。它是**动态引**
  （不用这个画法就不进包）。**运行时取的那几样静态资源随包带**（`cmaps` / `standard_fonts` / `wasm` / `iccs`，由
  `apps/desktop/scripts/sync-pdfjs-assets.mjs` 在构建 / 开发前复制到 `apps/desktop/src/renderer/public/pdfjs/`，不进
  版本库）：基址走 `import.meta.env.BASE_URL`，一条都不许指到外面（少了 cmaps 中文正文会空掉；少了 wasm 扫描件那几页
  只剩空白）。**CSP 别为它开 `wasm-unsafe-eval`**：`WebAssembly.instantiate` 会被拦，而同步脚本刻意删掉了
  `jbig2_nowasm_fallback.js` / `openjpeg_nowasm_fallback.js` 两个 JS 兜底，所以依赖 wasm 的扫描件无法退回 JS 解码。
  密码保护的 PDF 打不开（就地说一句）。
- **Excel 在页面里自己读**（`XlsxPreview.vue`，SheetJS / `xlsx`，与小慕预览栏共用这一份）：`xlsx` / `xlsm` / `xls`
  都认（老 BIFF 也解），base64 → 字节 → workbook → 每个 sheet 一张表（首行表头、多个 sheet 给 tab 切），单个 sheet
  **最多画 5000 行**、多出来的给一行说明。**合并单元格按 worksheet 的 `!merges` 还原**：左上角格带
  `rowspan` / `colspan`、被覆盖格跳过不画，越出展示上限的部分按 5000 行裁掉；排版的纯逻辑抽在
  `xlsx-sheet-plan.ts`（带单测），组件只管读工作簿与画表格。**动态引**，不用这个画法就不进首屏包。**老 xls 的中文 codepage 表
  （`xlsx/dist/cpexcel`）随包带、显式 `set_cptable`**：SheetJS 默认会去 CDN 取那张表，必须堵死 —— 不配上老表整列
  乱码（GBK / Big5）。**包从官方源 `https://cdn.sheetjs.com` 装**（npm registry 上没有 SheetJS；`apps/desktop/package.json`
  钉 `0.20.3.tgz`，pnpm lock 记 integrity），只在**安装期**取一次，运行时零外部取数；库走 Vite 打进随包资源，
  不碰全局 CSP（无 `eval` / `Function`，现有 CSP 足够）。**表画在纯白纸面上，纸上的字色 / 表格线 / 表头底色
  取 `tokens.css` 的纸面那一组（`--paper-*`）**，不跟主题翻 —— 暗色下 `--ink` 近白、`--border` 近黑，用主题令牌就是
  白字白底、整张表看不见（2026-12 修的就是这条）。

## 实现

### 页面、清单与空态

- **页面**（MailView.vue）：左清单右阅读（与 AI / 笔记 / 视频页同一副外壳），左栏宽度住 theme.json 的 `mailListWidth`
  （拖两栏之间的缝改，PanelResizer 三段式：只改本地、松手落盘）。**左栏头部是一颗分段选择器**（`el-segmented`，
  **三签**：收件箱 / 已发送 / **联系人**；换签把多选态收掉 —— 勾选按旧清单身份记的）。前两签是邮件清单：切换走
  `setFolder`（关阅读栏、清清单、重拉），切进联系人签只走 `setTab` 的「收掉阅读栏」半条 —— **`folder` 不动、邮件
  清单留内存**，切回收件箱立刻还是那批信（通知点开也会把签拉回邮件上，见 `setFolder` 里 `tab.value = next`）。
  清单行拆在 MailListRow.vue（收件箱 / 推广段 / 发件箱共用）：**一行一张小卡片**（`--bg-subtle` 底、1px 透明边框、
  卡片间 4px 缝），左端一枚 28px 的**首字头像**（发件箱取收件人；**8 档柔和色按展示名稳定散开**，同一发件人恒色、
  不表达状态；调色板只在 MailAvatar.vue，别扩到姓名 / 主题 / 整行），右侧两行：第一行「未读点 + 发件人 + 来源账户
  （多账户时）+ 短日期」，第二行「主题 + 附件回形针」（发件箱第一行换成收件人、不画未读点）。**来源账户压在发件人
  旁边**（等宽小字、前置中点，完整地址由 title 兜着）；**短日期**走 `displayListDate`（今天 `19:35`、昨天「昨天」、
  同年 `11/07`、跨年 `2025/11/07`）。行首复选框只在多选态出现。**整行都是开信面**（点击挂卡片容器，内边距与空白
  都算；行内那颗按钮只为键盘，原生 click 冒泡到行上；复选框自己 `@click.stop`）。**正在读的那封**（`is-active`）：
  卡片底取 `--bg-selected` 与 `--bg-subtle` 调和到约三成（满浓度会压成实心色），左侧 3px 主题色窄轨、1px 主题色描边；
  头像保持自己的柔和色不换主题色；**主题与发件人两行取主题色**（`--ink-accent` —— 主色按对比度推深 / 推亮那档：直接拿主色当字色
  在浅底读不清，亮绿那类才 2.1:1；色相不变，没配主题色时是 `--ink`）—— 主题最重（加粗），发件人同色、字重照旧，
  日期 / 来源账户 / 回形针抬到 `--ink-2`。未读那行加粗字色到 `--ink`，但**正在读的那封走主题色**。底部一行是
  「账户 / 写邮件」两个入口。拉列表时机：页面挂载、KeepAlive 换页回来（onActivated）、点刷新、切邮件签；`listInFlight`
  挡重复，拉的中途切了文件夹就把这批结果丢掉（`requested !== folder` 比对）。发件人展示名与主题的 RFC 2047 解码在
  行组件里做（`displaySender` / `decodeEncodedWords`），收件人那一路是 `displayRecipients`（顿号连接，引号串里的逗号
  不当分隔符）。
- **没选中邮件时阅读栏摆 EmptyState**（「还没有打开邮件」/「在左边的清单里点一封，正文显示在这里」）：什么都不摆
  右边就是一整片空玻璃。**没配置账户也是同一副**（「还没有配置邮箱账户」+ 那颗「配置邮箱账户」收进 actions）。
  **通讯录那一签的右栏照旧空着** —— 那签内容就是左边名单。
  **阅读栏的玻璃壳只在配置了账户之后画**（`mail-view__main` 的 `panel` 类跟着 `mail.configured` 走）：没配置是功能的
  缺省态，右栏裸压画布 + 居中空态、白色文字（ink），与技能 / Git 的整页空态同一待遇（2026-11 用户定）。
  **未配置时整个左栏不存在**（MailView 只渲染阅读栏，清单与分隔条都不出、grid 收成一列）—— 缺省态就是页面上唯一的
  内容；「未配置」分支排在阅读栏各态最前，联系人签残留（账户被移除时）也盖不住配置入口。

### 读信与附件

- **读信**：点清单行 → `mail.openMail(item)` → 高亮（`activeKey`）在点击那一刻切，正文缓存查一次，有就开；没有才
  `mail_fetch_body`（base64 回来；收件箱顺带标已读，发件箱不标）→ `parseMessage` 拆成文本 / HTML / 附件 / 内联图
  （**缓存里存的是解析件**）；沙箱文档（注入 CSP、cid 换 data URL、链接统一 `target="_top"`、暗色整页反色）由
  MailReaderPane 按当前主题现场生成（`htmlBody` 的 `dark` 选项），切主题重算 srcdoc、正文跟着明暗走。下载期间又点别的不被吞：排队等当前
  这封完事接着开（只记最后一封）；下载完时若最新点的已不是它，只进缓存不换内容 —— 高亮与阅读栏永远指同一封。列表
  未读点就地更新。阅读栏头部是「回复」（发件箱第一行摆收件人，前面挂「收件人」小字；回复也发给当初收到这封的人 ——
  `recipientAddress`）、「标记已读（未读）」（只在收件箱画），多账户时还标收自哪个邮箱 —— 回信默认从它发；附件一颗
  一片，按 `attachmentKind`（packages/mail）分三种打开方式：**能在应用里打开的，整片都是入口**（片子是「一颗内层按钮
  + 右端一颗另存图标」拼的 —— 按钮不能套按钮，另存留外层）—— 图进 EP 的 `el-image-viewer`（页面持一个实例：该封里
  所有图左右切、滚轮缩放、Esc 或点外面关，`teleported` 才不会被子栏 overflow 裁掉）；**md / html / docx / pptx / pdf / Excel
  进预览弹层**（MailAttachmentDialog：md 借 MarkdownView、html 借 sandbox iframe、docx 借 AiPreviewDoc、pptx 借
  AiPreviewSlides、pdf 借 PdfPreview、xlsx / xlsm / xls 借 XlsxPreview —— 六件都只吃 base64、都在浏览器里画、都不出网，
  pptx 的 pdf.js 兜底与外部媒体在那边显式关着（`pdfjs: false` / `externalMedia: 'block'`））；应用里画不了的（压缩包 /
  老式 .doc .ppt）整片点开就是「另存为」（pickSavePath 挑路径 + `mail_attachment_save`
  落盘，与 vault_key_export 同一个信任模型）。**html 那一档在弹层里是会跑的页面**（脚本放行，边界见「约束」），弹层
  **按类型定尺寸**：html 与 Excel 宽档（`--wide`），其余四档按文稿一页定宽 920px；html 整页铺满，Excel 按内容长到上限后自己滚。片子的样子：左首一块**定宽小方块**
  —— 图给缩略图、认得出的五种给一枚**按类型着色的图标**（PDF 红 / Word 蓝 / 幻灯片橙 / Markdown 紫 / 网页青，色阶只
  出自 packages/mail 的 `attachmentTint`），Excel 等其余类型走 `attachmentBadge` 出的扩展名角标（`sheet` 虽有着色表，UI 里
  暂未配独立图标），认不出的（zip / rar / 老式 .doc）同样给扩展名角标，名字
  走 `--ink`、大小退到 `--ink-3`；图与缩略图都取 `attachmentDataUrl` —— 手里的 base64 拼 data URL，预览不落盘。
  **md 是唯一一处把邮件内容画进宿主 webview 的地方**（html 进的是沙箱 iframe）：走 markdown-it（`html: false`，原文
  标签早被转义，v-html 拿到的是安全片段），正文外链图片跟着信里写的地址加载 —— 与 HTML 正文那条口子同一个口径，
  别在这条路上放脚本。

### 删除与多选

- **删除（右键入口，多选态勾选）**：右键「多选删除」是入口 —— 把右击的这封勾进批次的同时进入**多选态**（Ctrl+点选 /
  Shift+点范围 / Ctrl+A 也进）：每封左侧亮出复选框（**不常驻**），点行从「开信」变成「勾 / 撤」（Shift 从锚点整段勾），
  清单上方出一条「已选 N 封」——删除（确认框过一道，只删此刻看得见的勾选）与取消。**多选态是显式开关，不跟勾选数走**：
  左侧那颗**三态全选框**（看得见的全勾上 = 勾、一部分 = 半勾）取消勾选只是**清掉勾选** —— 复选框还亮着、接着挑；
  删完一批退出多选态；操作条「取消」或 Esc 也退出。全选框勾上 / Ctrl+A = 勾上看得见的全部（含展开着的推广段）。右键
  跟着勾选态变：已勾选时「多选删除」变「删除所选 N 封」——直接确认删整批；「删除邮件」始终只删右击那封。服务器侧只有
  一条链路：`mail_delete` 收 (文件夹, uid 数组)，一条 IMAP 会话 `UID STORE 3,5,9` 整批标 \Deleted、一次 EXPUNGE（收走的
  是**所有**带 \Deleted 的信 —— 本命令每次独立连接、只标这一批，所以只收它们；单封也走它）；勾选跨账户时 store 按
  (文件夹, 账户) 分组，一个账户一条连接，某个账户失败只记一句话、其余照删。删成后清单就地摘掉、正文缓存扔掉、正在
  读的关掉，不等下次刷新；删中那几行变淡转圈接不住点。推广段收着时看不见的行不参与勾选与删除。

### 账户、写信与通讯录

- **账户弹层**（MailAccountDialog.vue，penetrable）：上半是已配账户清单（逐个「编辑 / 删除」，可同时配多个，上限 5），
  下半是表单 —— 新增一个或编辑选中的。末尾隔一条细线是全局项「新邮件检查」（`mailPollMinutes`，下拉：关闭 / 1 / 5 / 10 / 15 / 30 / 60
  分钟）—— 后台监视周期，改了立即落盘并重登，不进「验证并保存」链路。平常只有地址与授权码两样 —— 163 / 126 / QQ
  （含 foxmail.com）的收发服务器跟地址后缀自动带出（`presetForAddress`），整段收进「服务器设置」；认不出的域名才自动
  摊开，手改过服务器（`hostsTouched`）预设就不再覆盖。**编辑模式地址锁死** —— 地址是账户身份，换地址走「删除 + 新增」
  （免得旧账户的授权码被顺手清掉）。「验证并保存」一条链路：授权码重填了先 `mail_verify`（收发各连一遍）→ 连接参数
  `updateSettings` 并进 `mailAccounts` 清单 → `mail_key_save` 存授权码；新增保存后弹层留着接着添，编辑保存后关掉。
  **「删除」**（清单行上，走 ElMessageBox 确认）：授权码清出凭据管理器 + 从清单摘掉。校验失败就地显示（formError 行），
  不飘 toast。
- **写信弹层**（MailComposer.vue，penetrable）：配了多个账户才摆「发件邮箱」选择（回信默认收信那个，新邮件是清单
  第一个；一个账户不画）；**收件人是一颗可新建的多选下拉**（`el-select` multiple + filterable + allow-create +
  default-first-option）—— 候选是通讯录（标签「名字 <地址>」，见 contacts.ts 的 `contactLabel`），也可当场打地址回车
  （`default-first-option` 让「打的正好是已有联系人」落回选项而不新建重复）；**粘进来的值照样认**：每项过一遍
  `splitTypedAddresses`（逗号 / 分号中英文 / 空白都是分隔符），所以「a@x.com, b@y.com」粘成一条也是两个收件人。已填的
  值不在通讯录时（手打的、回信预填的）补成候选。**发信不顺手存联系人**：地址只用来发信，要不要进通讯录由用户自己说
  （右键存 / 左栏「联系人」那一签里加）。附件 `pickFiles` 多选 + `readBinaryFile` 读 base64（文件是用户亲手挑的，
  不需要圈范围）；回信预填 `Re:` 与 `> ` 引用体。发送失败表单原样留着，改一改能再发。**发送成功不主动重拉收件箱**
  （新信未必排得进最近 50 封），但发件箱正开着就顺手 `refreshList()` 重拉一次（服务器把刚发的存进了已发送）。
- **通讯录**（左栏「联系人」签 + MailContactEditDialog.vue / MailContactMenu.vue；数据住 `mailContacts`）：一份
  本机权威、跨设备共享的小名单，形状与收敛在 contacts.ts（`MailContact` = 名字 + 地址 + 同步字段 `updatedAt` / `by` /
  `deleted`，**地址就是身份**：按地址去重、`sanitizeMailContacts` 丢没有地址的、上限 500；**不参与外观同步** —— 与
  `mailBulkSenders` 同待遇）。**名单就是左栏那一签**：一个人一张小卡片 —— 左侧首字头像（与 MailListRow 共用 MailAvatar.vue：
  按名字散到八档柔和色、暗色换深底浅字），右侧两行「名字 / 地址」（没名字时主行摆地址、两者相同时不重复画；
  地址用等宽小字），名单顶上只报一句「N 位联系人」。**行上不带按钮**：
  编辑与删除收在右击弹出的 MailContactMenu（与邮件清单行右键菜单同一副外壳：位置贴指针、夹回窗口、左键点别处 / Esc
  收起），空名单一句「还没有联系人」，删除中整行变淡转圈。右栏在那一签空着（`mail.tab === 'contacts'` 分支），头部
  右端那颗面板级动作从「刷新」换成「**新增联系人**」（只在自己那一签出现）。**新增与编辑都开小弹窗**
  （MailContactEditDialog，penetrable）：名字（可留空）＋ 邮箱地址两栏，编辑时地址锁死 —— 换地址走「删除 + 新增」
  （与邮箱账户同口径），新增撞上已有地址就地说一句；保存后关掉。**删除不做确认框**（名单少一条随时能加回来），失败
  才飘错误。另一个入口是清单行右击「**存为联系人**」（MailContextMenu 首项）—— 存的是这行的**对方**（收件箱看发件人
  `senderAddress` / 显示名 `displaySender`，发件箱看收件人 `recipientAddress` / `recipientDisplay`，群发只认头一个），
  已在名单里时变「移出联系人」（与「标记为广告」同一种两态写法）；信里没写名字（展示出来就是地址）时只存地址。
- **通讯录的跨设备同步**（与工作日志同一条出口）：登录且填了同步仓库时，每台机器把合并后的通讯录快照（记录 + 墓碑）
  推到 `mail-contacts/<设备id>.json`（单写者，一台机器只写自己那份），读别的机器分片后合并**写回本机**
  （联系人可改名、可删除，只在内存里合并没有落点）。合并规则在 packages/mail/src/contacts-sync.ts：按地址（小写身份）
  取并集，同一个地址用 `(updatedAt, by)` 取大者（后写胜出，同值按设备 id 破平），**删除留墓碑参与比较**（离线设备带回的
  旧记录输给较新的墓碑，不会复活；更晚重新添加同一地址则是新的一次添加）。输出按地址排序，两台机器算出的结果逐字节一致。
  墓碑一并落在本机 `mailContacts`，展示时由 `projectContacts` 滤掉；旧数据没有时间戳的第一次同步时补 `Date.now()` +
  本机设备 id 并落盘。**自动触发**：进「联系人」签（含页面挂载 / KeepAlive 切回在那一签）拉一轮，每次新增 / 编辑 / 删除
  联系人写盘成功后各跑一轮；同一时刻只跑一轮，跑着时又改了等本轮收场补一趟（`stores/mail.ts` 的门禁），失败只在联系人签
  留一行字、不弹消息，成功静默。没登录 / 没配仓库时安静跳过（本机名单照常完整）。同步命令 `mail_contacts_sync_*`
  与其余几条共用同一个 `token-sync` 克隆、同一把 `sync::lock_workflow` 锁（渲染层只有 store 级单飞门禁，不经过
  `sync-queue.ts` 的 `enqueue`），**不是新出口**；
  代价是名字与地址以明文进仓库，建议私有仓库。

### 取数与筛选

- **列表摘要的来路**：Rust 按序号区间拉最近 N 封的 `UID FLAGS BODY[HEADER.FIELDS
  (FROM TO SUBJECT DATE)] BODYSTRUCTURE`，
  ENVELOPE 不用 —— 头部四件套是原始文本，拆解（编码词 / 名字与地址 / 日期）全在 TS。收件人（TO）收件箱用不上，
  发件箱的清单行与回信落点都要它，两个文件夹走同一条 FETCH（一份代码路径，不为一个字段分岔）。附件标记是
  BODYSTRUCTURE 里找 ATTACHMENT 的启发式，宁漏勿误。
- **广告邮件默认不画**（`bulk.ts` 的 `isBulkMail`，store 里过筛）：**用户标记远在前** —— 清单行右击「标记为广告」
  （MailContextMenu），发件人地址进 `mailBulkSenders`（sanitizeMailBulkSenders 收敛），这个发件人**过去与将来**的信
  都算广告；对黑名单里的发件人再右击是「取消广告标记」。自动启发式只兜显然的：发件人地址的批量前缀（promo /
  newsletter 这类；order / service 这类事务性前缀与裸的 `news` 刻意不收 —— LinkedIn 这类正常通知就从 news@ 发）与
  主题广告词（中文包含、英文整词；词表刻意窄，只留不可能出现在事务信里的词 —— 「优惠 / 限时 / 优惠券 / 红包 / 周刊」
  在续费提醒、券过期通知、订阅周刊标题里照样出现，收了就是一串误伤）。**`List-Unsubscribe` 头已弃用** —— 网易收件箱
  实测大量正常通知也带它，单凭它一拦就是几十封误伤；头等原则不变：**误伤一封真信比放过一封广告难看得多**。这些信
  **不进收件箱清单** —— 收进清单底部分开的一段（「推广邮件 N 封」，数字收在小胶囊里；默认折叠，展开也是自己一段、
  不与正常邮件混排），勾选 / 删除 / 右键与正常邮件同一套。**发件箱不筛广告**（发件人是自己，按发件人判没道理，右键
  也没有那项）。改词表要连着 mail.test.ts 的口径一起过。

### 后台监视与角标

- **后台监视的链路**：App.vue 挂载时 `mail.startWatch()` → `mail_watch_register`（账户 + 黑名单 + 周期，内容签名比对，
  变了才重登）→ Rust 的 `mail-watch` 线程每分钟醒一次、距上轮满登记的周期才查（失败也记账，等下一个周期，不把服务器
  摁着打）。第一轮只立基准不弹（UID 序列还没对上号）；通知正文是「账户有 N 封新邮件」，不解读主题 —— RFC 2047 解码
  在 TS，Rust 不复做一份；提示音显式挂系统的 `ms-winsoundevent:Notification.Mail`。`refreshList` 的并发调用共享在途的
  同一个 Promise（页面挂载与通知点击可能前后脚各调一次）。
- **导航栏角标**（`NavRail.vue` 的邮箱项 + `components/UnreadBadge.vue`；状态在 `stores/mail.ts` 的 `unread`）：
  账本是各账户收件箱**未读摘要**的集合（`{uid, subject, from}`），计数时逐条过 `isBulkMail`（`countUnreadMails`）——
  所以「标记为广告」一改，角标立刻掉、不必等下一轮。来源两路：后台推送的 `mail:unread`（`startWatch` 里
  `onMailUnread` 订阅）与进页面 / 刷新的清单（按 `!seen` 重建；取数失败的账户保留上一轮）。打开未读信、标已读、
  删信就地摘掉，标回未读补回；触到本地的动作都记时刻，比它更早开始取数的后台结果不再采用。

### 测试

- **测试**：@workbench/mail 的 77 个用例（`mail.test.ts` 71 条 + `contacts-sync.test.ts` 6 条；收敛 / 编码词 / 报文构建（含 HTML 的 alternative 档）/ 解析与沙箱正文 / **清单日期** / 附件的打开方式
  （含 pdf / html 两档）、类型图标 / 角标与图片判定、每类的着色（`attachmentTint`）/ HTML 附件的预览文档（沙箱头 /
  没有 head 的片段 / 链接改写 / 声明字符集解码 / **放行内联脚本而不放行任何外链脚本**）/ **正文那一档照旧一行脚本
  都不跑** / **附件名归一（含「自己发的信读回来是原名」整条路）** / 广告识别 / 收件人列表拆解）；mail.rs 的
  `#[cfg(test)]`（字面量标记 / 括号项解析 / 头部折叠展开 / EXISTS / UIDVALIDITY / **文件夹：LIST 解析（引号串与字面量
  两种名字）、`\Sent` 属性与候选名取舍、逻辑名收敛** / 点填充 / SMTP 多行应答 / 参数收敛）；mail_watch.rs 的
  `#[cfg(test)]`（新邮件判定：基准 / 未读 / UIDVALIDITY 换茬 / 黑名单 / 高水位不倒退 / 发件人地址拆解 /
  角标未读摘要 / 登记补查的时机）；notify.rs 的
  `#[cfg(test)]`（XML 转义 / PKEY 常量）。协议层没有真连接测试 —— 改收发流程要拿真邮箱跑一遍（见 AGENTS.md 第 6 节
  的验证脚本），**认已发送文件夹这件事尤其要在网易与腾讯两边的真账户上各跑一次**（`\Sent` 报不报、名字是哪种写法
  只有真连才知道）。

## 涉及文件

Rust 侧：

```text
（通讯录同步不是新出口：复用 sync.rs 的 publish_files_at / read_device_shards_for 与 token-sync
 克隆那把锁，命令 mail_contacts_sync_publish / mail_contacts_sync_pull 在 commands.rs，
 目录常量 MAIL_CONTACTS_SYNC_DIR 在 paths.rs —— 与工作日志那组分片同一套、见 sync-and-auth.md）
apps/desktop/src-tauri/src/mail.rs
  邮箱宿主侧（163 / 126 / QQ 等用户配置的账户，可同时配多个）：Schannel TLS +
  手写的 IMAP/SMTP 命令子集（含 LIST 认「已发送」文件夹）+ mail_* 十个命令 ——
  第十条联网出口（授权码进凭据
  管理器）；网易 IMAP 要先发 ID 命令（否则 SELECT 报 Unsafe Login），见模块文档「约束」
apps/desktop/src-tauri/src/mail_watch.rs
  邮件后台监视：按设置周期（mailPollMinutes）的**收件箱**新邮件检查（UID 基准 + 未读 + 黑名单，进度落
  mail-watch.json）+ 弹系统通知 + 每轮推 `mail:unread`（各账户未读摘要，导航栏角标用）；
  账户清单由渲染层 mail_watch_register 登记，清单变化 / 从关到开时立刻补查一轮
apps/desktop/src-tauri/src/notify.rs
  Windows toast 的手写 WinRT FFI：ToastNotificationManager + AUMID 快捷方式
  （安装器建的那条自带 identifier，dev/便携由 ensure_aumid_shortcut 补），
  点击经 in-process Activated 回调回到本进程
```

渲染层：

```text
apps/desktop/src/renderer/src/workbench/mail.ts
  邮箱适配层：mail_* 命令的 invoke → Result 收敛（都带 folder 逻辑名）；MIME 解析与报文构建在 @workbench/mail
apps/desktop/src/renderer/src/workbench/mail-contacts.ts
  通讯录同步适配：stampContact（写记录打 updatedAt / by，删除写墓碑）/ syncMailContacts
  （拉分片 → 合并写回 settings.mailContacts 并 emit settingsChanged → 推本机分片，与工作日志同一出口）
apps/desktop/src/renderer/src/stores/mail.ts
  邮箱页状态：当前文件夹（收件箱 / 已发送）/ 列表 / 正文（按 (文件夹, 账户, uid) 的会话内存缓存）/
  发送 / 后台监视的登记与通知点击 / 角标账本（unread）/ 通讯录（含墓碑的完整记录与展示名单）
  （startWatch）；拉列表与通讯录同步的触发时机在这层
apps/desktop/src/renderer/src/components/UnreadBadge.vue
  未读角标（导航栏邮箱 / 顶栏禅道共用）：灰度小胶囊，0 不画、>99 收成 99+
apps/desktop/src/renderer/src/components/MailView.vue
  邮箱页外壳：两栏布局（左栏宽度住 theme.json 的 mailListWidth）、拉列表时机与那几个弹层
  （账户 / 写邮件 / 回复）；左栏与右栏的内容分别在同目录的 MailSidebar / MailReaderPane
apps/desktop/src/renderer/src/components/MailSidebar.vue
  左栏：三签切换（收件箱 / 已发送 / 联系人）、邮件清单与推广段、多选删除、通讯录与它的右键菜单；
  「账户」「写邮件」用 emit 交给父组件
apps/desktop/src/renderer/src/components/MailReaderPane.vue
  右栏阅读区：未配置 / 拉正文骨架 / 未选中三态；HTML 正文走 sandbox iframe（文档按当前主题现场生成 ——
  暗色注入整页反色；外链图片照常显示，脚本全禁，链接经顶层导航转交系统浏览器）；附件片按 attachmentKind
  分打开方式：图进 EP 查看器、md / html / docx / pptx / pdf / Excel 进 MailAttachmentDialog，其余点开另存为；
  左首那块小方块按 attachmentTint 着色（唯一按文件类型着色的地方）
apps/desktop/src/renderer/src/components/MailAttachmentDialog.vue
  附件预览弹层：md（MarkdownView）/ html（sandbox iframe，文档由 attachmentHtml 准备）/
  docx（AiPreviewDoc）/ pptx（AiPreviewSlides）/ pdf（PdfPreview）/ Excel（XlsxPreview）在应用里看；
  弹窗定高、宽度照 docx 一页（A4 794 / Letter 816）定的 920px —— html 与 Excel 两档例外：
  宽档（`--wide`；html 整页铺满、脚本放行但沙箱给 allow-scripts 不给 allow-same-origin，Excel 按内容长、到上限自滚、保留画面白边），
  其余五档页外不再堆一大片白，中间那块自己滚（global.css 的 .mail-preview-dialog 一组），
  脚上一个「另存为」
apps/desktop/src/renderer/src/components/XlsxPreview.vue
  Excel 画法（与 AI 预览栏共用）：SheetJS 动态引，base64 → 字节 → workbook → 一张张表，
  多个 sheet 给 tab 切、单表最多 5000 行；老 xls 中文的 codepage 表随包带、显式 set_cptable；
  合并单元格按 !merges 还原成 rowspan / colspan
apps/desktop/src/renderer/src/components/xlsx-sheet-plan.ts
  合并单元格排版的纯逻辑（planSheet：输出要画的格子及 rowspan / colspan，裁掉越出展示上限的区域，
  sheet_to_json 截短的行按合并区补齐列）；带单测
apps/desktop/src/renderer/src/components/MailListRow.vue
  邮件清单行：一行一张小卡片（首字头像走 MailAvatar.vue / 发件人旁的来源账户 / 短日期 / 附件回形针）；
  收件箱清单、推广邮件段与发件箱共用一副；发件箱里第一行摆收件人，多选态才亮复选框
apps/desktop/src/renderer/src/components/MailAccountDialog.vue
  账户弹层：连接参数 + 授权码（凭据管理器），163/126 预设自动带出
apps/desktop/src/renderer/src/components/MailComposer.vue
  写信弹层：收件人 / 主题 / 正文 / 附件，回复预填
apps/desktop/src/renderer/src/components/PdfPreview.vue
  PDF 画法：pdf.js 一页一页画到画布上（上下一颗按钮翻页）；cmaps / 标准字体 / wasm 随包带
  （`apps/desktop/scripts/sync-pdfjs-assets.mjs` → `public/pdfjs/`），别改成 iframe / embed
```

域包：

```text
packages/mail/src/contacts.ts
  通讯录的形状与收敛（MailContact = 名字 + 地址 + 同步字段 updatedAt / by / deleted，
  sanitizeMailContacts：按地址去重、没地址的丢、上限 500；contactLabel / contactOf / splitTypedAddresses）
packages/mail/src/contacts-sync.ts
  通讯录跨设备合并（纯函数 + 单测）：单写者分片 MailContactShard、sanitizeMailContactShard、
  mergeMailContactShards（按地址 LWW + 墓碑、按地址排序两端逐字节一致）、mailContactShardOf、
  sameMailContacts、projectContacts（滤墓碑）、stampMissingContacts（旧数据补戳）
packages/mail/src/mail.ts
  账户配置的形状与收敛（sanitizeMailAccount）、163/126 服务器预设、文件夹的逻辑名（MailFolder）
packages/mail/src/rfc2047.ts
  RFC 2047 编码词的解（B/Q、各字符集经 TextDecoder）与中文主题的 B 编码
packages/mail/src/mime.ts
  发信报文构建（有 html 时正文是 multipart/alternative：纯文本 + HTML 两档；
  附件另包 multipart/mixed、RFC 2231 文件名、30 MB 上限）与附件的
  Content-Type 猜测
packages/mail/src/parse.ts
  postal-mime 包装（parseMessage，含附件名的归一 preferExtendedFilenames）、
  沙箱文档生成（正文 htmlBody：CSP + cid → data URL + 暗色整页反色的 dark 选项；
  HTML 附件 attachmentHtml：同一副沙箱头与链接改写，另按文档声明的字符集解码）、
  发件人 / 收件人（displayRecipients、recipientAddress）与日期的展示拆解
  （阅读栏 displayDate / 清单短串 displayListDate）、
  附件的打开方式与片子上的左首（attachmentKind、attachmentBadge、attachmentTint、isImageAttachment、
  attachmentDataUrl、attachmentText）
```
