# 快捷面板（quick-panel）

全局快捷键一键呼出的**独立置顶无边框小窗**：面板上展示首页十块卡片里用户自己勾选的几块，**固定单列、从上往下排（一行只放一块卡片）**；面板宽度可在设置里填像素，也可拖面板左右边缘实时调整并记住；每块卡片的高度可在面板编辑态里切固定像素或自适应、固定行拖下缘改高，卡片本身也能在编辑态拖动调整上下顺序。与主窗口是两个独立的东西：主窗口开着就还在原地、收在托盘也照样能呼出；开关 / 拖动 / 滑入滑出全作用在这扇独立窗口上，不动主窗口的位置、尺寸与可见性。

## 约束

关键落点：`packages/appearance/src/quick-panel.ts`（宽度区间 / 卡片清单收敛 / 行高配置与收敛 / `quickPanelLayout`）、
`apps/desktop/src-tauri/src/quick_panel.rs`（独立窗口的创建 / 定位 / 滑入滑出 / 通道）、
`apps/desktop/src/renderer/src/quick-panel/`（面板窗口入口与根组件）、
`workbench/quick-panel-host.ts` + `workbench/quick-panel-client.ts`（主窗口 ↔ 面板窗口的工作台 RPC 代理）、
`stores/quick-panel.ts`、`components/QuickPanel.vue`、`components/home-cards.ts`、
`components/settings/QuickPanelPane.vue`、`types/settings.ts`、`persisted-data.ts`。

- **面板是独立 WebView 窗口（label `quick-panel`，入口 `quick-panel.html`），绝不切主窗口**：
  开始时曾用「主窗口临时改成小窗」实现，用户明确否掉 —— 打开主界面再呼面板，主界面不见了是不对的。
  面板有自己的一套 HTML / Vue / Pinia；`quick_panel.rs` 只管这扇窗口的创建、几何与动画，**一行都不碰主窗口**；
  `main.rs` 的 `show_main_window` / `toggle_main_window` / 关闭事件也不再去收面板（两者互不影响）。
- **面板不直接写数据文件**：独立窗口有自己的 JS 上下文，不能和主窗口同时拿一份 `state.ts` 各写各的（会互相覆盖落盘）。
  面板的 `window.workbench` 由 `quick-panel-client.ts` 换成 RPC 代理：普通方法经 Tauri 事件发给主窗口
  `quick-panel-host.ts`，由主窗口真实的适配层执行并回包；`onXxx` 订阅在面板本地登记，主窗口 `events.emit`
  的消息镜像过去。**主窗口始终是唯一写者**，两边都能看到最新状态；面板里还有自己的 `settings` / `projects` 等 store，
  只负责展示与把交互转给主窗口。`project.initPanel()` / `refreshPanel()` 是给面板的取数入口（不跑残留清理等启动副作用）。
- **背景与首页一致**：`.quick-panel-root` 画与主窗口 `.app` 同一套背景（同一张壁纸 + 同一层画布色蒙版，
  `--ws-image` / `--ws-veil-alpha` 来自 settings store，遮罩色取 tokens.css 的 `--ws-veil-rgb`），
  `.quick` 自身改透明，卡片与卡片间距处透出壁纸，面板里的卡片因此和首页一样隔着毛玻璃压在壁纸上；
  独立 WebView 与主窗口共享同一份 `asset_protocol_scope`，wallpaper 的按文件授权两边都能读。
- **面板窗口预热**：启动时 `quick_panel::create` 在 setup 里隐藏建好（与 asr 指示窗同一套），首次呼出不用等 WebView2；
  页面先装好 RPC 客户端并等主窗口握手（`quick-panel:hello` / `quick-panel:host-ready`），暂不取数。
