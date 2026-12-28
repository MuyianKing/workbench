# 项目

## 约束

关键落点：`packages/core/src/project-color.ts`（标识色的分配与收敛，唯一真源）、`stores/projects.ts`（项目、分组、筛选
排序、启动编排）、`stores/environment.ts`（包管理器 / nvm / nrm / 数据目录）、Rust 侧 `nvm.rs` / `nrm.rs` / `proc.rs`
（残留清理的进程判据）、`system.rs`（`open_in_vscode`）。
跨模块通用事实见 [features-and-architecture.md](../features-and-architecture.md)，红线见 [AGENTS.md](../../AGENTS.md)。

- **项目标识色只认 `project-color.ts` 一处**：预设色存名字不存色值，自定义色 `#rrggbb` 一律经 `sanitizeProjectColor()`
  收敛；颜色怎么分配别在界面自己另拍一个。
- **项目标签统一走 `ProjectTag.vue`**（`el-tag` + `effect="dark"`），别自绘浅底同色字标签；调用方只负责限宽与
  `.el-tag__content` 的 `overflow: hidden`。
- **排序结果稳定**：按「最近使用」排序时，点启动不会让卡片跳到第一位；**排序方式本身被记住**（数据文件里的行为偏好），
  **分组筛选刻意不记**（临时的镜片）。
- **项目类型只按目录里的清单判定**（`packages/core/src/project-type.ts`）：`package.json` → Node，
  `pom.xml` / `build.gradle(.kts)` → Java，其余 → 其他；老数据缺 `projectType` 时用 `projectTypeOf` 按 `hasPackageJson`
  兜底，不强制改写。Java 的启动 / 打包是**整行命令**，一律挂成 `scripts.custom` 再以 `@custom:<i>` 引用执行，
  不另开一条执行通道；类型标签用中性灰，不占运行状态与项目标识色的颜色语义。
- **监听端口：自动识别为主，允许手动兜底**：启动后从日志认出的实际端口写回 `Project.port`，停止时清空（应用直接退出、
  服务还在跑时保留到下次启动）；用户可在详情抽屉里填 `Project.portOverride`（留空 = 自动），日志识别不到时（如非 Spring Boot 的
  Java 服务或非常规日志格式）就用它打开浏览器、检测运行状态与启动前查占用。**自动维护只动 `port`，不清手动值**；两者都在时
  运行态的实际端口优先展示，检测 / 查占用优先用手动值。占用检查与外部探测都只认这个「生效端口」，别在添加弹窗里再开
  第二个输入口。
  更新安装只杀应用本身、dev server 会活下来，下次启动**按这个端口把它接着认成「外部运行中」**（见下面「残留清理」）。
  **探测失败不能清端口**：`checkPort` 超时 / 通道出错时端口状态是未知的，`detect()` 只在确认空闲（`known && !running`）
  时清空。一次超时就把端口抹掉，下次启动的残留清理会把还在跑的 dev server 当残留 `killTree`（端口没了 = 无法接管）；
  失败原因写进 error.log（`[端口探测]`），同一端口 60 秒只记一条。
- **活跃度计数在适配层**（`workbench/session.ts` 的 `run()` 在 `spawn_session` 成功那一刻调 `activity.recordActivity('run')`，
  底层落盘在 `workbench/state.ts`；只对启动 / 打包计一次，spawn 失败不计数），不在 Rust
  侧 —— 迁 Tauri 时漏过一次，症状是贡献图不再变深。它只是首页那张图的**来源之一**（另有工作日志 / 新建笔记 / AI 助手跑
  一轮 / 知识库整理，见 [home.md](home.md)），写账与广播成对走
  [workbench/activity.ts](../../apps/desktop/src/renderer/src/workbench/activity.ts)。
- **「VS Code 打开」走 `vscode://` 协议**（`system.rs`），不去找 `Code.exe` 的安装路径；
  **不要照着再引别的编辑器**（VS Code 是唯一那个可选外部程序）。发布版带 `requireAdministrator`，
  从提权进程直接 `ShellExecuteW` 打开 `vscode://` 会拉起提权 VS Code，连不上用户已有普通窗口的 IPC 管道
  （弹「Another instance of Code is already running as administrator.」）；因此优先借桌面 shell
  （`GetShellWindow` → `explorer.exe`）的中等完整性令牌，用 `CreateProcessWithTokenW` 起 Explorer 打开协议 URL，
  拿不到令牌时回退 `ShellExecuteW` 并按错误码给提示。
