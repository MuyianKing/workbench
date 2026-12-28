# 目录结构

monorepo 的树与逐项注解；逐包分工与语言约定见 [features-and-architecture.md](features-and-architecture.md) 的「技术栈」。

树里只留底座与一行式条目；各模块自己的文件与链路注解，见 `modules/<模块>.md` 的「涉及文件」。

```
apps/desktop/            桌面应用（自包含：渲染层 + Rust + 随包资源 + 构建脚本）
  src-tauri/               Rust 后端
  src/main.rs            入口、窗口、托盘、单实例、生命周期
  src/panic_log.rs       panic 落痕（release 是 panic=abort，崩溃证据只留这一份）—— 注解见 modules/ipc-and-state.md
  src/hang_watch.rs      挂起看门狗（主线程停泵消息时把现场写进 hang.log）—— 注解见 modules/ipc-and-state.md
  src/error_log.rs       错误日志（后台链路的失败收进 error.log）—— 注解见 modules/ipc-and-state.md
  src/common.rs          跨模块通用小工具：Unix 时间、截断、打码、历法换算、uid 白名单、密钥尾号
  src/commands.rs        IPC 命令层（薄：取数据 / 落盘 / 调系统能力）
  src/session.rs         子进程会话：起命令、按批回传输出、按进程树终止
  src/proc.rs            带超时的子进程原语 + 进程树终止
  src/store.rs           去抖 JSON 落盘（300ms 合并 + 临时文件 rename）
  src/fs_util.rs         文件底座：路径守卫（is_plain_segment）与原子写 —— 注解见 modules/ipc-and-state.md
  src/paths.rs           数据目录与指针（安装版与旧 Electron 版同一位置，开发版另用 Workbench-dev）
  src/system.rs          端口检测（GetExtendedTcpTable）、资源管理器、ShellExecute
  src/env.rs             环境页：运行时 / MySQL / Redis 探测、服务路径缓存、脱离应用起进程
                         —— 注解见 modules/environment.md
  src/nvm.rs             nvm 探测 + 全局版本切换（重建 junction）—— 注解见 modules/projects.md
  src/nrm.rs             nrm 探测与镜像源切换 —— 注解见 modules/projects.md
  src/project_git.rs     项目仓库的 git log / 分支清单（只读）与用户触发的 git pull --ff-only —— 注解见 modules/projects.md、work-log.md
  src/qoder_cleanup.rs   Qoder 下线后的一次性残留清理（wb-qoder / qoder-earnings / ~/.qoder-cn）
  src/token.rs           用量数据源聚合 —— 注解见 modules/sync-and-auth.md
  src/notes.rs           笔记文件夹的扫描 / 读写 / 增删改名 —— 注解见 modules/notes.md
  src/md_window.rs       资源管理器「打开方式」的独立 Markdown 编辑窗口（会话 / 关闭握手）—— 注解见 modules/notes.md
  src/sync.rs            同步与 git 管道（各域分片的推 / 读）—— 注解见 modules/sync-and-auth.md
  src/sync_images.rs     笔记图片仓库的上传 / 列清单 / 删图 —— 注解见 modules/notes.md
  src/relay_core.rs      网关的配置 / 密钥 / 启停 / 状态形状（注解见 modules/gateway.md）
  src/wb_*.rs            TBuddy 网关后端（23 个模块）：账号与落盘（wb_account）、生命周期（wb_gateway）、
                         请求编排（wb_relay）、本地 HTTP 服务（wb_server）、路由（wb_router）、
                         上游对话 / 鉴权 / 计费（wb_api_chat / wb_api_auth / wb_api_billing）、
                         SSE 线格式（wb_sse）、账号池与额度（wb_pool / wb_quota）、积分与定价
                         （wb_credits / wb_pricing）、设备指纹与出站身份（wb_fingerprint / wb_identity /
                         wb_jwt / wb_sanitize / wb_upstream）、模型目录（wb_models）、用量与活动
                         （wb_usage / wb_activity）、任务与福利（wb_tasks / wb_gateway_perks）—— 见 modules/gateway.md
  src/repo_git.rs        Git 页的只读仓库读取（仓库 / 分支清单 / 提交 / 目录树 / 文件历史 / 差异 / 补丁）
                         —— 注解见 modules/git-client.md
  src/remote.rs          远程协助外壳（Core 装配 / Ui 副作用 / remote_* 命令 / viewer 窗口）
  src/remote_host.rs     被控端会话管理与无界面宿主（--remote-host）
  src/remote_service.rs  远程协助开机服务 WorkbenchRemote（--remote-service / 安装卸载 / GUI 交接）
  src/native.rs          原生控制端的应用壳一侧（SessionManager 接 ppdesk-viewer、native_* 命令）
  src/viewer_drop.rs     控制端窗口非客户区（标题栏）拖入文件的 Windows 兜底（WM_DROPFILES）
  crates/ppdesk-*        远程协助的八个上游 crate（认证 / 信令 / 媒体 / 输入 / RTC / 被控会话 / 核心 / 原生控制端）
  vendor/                webrtc-rs 0.21.2 上游补丁 crate（rtc / rtc-sctp / webrtc）
  src/design.rs          设计规范落盘 —— 注解见 modules/styles.md
  src/skills.rs          技能库 —— 注解见 modules/skills.md
  src/kb.rs              知识库 —— 注解见 modules/kb.md
  src/ai.rs              AI 助手宿主侧 —— 注解见 modules/ai.md
  src/pi_skills.rs       Pi 的技能 —— 注解见 modules/ai.md
  src/video.rs           视频文件夹扫描与 allow —— 注解见 modules/video.md
  src/video_window.rs    独立视频窗口与两条事件通道 —— 注解见 modules/video.md
  src/screen.rs          Win32 抓屏（BitBlt）与光标位置 —— 注解见 modules/screenshot.md
  src/ocr.rs             截图取字：Windows.Media.Ocr 本机识别（放大两遍、按词给框）—— 注解见 modules/screenshot.md
  src/wechat_ocr.rs      微信 OCR 引擎（优先）：mmmojo + wxocr.dll，失败回退 ocr.rs —— 注解见 modules/screenshot.md
  src/capture.rs         截图会话与遮罩窗口 —— 注解见 modules/screenshot.md
  src/clipboard.rs       往系统剪贴板放图（CF_DIBV5 / CF_DIB / PNG）—— 注解见 modules/screenshot.md
  src/asr.rs             腾讯云实时语音识别：签名 / WSS 会话 / 热键切换 / 事件回传 —— 注解见 modules/asr.md
  src/asr_audio.rs       waveIn 麦克风采集（16k/16bit/mono）—— 注解见 modules/asr.md
  src/asr_focus.rs       录音前的编辑框焦点判定（UIA）与 Enter 结束的 WH_KEYBOARD_LL 钩子 —— 注解见 modules/asr.md
  src/asr_typing.rs      增量文本 SendInput 打到当前输入框 —— 注解见 modules/asr.md
  src/asr_indicator.rs   语音指示窗（预建/居中/显隐）—— 注解见 modules/asr.md
  src/pin.rs             钉图窗口与记账 —— 注解见 modules/screenshot.md
  src/ball.rs            网速球窗口、三档形态（收起 / 展开 / 悬停排行卡片）与贴边判定 —— 注解见 modules/float-ball.md
  src/ble_battery.rs     蓝牙设备电量（标准 BLE Battery Service，WinRT 只读，供托盘）—— 注解见 modules/ble-battery.md
  src/net.rs             网卡累计字节与链路速率（GetIfTable2，64 位计数器）—— 注解见 modules/float-ball.md
  src/net_proc.rs        按进程的网络字节：ETW 内核网络事件 → PID 聚合（要求管理员）—— 注解见 modules/float-ball.md
  src/oauth.rs           账号登录 —— 注解见 modules/sync-and-auth.md
  src/http.rs            WinHTTP 极简 HTTP 客户端 —— 注解见 modules/ipc-and-state.md
  src/weather.rs         实时天气宿主侧 —— 注解见 modules/home.md
  src/ai_news.rs         AI 热点：源白名单、ETag 条件请求与缓存落盘 —— 注解见 modules/home.md
  src/update.rs          应用内更新：检查 / 下载安装 / 进度事件（tauri-plugin-updater）—— 注解见 modules/update.md
  src/mail.rs            邮箱（IMAP/SMTP 传输）—— 注解见 modules/mail.md
  src/mail_watch.rs      邮件后台监视（按设置周期的新邮件检查 + 系统通知）—— 注解见 modules/mail.md
  src/zentao.rs          禅道：运行期配置（设置 + 凭据管理器）、后台检查用的 API 认证与会话、
                         只读单页请求、可见产品清单，以及用系统浏览器打开站点
                         —— 注解见 modules/zentao.md
  src/notify.rs          Windows toast 的手写 WinRT FFI —— 注解见 modules/mail.md
  src/credentials.rs     Windows 凭据管理器读写（access_token、邮箱授权码、禅道密码、AI 服务 Key 与保险库密钥落在这里，不落 JSON）—— 注解见 modules/ipc-and-state.md
  src/vault.rs           密码保险库宿主侧 —— 注解见 modules/vault.md
  src/encoding.rs        base64 / SHA-256 / UTF-16 —— 注解见 modules/ipc-and-state.md
  src/etf.rs             ETF 资金流：三个行情主机的白名单与拉取、缓存落盘 —— 注解见 modules/etf.md
  src/icon.rs            程序图标抽取 —— 注解见 modules/quick-launch.md
  src/imaging.rs         图片解码校验与缩略（背景图核文件头、壁纸缩略图）—— 注解见 modules/ipc-and-state.md
  oauth.example.json     OAuth 应用凭据与语音识别密钥模板（真实凭据放 oauth.local.json，不入库）
  build.rs               构建期注入 oauth.local.json、release 档挂 app.manifest
  tauri.conf.json        窗口、打包、资源映射
  clippy.toml            允许测试代码裸 unwrap（生产代码仍 deny）
  contract-value-allow.txt / testdata/ / gen/   契约生成的白名单、测试夹具与生成物
  app.manifest           应用清单：requireAdministrator（程序排行要管理员采 ETW）—— 注解见 modules/float-ball.md
  nsis-hooks.nsh         安装 / 卸载钩子：覆盖安装前停 WorkbenchRemote 服务（装完拉起）、卸载前停删服务并删开机自启登录任务与旧 Run 项；
                         另注册 / 删除资源管理器「发送到远程」右键菜单（HKLM\Software\Classes\*\shell\WorkbenchSendRemote，--send-remote）—— 注解见 modules/float-ball.md、remote-desk.md
  capabilities/          能力白名单

  src/renderer/           十二个 HTML 入口：index.html（主界面）、capture.html（截图遮罩）、
                         pin.html（钉图）、ball.html（网速球）、video.html（独立视频窗口）、
                         markdown.html（资源管理器「打开方式」的独立 Markdown 编辑窗口）、
                         pdf-export.html（旧 PDF 静默导出的空白入口，已无运行期引用）、asr.html（语音识别指示窗）、
                         quick-panel.html（快捷面板）、remote-viewer.html（远程协助控制端窗口）、
                         search.html（文件搜索窗）。
                         除主界面外都是独立窗口 / 独立入口、各自的 JS 上下文，只装适配层、不装 store
                         （见 modules/screenshot.md、modules/float-ball.md、modules/video.md、
                         modules/notes.md、modules/asr.md、modules/remote-desk.md、
                         modules/quick-panel.md、modules/file-search.md）
  src/renderer/src/       Vue 应用（组件 / Pinia store / 设计令牌）；各独立入口源码在
                         asr/ ball/ capture/ markdown-window/ pin/ quick-panel/ remote-viewer/
                         search/ video-window/
  workbench/             window.workbench 的适配层（原 preload + 主进程逻辑的替代品）：
                         底座五件（bridge / events / state / session / scanner）的注解见
                         modules/ipc-and-state.md，各模块适配文件的注解
                         见各模块的「涉及文件」
  components/            公共与页面组件（各页组件的分工写在 modules/<模块>.md 的「涉及文件」，
                            跨页共用的几个底座：AppDialog / EmptyState / MarkdownView / PanelLoading / ProjectTag）
  composables/           跨组件复用的交互骨架（use-pointer-drag：拖拽的起手 / 收手 / Esc 取消 /
                         解绑；use-floating-dismiss：浮层的收起；use-video-stage：画中画
                         传送宿主的注册；use-wall-clock：每秒时钟与「今天 00:00」的模块级单例；
                         use-draft-field：设置 / 抽屉的草稿字段；use-token-usage：首页用量卡片的
                         快照 → 实读顺序、60 秒轮询与手动同步。拖拽与浮层那几个带单测）
  notify.ts              非组件代码「说一句话 / 问一句」的唯一出口（可被测试顶替）
  stores/                跨组件状态，按领域分文件：nav.ts（当前页与首页布局编辑态）与
                         settings.ts（设置本体与装配；主题内核 / 首页布局 / 别台机器的外观分别由
                         settings-theme.ts / settings-layout.ts / settings-sync.ts 提供，背景在
                         settings-background.ts）是壳层，见上面的「导航与页面」「系统集成」；
                         ai.ts 是 AI 助手的编排层，运行态 / 配置 / 运行时 / 服务四个叶子分别住在
                         ai-run-state.ts / ai-config.ts / ai-runtime.ts / ai-providers.ts；
                         work-log.ts 是「工作页写、首页今日完成读」的同一份日志。
                         其余各 store 的注解见 modules/<模块>.md 的「涉及文件」
  types/                 应用级契约：api/（按域的 *Channel，index.ts 只把它们的并集立成
                         WorkbenchApi）、settings.ts（AppSettings 与 DEFAULT_SETTINGS）、
                         index.ts（其余形状 + 各域包的 re-export 桶）、
                         contract.generated.ts（Rust `// @contract` 结构 → TS，`pnpm run contract:gen`
                         生成、`contract:check` 拦漂移），`@/types` 照旧一站式取类型
  persisted-data.ts      数据文件的收敛编排 + theme.json ↔ 数据文件的分流桥接