- **呼出 / 收起流程**：
  - 主窗口 store 收到热键切换 → `quick_panel_open(width, height, fill)`（worker 线程）。Rust 置 `open`，向面板窗发
    `quick-panel:enter` 并等 `quick_panel_view_ready`（最多 1.6s，期间每 100ms 重发 enter 防止面板刚建好还没挂监听）；
    面板收到 enter 后刷新数据（首次 `initPanel`，之后 `refreshPanel` + 重挂卡片）再回 ready；Rust 才摆到屏外、置顶显示、滑入。
  - 收起：面板内 Esc 经代理让主窗口调 `quick_panel_close`，或主窗口热键直接调它。Rust 先向面板窗发
    `quick-panel:leave`（标记收起态、不再接指针）同时滑出屏外，然后藏窗，复位 `open` 并向主窗口发 `quick-panel:closed`（主窗口 store 复位开关态）。
  - 面板窗被 Alt+F4 等关闭：`CloseRequested` 拦截 → `force_close`（直接藏窗 + 发 closed 给主窗口，不滑出）。
- **几何一律按客户区（inner）物理像素算，直接 `SetWindowPos`**：
  - `PanelRect` 的 x/y/宽高都是客户区（可见内容）物理像素；目标屏 `scale_factor` 先乘出物理宽高。
    主窗口 / 无边框带阴影窗的外框比客户区多一圈隐形边距，`apply_rect` 用 `GetClientRect + ClientToScreen + GetWindowRect`
    换算成外框；把外框尺寸当客户区宽度会让拖一次就「突然变宽一截」。
  - **不要换回 Tauri 的 `set_size` / `set_position`**：它们是排队异步消息，拖动时每帧塞两条会积压、卡顿并「突然变宽」；
    `SetWindowPos` 跨线程同步生效，主线程忙时循环自然放慢、不积压。呼出 / 收回的滑入滑出动画也走它。
  - 位置：鼠标在工作区左半边靠左（留 16 逻辑像素边距）、右半边靠右；顶边在剩余空间的 10% 处。
  - **外层圆角**：窗口开 `transparent(true)`、面板页 `html/body/#app` 背景透明，根容器 `.quick` 自己带 `--r-lg` 圆角；
    不透明窗口会让 CSS 圆角外露出系统方角。
  - **`fill` 参数**：面板里只要有一行自适应就传 `fill = true`，Rust 把高度撑到工作区可用高度（工作区高 - 16 逻辑像素边距），
    剩余空间由前端 flex 分给自适应行；全是固定行时 `fill = false`，高度按内容总高夹进工作区。
- **拖边缘钉对边**：拖右缘钉左缘（`anchor = "left"`）、拖左缘钉右缘（`"right"`）；
  `quick_panel_resize_drag` 在 worker 线程里按光标位移循环改窗口（约 60fps，`DRAG_TICK_MS = 16`），
  布局单列、宽度变化只改宽度，拖动中不重排不调 JS；松手后把最终**客户区逻辑宽度**落盘（经代理的 `updateSettings`），
  主窗口 `settings` store 同步收到 `settingsChanged`；Esc 由 Rust 退回原宽。
- **动画**：只靠整扇窗水平滑动（Rust `animate_rect`），滑入 200ms ease-out、滑出 150ms ease-in，
  屏外目标多退 32px 把隐形阴影边也甩出屏外；**根元素不做 CSS 透明度动画** —— 透明窗上 opacity 动画
  在结束那一帧会闪一下（正好落在滑入最后阶段）。窗口创建时与每次 show 前调 `disable_transitions`
  压掉系统默认显隐过渡；`animate_rect` 末帧在循环里已经摆好，不再补一次同尺寸 `SetWindowPos`（同理会闪）。
- **快捷键允许单键**：设置里的录制器传 `allow-bare`，可以只按单个键（如 F2）或组合键；单按字母会全局占用键盘，界面里有提示。
- **显示哪些卡片是独立配置**：`quickPanelCards` 从 `HOME_CARD_IDS` 里挑（默认「活跃度 / 我的项目 / 快捷启动 / 本地服务」四块，
  内部按 `HOME_CARD_IDS` 存），与首页的 `hidden` 开关互不影响；至少留一块（设置里最后一颗禁用、`sanitizeQuickPanelCards` 兜底）。
  可见卡片的上下顺序由 `quickPanelOrder`（十块卡片的完整排列，默认按开发环境配置固化、`recent` 排最后）决定，
  在面板编辑态拖动换序（只替换可见卡片占的槽位，隐藏卡片位置不动，再打开回到原处），与首页布局顺序互不影响。