- **项目仓库平时只读，唯一的写入口是项目卡「⋯」里的 git pull**：用户点它才在项目目录里直启
  `git pull --ff-only`（`project_git.rs` 的 `pull`），只快进，不合并 / 不 rebase / 不 autostash —— 分叉、工作区不干净、
  不是仓库都收敛成一句提示交给用户处理。凭据只用系统 git 已存的那一套，**不注入同步仓库的账号 token**；
  不碰远端配置、不做定时 / 后台拉取。
- **残留清理宁可漏掉几个，也不能杀错进程**：先核记录里的 `ownerPid`，再按进程创建时间 + 存活判据（`OpenProcess` +
  `GetProcessTimes` + `GetExitCodeProcess`）认进程；老记录缺字段一律跳过。
- **更新 / 强杀后的开发服务不清**：`kind === 'start'` 且项目端口还在监听就保留进程（交给端口探测认成「外部运行中」），
  打包 / 安装 / 命令类残留才清；老记录缺 `kind` 按可接管处理（接管只是不动进程，弄错只留个残留）。**启动时的端口探测
  必须排在残留处理之后** —— 并行时探测可能先看到残留还在监听、随后又被清理杀掉，卡片会一直挂着「运行中」。
- **归属设备随项目只存本机、不跨设备同步**：`Project.deviceIds`（设备 id 列表）在详情抽屉「基本信息」里维护，
  供工作页「从提交生成」按设备预选项目；设备 id 与清单都取工作日志那套口径（`workLogDevices` / `workLogDeviceLabel`），
  **别在路由之外另起一套设备身份**。写入前经 `sanitizeDeviceIds` 收敛（去空 / 去重），空数组表示不绑定。
  数据层只按 id 记归属，不存设备名 —— 名字跟着同步分片走，与工作页切换器同一份。
- **nvm 按项目启动只前置 PATH**，不动全局软链、不需要管理员权限；**全局软链只由系统状态卡片的显式切换动作改**
  （重建 NVM_SYMLINK junction，需管理员、影响所有新开的 Node 进程，debug 态回明确提示）。
  **nrm 的镜像清单一律解析 `nrm ls` 输出**（不写死在代码里），镜像名先进合法性检查再交给 shell。

## 实现

### 项目管理

- **项目页**：整页铺开项目卡网格（1440 宽下一行 4 张），顶部一条工具带是分组筛选标签 + 分组管理 + 排序；原先它在首页的顶部带
  与中间那张卡片里，独立成页后不再受栏宽限制。工具带的左右留白由外壳给（`--card-gap`，见 global.css 的 `.filter` 一节）——
  与下面第一张卡片的左缘、最后一张卡片的右缘同一条竖线，工具带贴死窗口边就是漏了这一段。
- 选目录即自动读取 `package.json`：识别框架、版本、全部 scripts、锁文件与产物目录。
- **Java 后端（Maven / Gradle）也会自动识别**：根目录有 `pom.xml` → Maven，`build.gradle(.kts)` / `settings.gradle(.kts)`
  → Gradle；类型记为 `java`，框架按是否含 `spring-boot` 记为 `Spring Boot`，否则 `Maven` / `Gradle`。从 pom 读
  `<name>` / `<version>` / `<description>`（先剥掉 `<parent>`、`<dependencies>`、`<build>` 等嵌套块，避免读到父 POM 或
  依赖的版本），从 Gradle 读 `rootProject.name` / `version` / `description`；`<modules>` 或 `settings.gradle` 的
  `include` 视为多模块。还会读 `src/main/resources/` 下的 `application.yml` / `.yaml` / `.properties`
  里的 `server.port`（Maven 读根目录与 `<modules>` 各模块；Gradle 目前只看根目录），作为这个项目的**期望端口**（记进 `Project.portOverride`，日志识别不到时用它打开浏览器 /
  检测运行状态 / 启动前查占用）。