apps/desk-web/           远程协助网页控制端（C 方案最小版）：复用桌面渲染层的 viewer.js，浏览器内
                         WebSocket 信令 + WebCrypto SPAKE2 + 原生 RTCPeerConnection；含
                         android/ WebView 壳、入口 / 会话页、连接历史、固定密码与触屏输入 —— 注解见 modules/desk-web.md

packages/                按域拆出的 21 个 @workbench/* 包（TS 源码直出、各自带 vitest；
                         包之间与应用都只按包名走各自的 index.ts 桶导入）：
  core/                  平台原语：Result 与 ok/fail、base64 与 delay、端口与项目路径、dev-port、扫描
                         （scanner，fs 注入）、命令与快捷启动的收敛、图标缓存、残留进程判定、
                         项目标识色的分配、项目排序的取值、markdown 渲染、text-diff
  notes/                 笔记的文件名与目录树口径、图片的命名与访问地址拼接、编辑器快捷键
                         （editor-hotkeys）、导出 HTML（export-html）、导出版面纸张（page-size）
  video/                 MP4 过滤 / 目录树口径 / 倍速档位与时间、时长显示、播放顺序（flattenVideoNodes）
  appearance/            外观口径与默认外观的唯一来源、主题、views、工作区背景与壁纸、
                         同步仓库里的外观配置（sync-config）、悬浮小窗的位置 / 尺寸档位
                         （video-float）、
                         设计样式的 token 模型与键名中文标签规则、色系判定与筛选排序、
                         设计示例页面的颜色角色解析（design-demo）、设计规范与提示词的
                         生成（design-export）
  terminal/              ansi、log-ring、log-scroll、terminal-key
  kb/                    知识库的布局常量（raw/ + data/ 两层 + 清单 raw/kb.json）/
                         入库状态口径（source 配对 + 内容指纹比较，旧条目回落 mtime；
                         kb.ts）、清洗提示词（kb-clean.ts）、知识库名与清单的解析收敛、
                         名称核对与失联分组（kbSourceNameHint / kbDanglingGroups，
                         见 modules/kb.md）
  skills/                技能的 frontmatter 解析与路径口径、项目副本与库的差异判定
                         （compareSkillCopy，见 modules/skills.md）
  ai/                    AI 服务与模型清单的形状 / 收敛、厂商预设表、按模型名认上下文、
                         内置模型目录（ai-builtin-models.generated.ts，由 vendor-pi 生成）、
                         AI 热点的 RSS 解析与缓存策略（ai-news.ts）、AI 预览产物解析（ai-preview.ts）、
                         Pi 技能的根与开关口径（pi-skills.ts）
  usage/                 Token 用量口径（token-usage.ts）、三个 IDE 日志源（codebuddy / dsh / workbuddy-log）、
                         网关流水（gateway-usage.ts / gateway-range.ts）、模型目录与积分换算
                         （model-catalog.ts / growth-credits.ts / credit-expiry.ts）
  work-log/              工作日志的时间轴、从 git 提交生成（git-import.ts）、跨设备合并
                         （work-log-sync.ts）、Markdown 导出（work-log-md.ts）与设备清单（work-log-devices.ts）
  git/                   Git 页的回包收敛、统一 diff 行模型、最近打开清单与类型（见 modules/git-client.md）
  vault/                 密码保险库的条目模型 / 信封 / 合并 / 加解密
  auth/ 、 weather/       账号资料的收敛；实时天气的 WMO 码表与两条接口回包的解析
  mail/                   邮箱账户配置的收敛、通讯录的收敛（contacts.ts）与跨机同步（contacts-sync.ts）、
                          RFC 2047 编解码、发信报文构建（mime.ts）、
                          收信解析与沙箱正文（parse.ts，postal-mime 包装）、广告邮件识别（bulk.ts）
  capture/               截图与钉图的纯逻辑：选区几何与八个把手、标注模型与命中判定、撤销栈、
                          放大镜取样、三层坐标换算、钉图缩放与透明度、截图文件名、工具条摆位与取字
                          结果摆位（toolbar.ts / ocr.ts / palette.ts / settings.ts），以及那两个
                          窗口与后端来回的线格式（wire.ts）
  zentao/                禅道的分页校验、跨产品 Bug 汇总 / 去重 / 排序、新增判定与检查周期收敛
                         （列表已不在界面上显示，这一包只服务后台检查与通知）
  net-meter/             网速球的纯逻辑：累计字节 → 速率的换算与采样间隔的两条界、指数滑动平均、
                          单位进位（B/K/M/G，进位在取整之后复查一遍）、
                          表盘量程的自动换挡（1M / 2M / 4M / 8M…，换挡点是量程的一半）、
                          刻度环表盘的几何与尺寸常量（与 ball.rs 必须一致的那几个）、
                          按程序合并 / 算速率 / 取前几行（process.ts），以及 IPC 契约（wire.ts）
  etf/                   ETF 资金流的纯逻辑：23 只宽基名单、沪深交易所 / 天天基金三个源的
                          解析、增量缓存的收敛与合并（含跨机 `mergeEtfCacheInto`）、五年回填规划、
                          净买卖计算（含折算置零）与窗口聚合（见 modules/etf.md）
  environment/           环境页的纯逻辑：MySQL / Redis 启动与停止命令构造、运行时长 / 连接数展示
                          （见 modules/environment.md）

apps/desktop/scripts/    make-icons.mjs（程序化生成应用图标与托盘图标）、
                         vendor-pi.mjs（Pi 随包内置与瘦身）、
                         gen-rust-contract.mjs（Rust `// @contract` → TS 契约生成 / 校验）、
                         sync-vditor-assets.mjs（Vditor 静态资源随包 —— 注解见 modules/notes.md）、
                         sync-pdfjs-assets.mjs（pdf.js 的 cmaps / 字体 / wasm 随包）、
                         pi-web-search/（随包内置的网页搜索 / 抓取扩展源码）
.github/workflows/       ci.yml（push / PR：lint + contract:check + typecheck + test + Rust clippy/test）、
                         release.yml（打 vX.Y.Z 的 tag → 过闸 typecheck + 测试 → 打 Windows x64 的
                         NSIS 包 → 建 Release 并挂上安装包；版本字段与 CHANGELOG 对不上就停；
                         配了 SignPath 那几项就把安装包送签、发签名后的包，没配则照旧发未签名的包；
                         随后 minisign 签名并生成 latest.json 供应用内更新 ——
                         配置清单与申请步骤见该文件头部注释）
scripts/                 bump-version.mjs（发版前把版本写进那几处、把 CHANGELOG 的「未发布」升成
                         正式版本节；--check 只对账、--notes 抽 Release 正文，流水线里跑的就是它）、
                         verify.mjs（前端验证链编排：contract:check + lint + typecheck + build:renderer 并行，再跑 test）
CHANGELOG.md             一个版本一节（新特性 / 修复 / 调整），Release 的正文取的就是这一节
```