- **每块卡片的高度也是独立配置**：`quickPanelRows` 按卡片 id 存 `{ mode: 'fixed' | 'flex', height }`，与首页布局互不影响。
  `fixed` 用 `height` 像素（下限取该卡片的 `CARD_HEIGHT_MIN`、上限 `ROW_HEIGHT_MAX`）；`flex` 是自适应，
  吃掉面板剩余高度（`height` 只留作切回固定时的值，与首页 `HomeRow` 同一口径）。隐藏的卡片照样保留配置。
  存量老数据没有这个字段时十块都按 `QUICK_PANEL_CARD_HEIGHTS` 固定高度。
- **简化模式（`quickPanelSimplified`，默认关）**：只在快捷面板生效（设置 → 快捷面板的「简化模式」开关）。
  开启后，「我的项目」卡里的每个项目卡改用简化样式（`ProjectCard` / `HomeProjectsPanel` 的 `simplified` prop，
  只由 `QuickPanel` 传）：去掉类型标签、路径、包管理器 / Node 版本 / 端口元信息、重启、检测（放大镜）、
  安装（下载）与「⋯」菜单，只留标识色圆点、项目名、运行状态、耗时、打开浏览器图标与启动 / 打包；
  项目网格固定一行两张（`repeat(2, minmax(0, 1fr))`）。首页与项目页不传 `simplified`，行为不变。
- **宽度、热键、开关、简化模式、卡片清单与行高配置都存本机数据文件**（`settings`，不进 theme.json 外观同步）：
  屏幕宽度与全局热键换台机器不成立，与 `envHomeServices` 同口径。宽度区间 200–1400、默认 390（按开发环境配置固化）。
- **默认值按开发环境配置固化**：默认启用、快捷键 `F2`、宽度 `390`、简化模式关、显示「活跃度 / 我的项目 / 快捷启动 / 本地服务」四块，
  `quickPanelOrder` 中「我的项目」排最后，`quickPanelRows` 里「我的项目」默认自适应、其余按固定高度（活跃度 188 / 快捷启动 100 / 本地服务 136 等）。
- **六条全局快捷键一次性装齐**（唤起窗口 / 截图 / 语音识别 / 隐私屏 / 快捷面板 / 文件搜索）：`apply_hotkeys(main, capture, asr, privacy, quickPanel, fileSearch)`，
  值由渲染层 `hotkeyArgs` 推、Rust 不读设置；快捷面板热键只向主窗口推 `quick-panel:toggle`，开/关由主窗口 store 决定并回叫窗口命令。
- **布局（定死单列）**：`quickPanelLayout(cards, rows, cardGap)` 一行一块卡片；固定行按自身像素高、自适应行按卡片下限
  （`CARD_HEIGHT_MIN`）计基准，总高 = 36px 标题行 + 上下 12px 内边距 + 各行高 + 行间距，与宽度无关、不做多列网格。
  返回的 `fill` 表示有没有自适应行：有则窗口高度由 Rust 撑满工作区可用高度，剩余高度由前端 `flex: 1 1 0` 分给自适应行；
  没有则窗口加载内容高度。内容最小高度超过工作区时外层 `overflow-y: auto`。
  主窗口 store 在面板开着时盯 `layout.height` / `layout.fill` 与宽度，卡片清单 / 间距 / 行高变了就调 `resize` 同步窗口（保持左缘/顶边）。
- **行高与顺序在面板内编辑**：面板标题行有编辑图标按钮；进入编辑态后同一位置换成三颗图标按钮 ——
  「取消当次更改」（退回进入编辑时拍下的卡片清单 / 顺序 / 行高 / 宽度快照并退出编辑）、
  「恢复默认配置」（确认后把卡片清单、顺序、行高与宽度整份换回默认，留在编辑态，可继续调或取消）、
  「完成编辑」（对勾实心高亮，保留改动并退出）；hover 各带 `title` 提示。编辑态每行显示卡片名、
  右上角「固定 / 自适应」药丸（点一下切换模式，即时落盘）和固定行的下缘把手（拖高只改本地预览并实时同步窗口高度，
  松手才经代理落盘，Esc 退回拖动前）。拖卡片本身超过 4px 后变为浮层跟手、原位置显示同尺寸虚线占位，按其它卡片原来的中线位置
  实时换序，松手经代理落盘 `quickPanelOrder`（Esc 放弃）。编辑态卡片内容不接指针，避免误点内部按钮；Esc 先退出编辑态，
  再按一次才收起面板。编辑态与进入时的配置快照只活在面板窗口组件本地，不落盘；面板收起就结束。