- **后端命令自动填入**：构建优先项目自带包装器（`mvnw.cmd` / `gradlew.bat`），没有才退回系统 `mvn` / `gradle`
  （需在 PATH）。打包 = `mvn clean package -DskipTests` / `gradlew.bat build -x test`；启动优先根目录的启动脚本
  （`*.bat` / `*.cmd` / `*.ps1` / `*.sh` / `*.jar` / `*.exe` 且名字以 `start` / `run` / `boot` / `serve` / `dev` 开头，
  `start*` 最优先，排除 `mvnw.cmd` / `gradlew.bat`），如 RuoYi 的 `start-ruoyi.bat` 会被选中、交互式的 `ry.bat` 不会；
  没有启动脚本时，只有单模块 Spring Boot 才退回 `spring-boot:run` / `bootRun`，多模块不猜。加入项目时这些命令挂成
  自定义命令（`启动` / `打包`），`scripts.serve` / `build` 存 `@custom:<i>`。产物目录：Maven 根 `target` 或第一个
  非空 `<module>/target`，Gradle `build/libs` / `build`。
- **「启动命令」可以直接浏览选脚本**：抽屉里点「浏览」从项目根挑一个文件，按扩展名自动选执行方式
  （`packages/core/src/script-command.ts`）：`.bat` / `.cmd` / `.exe` 直接执行，`.ps1` 走
  `powershell -NoProfile -ExecutionPolicy Bypass -File`，`.jar` 走 `java -jar`，`.sh` 走 `bash`；路径含空格自动加引号。
  选中的脚本挂成自定义命令并设为启动命令，项目内的文件记相对路径、项目外记绝对路径；同一条命令重复选会复用已有条目。
  脚本内部需要键盘输入的（`set /p` 菜单类）不适合一键启动，请改写成非交互脚本。
- **没有 `package.json`、也没有 Java 清单的目录（如 Rust / Tauri，只有 `Cargo.toml`）也能加入**：扫描器用
  `missingPackageJson` 标记（与「package.json 解析失败」的 `parseError` 一样只是「没有可自动识别的 Node 脚本」，
  不影响能否加入）。这类项目在详情抽屉里挂自定义命令即可启动 / 打包。客观记一个 `hasPackageJson` 供「安装依赖」
  按钮判断（没有就没有可装的东西）；不作为项目分类展示。目录不存在仍是普通失败。
- **类型标签与筛选**：项目卡标题旁有一枚中性类型标签（Node / Java / 其他）；筛选栏「类型」下拉可按类型过滤，
  与分组筛选同时生效，且和分组筛选一样是内存态、不落盘。老数据按 `hasPackageJson` 兜底归类。
- **存量项目升级**：打开详情抽屉时扫描器会重新跑一次，把类型 / 框架 / 描述写回；Java 项目若还没有任何启动、打包或
  自定义命令，就补上识别到的命令（**只填空，不覆盖**用户已配的），所以以前按「无 package.json 项目」加进来的 RuoYi
  打开一次抽屉后就能一键启动。
- 按命名约定预分类启动命令（`serve` > `dev` > `start` > 变体）与打包命令（`build` 及变体），可在界面上改。
- 包管理器按锁文件判定（`pnpm` > `yarn` > `npm`），可手动覆盖；未安装时执行前拦截并说明原因。
- 分组：新建 / 双击改名 / 删除；在**项目页的筛选栏**或「分组管理」弹窗里**拖动分组标签调整顺序**；把卡片拖到分组标签即完成
  归类（两者必须同页面，拖放才成立）；「未分组」标签只在真有未归类项目时出现；按分组过滤、三种排序。
- **排序结果稳定**的实现细节：按「最近使用」排序时点启动不会让卡片跳到第一位（运行过就被记录，但要等主动切换排序方式、
  增删项目或重启应用时才重排）。**排序方式本身会被记住**（见[设置那一节](../features-and-architecture.md)的「上次看的那一档
  会被记住」）；分组筛选刻意不记 —— 它是临时的镜片。
- **在首页展示**（`Project.home`）：首页那张项目卡只画勾了这一项的项目，缺省与老数据都不展示 —— 首页是挑出来的一份名单
  （全量在项目页）。三个入口：添加项目时勾「在首页展示」、项目卡「⋯」菜单里一项跟着状态翻的「在首页展示 / 从首页移除」、
  详情抽屉「基本信息」里的开关。名单顺序跟着项目页的展示顺序走。
- **项目标识色**：抽屉「基本信息」里选一个颜色 —— 预设是 Element Plus 那五个主题色（主题色 / 成功 / 警告 / 危险 / 信息），
  也可以选「自定义」用取色器挑任意颜色。项目卡上那个小圆点与工作日志里的项目标签都取它。**新加项目自动取一个「当前用得
  最少」的主题色**，所以前五个项目两两不同；老数据（没有这个字段）启动时按同一条规则补一次并落盘。预设存的是**主题色名**
  而不是色值 —— 明暗切换与自定义主题色都会跟着走；自定义色存 `#rrggbb`，跟着数据走、不随主题变。
- **归属设备**（`Project.deviceIds`）：抽屉「基本信息」里多选，选项与工作页切换器、从提交生成弹窗同一份设备清单
  （本机 + 同步拉到的）。一台项目可绑多台；留空 = 不绑定（通用项目）。**只存本机项目列表、不跨设备同步**，
  所以在 A 机器绑的要到 B 机器各绑一次；生成日志读的也是各自本机仓库。它决定「从提交生成」的下拉范围：绑定给当前设备的 + 未绑定的通用项目
  才列出，绑定给别处的项目隐藏（见 [work-log.md](work-log.md)），不改工作页的项目显示，也不新增网络出口。
- 目录被移动或删除时卡片标记「路径无效」并屏蔽操作，支持「重新定位」。
- 项目卡的「⋯」里有**VS Code 打开**：走 `vscode://file/<路径>/` 协议，不去猜 `Code.exe` 装在哪 —— 只有协议处理器是
  「这台机器现在用哪个 VS Code」的可靠答案。路径按 URL 规则转义、结尾 `/` 表示目录；发布版以管理员运行，借桌面 shell 的
  中等完整性令牌起 Explorer 打开协议，避免 VS Code 提权实例与已有普通窗口冲突；没装时按 ShellExecute 错误码给一句
  明确提示，而不是点了没反应。
- 同一份菜单里还有 **git pull**：在项目目录里跑一次 `git pull --ff-only`，拉到新提交与「已经是最新版本」各给一条提示，
  失败原样带回 git 的话（分叉 / 未提交改动 / 没连上游）。拉取期间卡片上那颗「⋯」按钮转圈、菜单项禁用，
  避免重复触发；路径无效的项目不画这一项。它是项目仓库唯一会写的动作，**不会替用户合并、开 rebase 或 stash**。
- 列表与设置写在数据目录下（安装版 `%APPDATA%/Workbench/data/`，开发版 `%APPDATA%/Workbench-dev/data/`；位置固定，没有
  「换目录」这一说）。
- **项目卡走 [BaseCard.vue](../../apps/desktop/src/renderer/src/components/BaseCard.vue)**：外壳（毛玻璃、底色跟
  「卡片不透明度」走、描边、圆角、投影、左侧状态灯带）由 BaseCard 统一提供，项目卡只给自己的布局覆盖
  （行间距 9px 定高 155px、`min-height: var(--h-project-card)`）。tone 取 `statusMeta` 的 `idle/run/ok/fail`，
  路径无效时是 `fail`。毛磨砂配方与「哪些面吃这一套」的清单在
  [features-and-architecture.md](../features-and-architecture.md) 的「浮在壁纸上的面一律是毛玻璃」一条，不透明度调到
  100% 时磨砂自然失效（用户要的实底）。卡片因此是**层叠上下文** —— 卡里要放浮动面板（popover 那类）得 Teleport 到
  body 画，不然会被后画的卡片盖住（同 global.css 里顶栏那条坑）。左沿 `border-left-width: 0` 与 `padding-left`
  多留 4px 的理由已收进 BaseCard 的文件头注释，这里不再复述。
- **项目卡简化模式**：`ProjectCard` 接受 `simplified` prop（默认 `false`），`HomeProjectsPanel` 同名 prop 透传给自己那张项目网格；
  只由快捷面板在「简化模式」下传 `true`（见 [quick-panel.md](quick-panel.md)）。简化卡去掉类型标签、路径、
  包管理器 / Node 版本 / 端口元信息、重启、检测、安装与「⋯」菜单，状态改为小圆点 + 文字（不套胶囊），
  无分隔线，只留项目名 / 状态 / 耗时 / 打开浏览器与等宽的启动、打包两钮（去边框：启动主题色淡底、停止浅墨底、打包纯文字），
  网格固定一行两张；首页与项目页不传，行为不变。