## 实现

- **面板窗口入口**：`quick-panel.html` → `src/quick-panel/main.ts`（安装 RPC 代理、注入 bootstrap 主题、Pinia、
  Element Plus）→ `QuickPanelApp.vue`。根组件挂 `QuickPanel`（`v-if="prepared"` + `:key="epoch"`，
  每次 enter 加一触发卡片重新挂载，卡片自己的 onMounted 取数就会重跑）+ `ProjectDrawer` / `QuickAppDialog` / `CommandDialog`。
  收到 enter 先 `initPanel`（首次）或 `refreshPanel`（之后），随后 `invoke('quick_panel_view_ready')`。
- **RPC 协议**：面板 → 主窗口 `quick-panel:rpc-request` `{ id, method, args }`，主窗口回 `quick-panel:rpc-response`
  `{ id, ok, result | error }`；主窗口 `events.emit` 镜像为 `quick-panel:event` `{ name, payload }`（只在面板开着时转发）。
  `onXxx` 方法在面板侧按事件名本地登记（`quick-panel-client.ts` 的 `EVENT_METHODS`），不会发给主窗口；
  主窗口在 RPC 执行完 `updateSettings` / `updateThemeConfig` 时各补发一条本地事件，让两边的 settings store 同步。
- **设置**：设置面板「快捷面板」一屏（总开关、快捷键录制、宽度数字框、简化模式开关、十块卡片开关网格，最后一块禁用）；
  行高与顺序配置在面板内编辑图标里调（设置页只放说明，不重复一套控件）。
- **能力**：`capabilities/quick-panel.json`（`windows: ["quick-panel"]`，`core:default + dialog:default`）；窗口位置 / 尺寸 / 置顶全由 Rust 设，前端不碰窗口控制 API。

## 涉及文件

```
  apps/desktop/src-tauri/src/quick_panel.rs     面板独立窗口：创建/定位/滑入滑出/拖宽/几何单测
  apps/desktop/src-tauri/src/main.rs            五条热键解析/注册/分派；setup 预建面板窗
  apps/desktop/src-tauri/capabilities/quick-panel.json
  packages/appearance/src/quick-panel.ts        宽度 / 卡片 / 行高 / 顺序配置收敛、quickPanelLayout 与 fill 标记（+ 单测）
  apps/desktop/src/renderer/quick-panel.html
  apps/desktop/src/renderer/src/quick-panel/main.ts
  apps/desktop/src/renderer/src/quick-panel/QuickPanelApp.vue
  apps/desktop/src/renderer/src/components/QuickPanel.vue
  apps/desktop/src/renderer/src/components/home-cards.ts
  apps/desktop/src/renderer/src/stores/quick-panel.ts
  apps/desktop/src/renderer/src/stores/projects.ts（initPanel / refreshPanel）
  apps/desktop/src/renderer/src/workbench/quick-panel-host.ts
  apps/desktop/src/renderer/src/workbench/quick-panel-client.ts
  apps/desktop/src/renderer/src/workbench/events.ts（onAnyEmit）
  apps/desktop/src/renderer/src/workbench/bridge.ts（emitEvent）
  apps/desktop/src/renderer/src/components/settings/QuickPanelPane.vue
  apps/desktop/src/renderer/src/components/SettingsDialog.vue
  apps/desktop/src/renderer/src/types/settings.ts
  apps/desktop/src/renderer/src/persisted-data.ts
  apps/desktop/src/renderer/src/types/api/system.ts
  apps/desktop/src/renderer/src/workbench/api-system.ts
  apps/desktop/src/renderer/src/workbench/api-events.ts
```