- **「添加项目」幽灵卡与其他项目卡同一份面底**：项目卡网格末尾那张虚线卡（点开添加弹窗）用 `background-color: rgba(...,--card-alpha)` +
  `backdrop-filter: var(--glass-filter)` + `box-shadow: var(--shadow-card)`，和 `BaseCard` 一样吃「卡片不透明度」设置与磨砂投影，
  只把实线边框换成虚线作为「添加」的辨识。原先是 `background: transparent` 裸压壁纸、字色靠 `--ink` 扛，2026-12 用户反馈
  山纹壁纸透上来、整张卡发虚看不清才改成实底；二级提示行（「选择项目目录」）也不再用 `opacity: 0.7` 压灰，改取 `--ink-2`
  保证在实底上读得清。hover 只加强边框与投影，不动底色（与 `BaseCard` 的交互一致）。
- 一个项目都没有时，**项目页**换成欢迎页：一枚 [EmptyState](../../apps/desktop/src/renderer/src/components/EmptyState.vue)
  （「还没有项目」+ 添加项目按钮），别的什么都不放 —— 2026-11 用户定「不关心上手三步那些内容」，眉题 / 三步 / 水印已去掉。
  裸压画布、水平垂直都居中、白色（ink，不描边不垫底），与技能 / Git 的整页空态同一待遇。

### 一键操作

- 安装依赖 / 启动 / 打包 / 停止 / 重启；**启动、打包、安装各管各自的运行态与停止**（终端 store 按操作类别分项记，
  一个项目可以同时挂着几条会话）：项目卡与详情抽屉头部上哪一类在跑，那一颗按钮自己变成停止（启动那组还带重启）
  —— dev server 跑着时照样能点打包，打包中也能继续点启动；「停止打包」只停打包那一类会话，不误杀旁边的
  dev server，反过来也一样。外部探测到的服务挂在「启动」那一类上，按端口结束只走它自己的停止入口；「安装依赖」
  安装中点一下是停止安装。自定义命令在卡片「⋯」菜单与抽屉「命令配置」列表里同样是跑着的那一条自己变成停止
  （「停止 名称」），没跑时只要有任一类操作在跑就禁用运行。对外汇总的那份运行态（状态胶囊 / 色带 / 耗时 / 列表筛选 /
  筛选栏「运行中」计数）取忙碌分项里优先级最高的一项（启动 > 打包 > 安装 > 自定义 / 独立命令），都没在跑才取最后
  变化的那一项。
- 抽屉顶部那排主操作统一 `size="small"`：420 宽的抽屉里默认尺寸放不下四颗，打包那组的 split-button 箭头（浮动子项）会被
  挤到下一行。项目卡同样用 `flex-wrap: wrap` 让操作区整颗控件换行、绝不压窄；多条打包命令时的 split-button
  内部 `.el-button-group` 由 Element Plus 渲染成 `inline-block + float:left`，窄卡下会被压塌、让「打包」和下拉箭头上下叠开，
  所以 `.build-split` 里把它改成不收缩的 `inline-flex`、两颗按钮取消 `float`（`ProjectCard.vue`）。
  简化模式另有 `.el-dropdown .el-button { width: 100% }` 会把 split-button 的主按钮撑满、把箭头挤出被裁切的卡片外，
  因此简化模式下按钮组 `width: 100%` + 主按钮 `flex: 1 1 0`、箭头固定 24px 不收缩。
  点过箭头后焦点留在它上面，EP 的 2px `:focus-visible` 焦点环（`--el-color-primary-light-5`）会一直挂在按钮周围，
  与 `global.css` 里输入类控件的口径一致，在 `.build-split` 与简化模式下都去掉箭头的 `outline`。
  split-button 的两颗按钮各自吃 EP 的 `:hover`，移上去只亮半边、中间还夹着 caret 的 1px 分隔线，
  所以把 hover 挂到整个按钮组 / 下拉上让两颗一起响应，并隐藏 caret 的 `::before` 分隔线。
- 打包成功后自动打开产物目录（探测顺序：手动配置 > 构建配置 `outDir` > `dist` 等常见目录 > 项目根目录），可项目级关闭；
  输出目录除了手填也能直接**选目录**：选项目内的会落成相对写法（如 `dist`），项目挪位置也不失效，选到项目外才记绝对路径，
  填了输出目录时输入框下方显示拼好的实际路径（留空不显示）。
- **监听端口以自动识别为主，也可手动填**：启动日志里认出 `localhost:端口` 或 Spring Boot 的
  `Tomcat / Netty / Undertow / Jetty ... port(s): 端口` 就写回项目，卡片与详情抽屉显示的都是它；日志
  识别不到时（如 Java 服务的启动日志），可在抽屉「监听端口」里直接填一个期望端口（`portOverride`），打开浏览器 / 检测
  运行状态 / 启动前查占用都用它。点「停止」时自动端口连同运行态一起清空，**手动填的值保留**；应用直接关掉、服务还在跑时
  自动端口保留到下次启动 —— 启动时的全量探测靠它认出「在 Workbench 之外还跑着」的服务，探测到端口已经空了也清掉。
  启动前若还有端口（手动或自动），先查占用：被别的进程占着就提示占用者名称与 PID，可选择结束它后重试；首次启动（还没
  记下端口）不做占用检查，交给 Vite 这类工具自己换端口，日志里认出来再写回。
- **不代开浏览器，但给了手动入口**：项目跑着时，卡片**右上角**多一颗分享图标（状态胶囊右边），点它用系统默认浏览器打开
  `http://localhost:<端口>/`。**只在跑着、且端口已知时画** —— 端口先取运行态里那个（卡片上显示的同一个，来自启动日志认出
  的实际监听端口），没有才退回手动配置的 / 上次运行记下的，都没有就不画（端口被占时 Vite 这类会自己往上找一个，所以实际
  认出的那个更可信）。**项目跑起来时应用自己不会弹浏览器**，那一条交给项目脚本（如 Vite 的 `server.open`）；地址的拼法只有一处
  （`devServerUrl()`，`packages/core/src/dev-port.ts`），它解释了两件事：为什么写 `localhost` 而不是 `127.0.0.1`、为什么
  结尾那个 `/` 不能省。
- 自定义命令（名称 + 命令行）挂在项目上，卡片「⋯」菜单里一键运行。
- **启动 / 打包的下拉框也列自定义命令**：候选既有 package.json 的 scripts 名，也有 `scripts.custom` 里的条目，
  编码成 `@custom:<i>` 与脚本名存在同一个字段里（`packages/core/src/project-command.ts` 的 `customRef` /
  `customRefIndex` / `commandLabel`，`@` 不在脚本名正则里，不会撞名）。界面显示成「自定义：名称」，不暴露内部编码。
- **自定义命令按原始命令行执行，不以 node / npm / nvm / 包管理器为前提**：`session.ts` 解析到自定义引用就把
  那条 `command` 原样交给 `spawn_session`（cwd 仍是项目目录），不拼 `<pm> run`；作为 `scripts.serve` / `scripts.build`
  引用的 `@custom:<i>` 不前置 nvm 的 PATH，状态仍算
  start / build（状态灯、端口识别、活跃度、最近使用的语义不变）；**独立运行的自定义命令仍按 `project.nodeVersion` 前置对应
  nvm 的 PATH**（`ProjectEnvSection` 的口径）。普通脚本名分支照旧拼 `<pm> run <name>` 并过
  `isValidScriptName`。`guardProject(id, { commandOnly: true })` 对自定义命令跳过 nvm / 包管理器检查（那些是 Node 生态
  的前提，不该拦 cargo 这类命令）；「安装依赖」走严格守卫，按钮按 `hasPackageJson` 判断有无可装的东西。
  **Java 后端自动识别出的 `启动` / `打包` 走的也是这条通道**（`mvnw.cmd` / `gradlew.bat` / `start-*.bat` 等整行原文），
  因此同样不以 Node 为前提。
- 状态机与指示灯：灰=空闲、黄=运行/安装/打包中、绿=命令正常退出（只有打包才显示成「打包成功」，其余按「已结束」）、
  红=失败。**启动命令正常退出后会按生效端口复核**：端口在监听就接管成「运行中（外部）」（`start javaw` 这类起完
  服务自己退出的脚本，如 RuoYi 的 `ry.bat`），约 15 秒内一直空闲才落成「启动失败」；没有端口线索或探测失败时仍按
  「已结束」处理（见 `stores/projects.ts` 的 `verifyStartResult`）。
- 用户点一次「启动」或「打包」记一次活跃度（按下的当天），首页贡献图里那一格就有这一笔；安装依赖、自定义命令、停止与启动
  失败都不算 —— 计数落在适配层 `recordActivity('run')`，**不在 Rust 侧**（Electron 迁 Tauri 时漏过一次，症状是贡献图的
  格子不再变深）。

### Node 版本与残留清理

- 读取 `package.json` 的 `engines.node` 或 `.nvmrc`，与系统 node 比对，不满足时提示（不阻断）。
- 检测 nvm-windows 已安装的版本，可为单个项目指定 Node 版本：执行时把该版本目录前置到子进程的 `PATH`，不动全局软链、
  不需要管理员权限，多个项目可以同时跑不同版本。两者互不影响：全局软链只由首页系统状态卡片的 nvm 下拉改，
  项目级前置 PATH 不碰它。
- 应用被强杀 / 更新安装时被杀后，下次启动先处理上次留下的子进程：先核对记录里的 `ownerPid`（宿主还活着就一律不动），再按
  **进程创建时间 + 存活判据**（`OpenProcess` + `GetProcessTimes` + `GetExitCodeProcess`）认进程 —— 只判进程存在会把 PID 被复用
  的情况误当成「有主」而永远保留，而**已退出但进程对象尚未回收时创建时间依然可查**，得比对退出码才知道它已经死了；这两个坑
  都记在 `proc.rs` 的注释里。老记录缺这些字段时一律跳过，清理残留宁可漏掉几个，也不能杀错进程。
- **开发服务的残留不清，交给端口探测接管**：记录里 `kind === 'start'`、且项目记着的端口还在监听，就保留进程、丢掉记录 ——
  界面按端口把它认成「外部运行中」（可见、可停止、可重启），更新完项目不会莫名其妙被停掉。打包 / 安装 / 自定义命令 / 命令卡片
  那几类，以及端口已经空了的开发服务，照旧按进程树清掉。老记录没有类别字段时按可接管处理：接管只是「不动进程」，弄错也只留
  一个残留，比升级后的第一次启动把它误杀更符合预期。端口检查与「外部运行中」同一条通道（一次 TCP 连接）。
- **启动编排有先后**：残留处理跑完才做端口探测（`stores/projects.ts` 的 `init`）。两者并行时，探测可能先看到残留还在监听、
  随后清理又把它杀掉，状态就再也没人收回来 —— 症状是更新重启后卡片一直挂着「运行中」，点停止报「端口上没找到监听进程」。
  「外部运行中」只是探测出来的快照，窗口重新获得焦点时再复认一遍（自己起的会话有退出事件，不重探）。
- **清理决策写 error.log**（`[残留清理]`）：只有接管 / 结束 / 跳过这几类会写 note（有主且保留的不写）；接管那条带 PID、端口与命令，
  结束那条还带类别与当时的监听判定（「未记录」/「未在听」）。排查「在跑的项目被关」时，据此能还原是端口记录先丢了，还是端口探测误判成没在听。
- 清理有一处已知局限：会话记的是 `cmd /C` **包装进程**的 PID，应用被强杀时 cmd 往往先于真正的 dev server 退出，后代无法
  定位 —— 这类孤儿清不掉。彻底解决要给每个会话建 Job Object（与退出确认里「直接退出（保留进程）」的语义冲突，需先定取舍）。
  **「直接退出（保留进程）」保留的 dev server 下次启动也按上面那条接管**：进程继续跑，卡片显示「运行中（外部）」。

### nvm 全局版本切换

- 系统状态卡片的 nvm 行是个下拉：列出 `NvmStatus.versions`（已装版本，Rust 按版本号降序），当前项高亮，点一个就全局切过去。
  切完重新探测 nvm 状态并刷新包管理器探测结果落回界面（界面只有 nvm 行，不单列 node 行），toast 如实提示「新开终端生效」。
- **切换不走 nvm.exe**（GUI 直调会撞 GetConsoleMode，且 `nvm use` 要管理员）：Rust `nvm.rs::use_version` 自己用 `cmd /C`
  的 `mklink /J` 删旧链、重建 NVM_SYMLINK 指向 `vX.Y.Z` 的 junction，整条命令带 `CREATE_NO_WINDOW` 不闪窗。
  版本参数经 `safe_version` 白名单（纯数字与点）+ `match_installed_version` 双重校验，链接路径解析到 nvm 根目录内时拒绝操作。
- **cmd 输出解码**：命令以 `chcp 65001` 让输出走 UTF-8；chcp 生效前那几行仍是 GBK。解码先严格试 UTF-8，失败再显式按
  **CP936（不是 CP_ACP）**经 `MultiByteToWideChar` 解 —— 本机系统区域是 UTF-8，用 CP_ACP(0) 会把 GBK 字节二次编码成
  「鎷掔粷璁块棶」这种乱码（截图里 diamond 问号则是 `from_utf8_lossy` 的结果）。
  `rmdir` 的失败不吞（`2>nul` 会把它变成 mklink 的「文件已存在」，误导排查）。
- **命令行必须用 `raw_arg` 传**：`Command::args(["/C", script])` 在 Windows 上会给整个 script 套外层引号并转义内部引号，
  而 cmd 的 `/C` 引号规则很怪 —— 链接路径含空格（`C:\Program Files\nodejs`）时命令被拆坏，报
  「文件名、目录名或卷标语法不正确」。用 `cmd.raw_arg("/C"); cmd.raw_arg(&script)` 原样交付；前提是路径已过
  `quoted_path` 校验（拒绝 `"` / `%` / `&`），否则有注入风险。
- **权限与范围**：重建 `C:\Program Files\nodejs` 要管理员，只有 release 提权态可用，debug 态回明确错误；
  切的是全局，所有新开的终端 / 应用都受影响，已开进程不变。项目级 Node 版本仍是前置 PATH，不碰全局。
- 命令 `nvm_use(version)` 复用 `NvmStatus` 作返回（切完重探），不新增契约类型；`contract:check` 无需改生成文件。

### npm 镜像源（nrm）

- 系统状态卡片里多一行 nrm：能读到时显示**当前 npm 镜像**，点开下拉换一个（`nrm use <name>`）；命令行要等一次 node 冷
  启动，所以这一行是首屏之后异步补上的。
- 镜像清单不写死在代码里：一律解析 `nrm ls` 的输出（含各镜像地址），taobao 改名 npmmirror 这类变化不用改代码；当前项优先
  认输出里的 `*`，认不出（没打星号 / 颜色干扰）时再拿 `npm config get registry` 对一遍地址。
- 没装 nrm 时这一行整块是个安装按钮，点一下走 `npm install -g nrm`，过程与包管理器安装共用同一条通道（输出顶在卡片上、
  完整日志进底部终端、超时按进程树收掉）。
- 切换改的是 npm 的**全局** registry，此后所有不带自己的 `.npmrc` 的项目都走新源；镜像名会先进一次合法性检查再交给 shell，
  避免名字里混进命令分隔符。

## 涉及文件

```
  src/nvm.rs             nvm 探测（目录 / settings.txt / 软链）+ 全局版本切换（重建 junction）
  src/nrm.rs             nrm 探测与镜像源切换（清单来自 nrm ls）
  src/project_git.rs     项目仓库的 git：提交记录只读读取 + 用户显式 git pull（pull --ff-only）
```

渲染层三处（原注解）：

```
    nvm.ts / nrm.ts     nvm 与 nrm 探测的适配包装（workbench/）
    projects.ts          项目、分组、筛选排序、抽屉；也是启动编排的落点（init）（stores/）
    environment.ts       包管理器、nvm、nrm、数据目录（stores/）
```

扫描与类型的纯逻辑在 `packages/core/src/scanner.ts`（含 Maven / Gradle 识别与命令建议）、
`packages/core/src/project-type.ts`（类型、标签、老数据回退）与 `packages/core/src/script-command.ts`
（脚本按扩展名选执行方式、项目内外路径收敛），都配 vitest 用例。

项目详情抽屉按区块拆开（`components/`）：`ProjectDrawer.vue` 只是壳（开关动画 + 共用表单样式 +
危险操作），内容在 `ProjectDrawerHeader.vue`（头部与主操作）与五个 `Project*Section.vue`
（基本信息 / 命令配置 / 环境 / 打包输出 / 运行记录）。各块自己读 `store.drawerProject`，
不为每一块在父组件里转一遍 props。

**配置变更自动落盘盯的是「可落盘字段的投影」**（`stores/projects.ts` 的 `editableProjects`），
不是 `projects` 的深遍历：主进程推回来的 `history` / `lastUsedAt` 不再触发一次全项目重算与 IPC。
写入按 400ms 防抖；**关抽屉时立即 `flushPendingWrites()` 冲一次**，不排队等防抖 —— 否则在抽屉里配好
自定义命令后马上点卡片按钮，卡片 / 执行层读的还是没落盘的旧 `scripts`（按钮灰、点不动）。

nvm / nrm 的探测结果不再手写 `json!`：`nvm.rs` / `nrm.rs` 的 `NvmStatus` / `NrmStatus` 带 `// @contract`，
TS 类型由 `pnpm run contract:gen` 生成。「没装 nvm / nrm」是正常状态（`available: false` + `error`），
只有探测本身失败（命令起不来）才是 `Err`。
