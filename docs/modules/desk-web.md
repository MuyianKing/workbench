# 网页控制端（desk-web）

C 方案最小版远程控制端：浏览器 / WebView 里直接跑桌面渲染层的上游 `viewer.js`，用 WebSocket 信令 +
WebCrypto SPAKE2 / `fmac` + 浏览器原生 `RTCPeerConnection` 连 Workbench 被控端。只做远程控制端（viewer）。

## 约束

- **复用上游控制端脚本**：`apps/desk-web` 通过 Vite 别名 `@viewer` 直接打包
  `apps/desktop/src/renderer/src/remote-viewer/` 的 `viewer.js`、`rtc-common.js`、`i18n.js`、`viewer.css`，
  不在本应用里复制或改写它们；`viewer.html` 是桌面 `remote-viewer.html` 的 DOM 副本（脚本入口改成本应用的
  `src/viewer-main.ts`）。改上游交互或 DOM 时两处要同步。视觉改版只写在 `src/viewer-extra.css` 覆盖层里
  （不碰 `viewer.js` / 上游 CSS）：工具栏用 CSS 网格 / flex 重排同一批节点、已结束按钮用 CSS `order` 排列，
  不增删 `viewer.js` 依赖的 DOM 节点；`viewer.html` 另带网页版专属的首帧主题内联脚本。
- **深色 / 浅色两套主题共用令牌**：颜色、阴影、面板实底等统一在 `src/theme.css`（`:root` 深色、
  `[data-theme="light"]` 浅色），入口页与会话页都引；`src/theme.ts` 负责读取（地址 `?theme=` > `localStorage`
  的 `desk-web.theme` > 浅色）与写 `data-theme`，两个 HTML 的 `<head>` 内联同规则脚本避免首帧闪主题。
  会话页只有远程画面 / 舞台保持黑色，浮层（卡片 / 工具栏 / 菜单 / 键盘面板 / 侧栏 / 传输卡 / 重连胶囊 /
  断网卡片）全部跟主题；右侧触控栏与键盘面板仍是不透明实底（无毛玻璃），深色近纯黑、浅色白。
- **协议与安全逻辑原样复用**：`src/spake2.ts` 是 `ppdesk-auth` 的逐函数移植（SPAKE2 常量、`Ctx` 拼接顺序、
  `fmac` 的 SDP 指纹排序规则），必须与 `apps/desktop/src-tauri/testdata/auth-vectors.json` 字节级一致；
  改协议字段或跳过校验会连不上 / 破坏中间人防护。改动后跑 `pnpm -F @workbench/desk-web test` 对拍。
- **浏览器侧只存连接所需的最小持久状态**：`localStorage` 放信令服务器下发的 `deviceId` / `deviceKey`、
  服务器地址、界面主题（`desk-web.theme`：`dark` / `light`，默认 `light`）、鼠标指针倍率（`desk-web.cursorSize`：0.5~1.5，
  默认 0.5 最小）、鼠标灵敏度（`desk-web.mouseSensitivity`：0.5~2.0，默认 2.0 快）、连接历史（设备 ID、对方主机名 / 平台、
  最后连接时间）与「记住密码」保存的固定密码（`desk-web.passwords`，设备 ID → 固定密码，明文 JSON，
  仅用于下次自动认证），以及界面偏好 `desk-web.sideRailY`（侧栏纵向位置）、`ppdesk.viewer.clarity.<peerId>`
  与 `ppdesk.viewer.toolbarPinned`（上游 viewer 的画质 / 工具栏固定）；会话级重连标记走 `sessionStorage` 的
  `ppdesk-auto-reconnect`。会话密钥、challenge 的 `ys`、`nonce` 只在当前页面内存里。固定密码没有系统加密，
  删连接记录 / 清空历史时一并清除。
- **网页版只走公网信令**：浏览器拿不到 UDP 43789 局域网发现与原始 TCP，局域网直连不在本应用范围；
  没有局域网发现列表，入口页只支持手输 9 位设备 ID 或点连接历史直接连接。
- **默认以手机 / 浏览器身份注册**（`platform` 为 `android` / `ios`；UA 不是 iOS 时默认 `android`），
  这样被控端会触发移动端码率上限（`client mobile:true`）；视频编码按认证消息里上报的 H.265 能力决定
  （见 [remote-desk.md](remote-desk.md)）。`client` 消息同时带视口 `vw` / `vh`（CSS 像素）与 `dpr`
  （`window.innerWidth` / `innerHeight` / `devicePixelRatio`，旧版被控端忽略）：被控端在 H.265 会话且屏幕够大时
  把上限从 1600 / 3 Mbps 放宽到 1920 / 6 Mbps。可用 `?platform=` 覆盖。
- **哈希优先 WebCrypto、无安全上下文退回纯 JS**：`crypto.subtle` 只在安全上下文（`localhost` / `https`）可用；
  局域网 `http://<ip>` 打开时自动退回 `spake2.ts` 内置的纯 JS SHA-256 / SHA-512 / HMAC-SHA-256
  （常量由素数根公式在启动时算出，单测与 `node:crypto` 对拍）。
- **最小版不做的能力**：图片 / 文件剪贴板同步（不提供 `ED.clipProbe` 等，`viewer.js` 会自动降级；文字剪贴板仍可用）、
  长按右键。**发送文件可用**：`ED.pickFiles` 在浏览器里用隐藏的 `<input type="file" multiple>` 选文件并登记
  不透明 id，`ED.readPickedFile` 按偏移读 1MB 块，之后沿用上游 `file` 通道发送；Android 壳由
  `WebChromeClient.onShowFileChooser` 拉起系统文件选择器（`ACTION_GET_CONTENT` + `EXTRA_ALLOW_MULTIPLE`，
  结果在 `onActivityResult` 交回 `Uri[]`），WebView 需开 `setAllowContentAccess(true)` 才能读 content URI。
  接收对方发来的文件在浏览器里走生成 `<a download>` 触发下载，Android 壳暂不落盘。

## 实现

- 入口页 `index.html` + `src/main.ts`：
  - 主题：启动时按 `readTheme(location.search)` 套 `data-theme`（`src/theme.ts` / `theme.css`）；设置面板的
    「外观：深色 / 浅色」点选立即切换并写入 `desk-web.theme`；「鼠标大小」滑块以 0.5~1.5 倍实时预览
   箭头（设置页深色画面底上的白色指针预览，默认 0.5 即最小）并写入 `desk-web.cursorSize`；「鼠标灵敏度」滑块
   以 0.5~2.0 倍调整手指滑动 → 指针移动的倍率（默认 2.0 快）并写入 `desk-web.mouseSensitivity`，拖动即生效；
   `storage` 事件同步其他标签页。
  - 右上角服务器状态胶囊（`#server-status`，按 PC 版显示「已连接服务器 / 连接服务器中… / 服务器未连接」）
    点击打开底部设置面板（`#settings-sheet`）。面板含「外观」「鼠标大小」「鼠标灵敏度」与「信令服务器」四块：`#server` 默认
    `wss://www.muyian.top`、存 `desk-web.server`，校验 `ws://` / `wss://` 前缀，「恢复默认」只把默认地址
    填回输入框，保存后关闭面板并重新探测；主界面不再常驻服务器输入框，本机存值非法 / 缺失时回退默认。
  - 状态探测：对当前服务器地址建一条短连接 WebSocket，`open` 即关闭（不 `register`、不占设备 ID），
    6 秒超时按离线；保存新地址、`online` / `offline`、`visibilitychange` 回到前台、`pageshow` 从缓存恢复
    时重新探测（浏览器离线时直接显示未连接）；并发探测用递增 token 丢弃旧 socket 的回调。
  - 连接与历史：输入 9 位设备 ID（自动 3-3-3 格式化），提交后跳
    `viewer.html?peerId=<9位>&server=<编码后的地址>`。「最近连接」按最后连接时间倒序列最近 20 台设备
    （`src/history.ts`，存 `desk-web.history`：设备 ID / 主机名 / 平台 / 最后连接时间，按 ID 去重，坏数据条目
    忽略），每行设备图标（手机平台 `android` / `ios` 用手机图标）+ 名称 + 「ID · 今天/昨天/M月D日」（跨年带
    年份）时间；点一条即按当前服务器地址直接跳会话页连接；右侧 `×` 删单条（同时清掉该设备已保存的固定
    密码）、「清空」点一次变「确认清空？」、3 秒内再点一次整份清空（同时清掉全部已保存密码）；`pageshow` /
    `storage` 时重新渲染。历史只在验证码通过后写入（`viewer.js` 调 `ED.rememberDevice`，经 `bridge.ts` 落盘）。
- 会话页 `viewer.html` + `src/viewer-main.ts`：启动先按 `src/theme.ts` 套主题（与入口页共用
  `desk-web.theme` / `?theme=`），按 `src/cursor-size.ts` 套 `--cursor-scale`（两个 HTML 的 `<head>`
  内联脚本在首帧前先读 `desk-web.cursorSize`）；`viewer-extra.css` 里 `#touch-cursor svg` 与 `#remote-cursor svg`
  的尺寸都乘 `--cursor-scale`，设置页预览与会话页实际指针一致。远程画面始终按上游 `viewer.css` 的
  `object-fit: contain` 完整显示，不铺满裁切；`touch.ts` 的 `mapClientToNorm` / `pictureBox` 按 contain 的
  `min` 缩放算内容框，与上游 `EDRtc` 坐标口径一致。
  设置 `window.__PPDESK_BOOT__`，按序动态 import
  `@viewer/i18n.js` → `@viewer/rtc-common.js`，挂 `window.ppdesk`（`src/bridge.ts`），再 import
  `@viewer/viewer.js`，最后 `session.start()` 打开信令连接。`viewer.html` 的 DOM 与桌面
  `remote-viewer.html` 同步（两者都有 `#ended-warn`；`remember-pw` 的 title 是网页版本机存储说明）。`src/touch.ts` 在触屏设备上做触控板式鼠标：
  独立指针（`#touch-cursor`）始终显示在远端画面上（进入流式默认居中），单指滑动手指向哪滑多少，指针就按屏幕位移
  乘以「鼠标灵敏度」倍率移动（`desk-web.mouseSensitivity`，默认 2.0；相对移动、不与手指重合；缩放后按变换后的
  画面尺寸换算，视觉仍是 1:1）；单指短按在当前指针位置左键
  单击（不再发远端双击 `detail` 2/3；第一次短按仍会发一次单击），同一位置约 400ms 内再次短按会在双击位置打开
  `30×200` 的滚动区（`#touch-scroll-pad`，外层 `44×200` 为触摸命中区，位置按安全区夹取），区内上下滑动合成
  `WheelEvent` 交给 `viewer.js` 转 `wh`（作用在当前指针位置、不移动指针；手指上滑页面向上滚，灵敏度按 80px
  约 6.4 格标定，横向滑动发横向滚轮）；点画面滚动区外、打开键盘面板、转屏 / 窗口尺寸变化或离开流式时关闭，
  关闭那一下触摸被消费不转发；单指按住约 360ms 后按下左键进入拖动、移动手指拖动、抬手松开；单指划过 6px
  只移动指针不点击；双指轻点（未移动、<400ms）在当前指针位置右击；双指捏合 / 平移把本地画面放大 1~5 倍
  （只改 `#video` 的 CSS `transform`，不发远端指令；`viewer.js` 用 `getBoundingClientRect()` 做的坐标映射与
  远端光标位置自动对齐，非流式/转屏时复位）。远端自己移动鼠标时上游更新 `#remote-cursor` 的 `transform`，
  `touch.ts` 把本机指针同步过去并隐藏上游箭头（`body.touch-input`），全程只显示一个指针。
  触屏下工具栏线路详情（`#tb-stats` 的 `.net-pop`）改为点击切换 `.open`、点别处 / 工具栏收起 / 离开流式时收起，
  `viewer-extra.css` 在 `(pointer: coarse)` 下关掉对应的 `:hover` 弹出与 `.sub:hover > .menu`（触屏没有鼠标离开，
  纯 `:hover` 会粘住关不掉）。
- 左侧快捷操作抽屉 `src/quick-actions.ts`：触屏会话页在左侧插入默认收起的抽屉 `#quick-actions`（把手 16×52，
  只在 `body.state-streaming` 显示，与右侧键盘工具栏对称），**默认在垂直中间**，按住把手可上下拖动并记住纵向比例
  `desk-web.quickActionsY`（同一套 pointer capture + `requestAnimationFrame` + `transform` 口径）。
  展开时图标按钮先无事件，下次 `pointerdown` 才由 `src/deferred-actions.ts` 动态绑定；
  收起时解绑（展开把手那一下的合成 click 落到首按钮上时它还无处理器，见 `src/deferred-actions.ts`）。
  点开只有两个**纯图标按钮**（无文字）：黑屏 / 恢复、关机。黑屏图标的点亮由被控端回报的
  `signal.data.kind = "host-action-state"` 驱动（`RemoteSessionOptions.onHostActionState` →
  `quick-actions:privacy-state` 事件），已黑屏时 `.qa-btn.on` 高亮，未黑屏时与常规按钮一致；点击即切换。
  点击调用 `RemoteSession.sendHostAction(action)`：仅 `state === 'active'` 且动作是 `privacy` / `shutdown` 时
  经已认证的被控会话发 `{"type":"signal","connId":...,"data":{"kind":"host-action","action":...}}`，
  不依赖 WebRTC 数据通道；**关机不可撤销，点击关机按钮先弹整屏确认弹窗 `#qa-confirm`**（遮罩 + 居中卡片，
  标题「确认关闭电脑？」、说明 10 秒后关机、`取消` / `确认关机` 两个按钮，默认聚焦取消，点遮罩或按 Esc 取消，
  离开流式时自动关闭），确认后才发送指令；黑屏 / 恢复点击即发。发送后按钮自动收起并在**整屏正中**显示短暂提示
  （`.qa-status` 挂在 `body` 上、fixed 居中，抽屉自身带 transform，不能作为它的子元素），发不出去显示「连接未就绪」。
  被控端执行与白名单见 [remote-desk.md](remote-desk.md) 与 [privacy-screen.md](privacy-screen.md)。
- 会话页视觉覆盖 `src/viewer-extra.css`（按 `theme.css` 令牌重做浮层，覆盖上游 `viewer.css`）：
  - 流程卡片：认证卡为白色 / 深色卡面 + 居中设备图标 / 名称 / ID + 大号验证码输入；取消 / 连接等宽；
    「已结束」卡「关闭窗口 / 重新连接」等宽一行、`#btn-diag`（`viewer.js` 只在有诊断信息时显示）用 CSS `order`
    排到按钮下方做低强调文字按钮；`#ended-warn` / `.ended-tips` / 断网卡片 / 重连胶囊均按令牌重做。
  - 工具栏：按整屏水平居中，左右内边距取两侧 `--safe-left/right` 较大值对称留白（单侧刘海不再把顶栏挤偏）；
    全屏按钮 `#btn-fullscreen` 隐藏（保留 DOM 供上游 viewer.js 引用；网页 / APP 端没有全屏概念）；
    竖屏（`< 600px`）固定两行（高 72px）：第 1 行绝对定位在顶部（对方设备名 + 状态胶囊靠左，
    可选显示器（显示「显示器 N」名称，隐藏箭头，下拉菜单右对齐向左展开避免被屏幕右侧裁掉）+ 收起靠右，左右各距内边距 4px），第 2 行保持 flex 流
    （画质 / 分辨率 / 发送（图标 + 文字）/ 更多（图标 + 文字）/ 断开）用 `justify-content: space-between`
    让相邻按钮间隙完全相等、首尾与工具栏左右内边距齐平；画质 / 分辨率按钮收紧内边距和字号，
    状态胶囊过长时路径文字省略（`#st-path` 自己做 `overflow: hidden` + 省略号，`#tb-stats` 本身保持
    `overflow: visible`，否则绝对定位在里面的 `.net-pop` 会被一起裁掉）；宽屏（`min-width: 600px`）切回单行横向胶囊；
    菜单保持浮层、快捷键子菜单改成内联展开，线路详情在竖屏落在整条工具栏下方（`top: calc(100% + 48px)`，
    宽屏 `15px`）；宽屏覆盖规则在文件末尾再声明一次，避免被后写的竖屏基础规则盖掉。
    顶栏线路胶囊不显示 IPv4 / IPv6（`viewer-main.ts` 的 `installToolbarPathCleanup` 滤掉 `#st-path` 里的
    协议族，保留中转 / ⚠，变空后连带隐藏前面的分隔点；协议族仍在悬停详情 `#net-pop` 里）。
  - 传输面板（`viewer.js` 动态生成 `.tf` 行）按新卡片重做，`tf-remove` 在触屏上常显；右侧触控栏与键盘
    面板改用令牌实底（深色近纯黑、浅色白），不透明、无毛玻璃。
- 键盘输入面板 `src/keyboard.ts`：触屏设备在页面右侧插入可收起的竖排工具栏 `#side-toolbar`（从上到下：
  退格按钮 `#btn-backspace`、键盘图标 `#btn-osk`、
  方向锁定 `#btn-orient-lock`（仅 Android 壳支持时出现，
  见 `bridge.ts` 的 `canLockOrientation`）、收起把手 `#side-toolbar-toggle`；收起后只剩把手），点键盘图标
  打开底部 `#osk` 面板时右侧工具栏自动收起，面板下方「收起」按钮可关闭面板（同时收起系统输入法）。面板不压缩
  画面，上面的文本框唤起手机系统输入法（中文 / 英文切换、候选词、长按退格都交给输入法），文本框随内容自动长高
  （最高 `min(42vh, 220px)`）完整预览要发送的文字；输入框下方只留一排状态提示、「收起」与「发送」，输入框上方不放其他
  操作。右侧工具栏的退格按钮在 `window` 上合成 `Backspace` 的 `keydown` / `keyup`
  走 `viewer.js` 转发到对方焦点输入框，专门用于删除对方输入框里的字，长按 420ms 后每 70ms 连发，不抢输入框焦点；
  点「发送」优先走被控端直接键入：被控端在 ctrl 报 `input-caps.text`（`viewer.js` 写入 `ED.hostCaps.text`）时，
  面板派发 `ppdesk-type-text`，由 `viewer.js` 发 `{t:'type', text}` 逐字注入（不依赖剪贴板同步，锁屏 / 密码框可用）；
  旧版被控端没有该能力时回退原流程：把文字写进系统剪贴板（Android 壳的 `window.DeskNative`，浏览器走
  `navigator.clipboard`），由 `bridge.ts` 读剪贴板时派发的 `desk-web:clipboard-read` 事件确认 `viewer.js` 已把 `clip`
  发往被控端，等 320ms 后在当前指针位置合成 Ctrl+V（`kd`/`ku`）粘贴，成功后清空文本框并关闭输入面板（`setOpen(false)`，同时收起系统输入法）；剪贴板同步关闭 / 超时 /
  读回内容不一致时在状态位提示。面板与右侧工具栏均为不透明实底（无毛玻璃；深色主题近纯黑、浅色主题白），面板顶部
  带小把手 `.osk-grip`；输入面板铺满整屏宽度（背景延伸到挖孔 / 圆角下面），输入框与底部按钮距左右边各 10px、底部按 `--safe-bottom` 内缩，
  右侧收起后的竖条把手与顶部收起把手同款（52×16 / 16×52、实底、同一边框与投影、
  14px 箭头）；右侧工具栏的收起把手可上下拖动调整纵向位置（位置按占屏高
  比例存 `localStorage` 的 `desk-web.sideRailY`，收起 / 展开 / 转屏后按比例重新摆位，拖动超过 6px 算拖动、否则算
  点击展开 / 收起）；右侧工具栏图标同样走 `src/deferred-actions.ts`，展开后下次 `pointerdown` 才绑定事件，避免误触首按钮；离开流式时面板自动收起。拖动走指针捕获 + `touch-action: none`（`#side-toolbar`），
  位置用 `transform: translate3d` 由 `requestAnimationFrame` 每帧最多写一次（高度与安全区在拖动开始时缓存，
  避免每帧 `getBoundingClientRect` / `getComputedStyle` 强制回排），并把把手区域经
  `DeskNative.setGestureExclusionRect` 报给 Android 壳排除在系统右侧边缘手势 / 厂商侧边栏之外
  （Android 10+，离开流式或翻页时清除），防止拖动被系统手势抢走而卡顿 / 中断。方向锁定按钮初始状态读 `DeskNative.isOrientationLocked()`，
  进入 `viewer.html` 会话页时默认已锁定横屏（按钮呈 `.active` 闭锁态），点一次解锁恢复自动旋转，
  再点按当前实际朝向锁死（`SCREEN_ORIENTATION_LOCKED`，横屏锁横屏、竖屏锁竖屏，不会翻转 180°），
  图标在开锁 / 闭锁间切换并置 `.active`。
- `src/session.ts`（`RemoteSession`）：
  - 连 `wss://` 信令服务器：打开即 `register {name, platform, version, deviceId?, deviceKey?}`，收到
    `registered` 保存 `deviceId` / `deviceKey`、记录 `iceServers`（及 `iceTtl` 到期前发 `ice-refresh`），
    然后发 `connect {targetId, connId}`；每 10s 发 `ping`。
  - 收 `signal.data`：`challenge` 存 `nonce` / `ys` 并交给 viewer 显示验证码框；`auth-result` 用
    `viewerFinish` 校验 `confirm` 后才置为 active 并回 `session-active`；`offer` 用会话密钥 K 校验 `fmac`
    后才交给 viewer（失败发 `bye insecure`）；`ice` / `toast` / `hangup` 透传；server 的
    `connect-error` / `relay-full` / `bye` / `kicked` 转成 viewer 的 `kind`。
  - 收 viewer 的 `sendSignal`：`answer` 用 K 计算 `fmac` 后发 `signal`；`relay` 转
    `session-relay`；`ice` / `renegotiate` / `punch` 按 active 门槛转发，`hangup` 不受 active 门禁限制（随时可结束）。
  - `submitCode(code, remember)` 用 `spake2.ts` 的 `viewerRespond` 计算 `xs` / `tags` 后发 `auth`（支持 H.265 时
    额外带 `h265: true`，见下）；`ended` 发 `bye` 保留「已结束」页面（`重新连接` 重载本页）；`close` 发 `bye` 后回入口页。
  - 视频能力：`src/h265.ts` 用 `RTCRtpReceiver.getCapabilities('video')` 检测 WebRTC 是否列出 H.265 Main 8-bit
    （`video/H265` / `video/HEVC`、`profile-id=1`）；支持时在 `auth` 消息里带 `h265: true`（旧内核 / 不支持时不带），
    被控端据此在有硬件 HEVC 编码器时选 H.265，否则仍走 H.264。
  - 记住密码 / 自动认证（与桌面控制端同规则）：`challenge` 里若有固定密码份额（`ys.fixed`）、本机存着该设备的
    固定密码且本会话还没自动试过，就先发 `challenge {autoAuth: true}` 给 viewer（界面显示正在用保存的密码连接），
    随即用 `viewerRespond` 只回应 `fixed` 份额；失败 `bad-code` 时清掉保存的密码并在 `auth-result` 带
    `savedInvalid: true`，本会话不再自动重试。手动提交成功后按 `rememberDecision(remember, via, matched)` 处理
    （只保存经 confirm 校验的固定密码；没勾就清除；临时验证码不动），`auth-result` 回 `pwSaved` / `autoAuth`。
  - `src/passwords.ts`：固定密码存取（`desk-web.passwords`，按 9 位设备 ID 索引）与 `rememberDecision`
    （逐条对齐 Rust `ppdesk_auth::remember_decision`）。
  - 通话中信令 WebSocket 掉线按 1s → 10s 指数退避自动重连（带已保存的 `deviceId` / `deviceKey` 重新注册，
    已建立的会话再发 `session-active`），首次断开经 `onSignalLost` 通知页面；非 active 阶段掉线照旧按
    `server-offline` 结束。浏览器报 `online` 时页面调 `notifyOnline()`：退避定时器还没到点就直接重连，不再等
    （退避最长 10s，被控端的重启 offer 只能经信令送到本机）；重新注册后经 `onSignalingBack` 通知页面。
    桌面版的信令重连由 Rust 信号客户端负责，这里只补网页版。
- 断线重连（浏览器没有桌面原生版的本机地址变化通知）：`viewer-main.ts` 用 `online` / `offline` 与
  `visibilitychange`（回到前台，含锁屏解锁、切回应用）派发与原生同形的 `ppdesk-net-changed`，信令断开、
  重新注册也各派发一次；`detail` 比原生多一个 `signaling`（信令 WebSocket 当前是否连着，原生事件不带、按连着算）。
  网页版（`backToMainOnEnd === false`）连上后 `connectionState` 一变 `disconnected` / `failed`，**立刻关掉当前连接并整条会话重连**（同「重新连接」按钮：发 `hangup` / `ended`、关 `RTCPeerConnection`、重载页面），不等被控端 ICE 重启、也不等超时。桌面版不变：只在本机网络确实变过时 20s 后自动重连，`renegotiate` 由 Rust 发。
  判据：此前等被控端 ICE 重启、本机恢复后发 `renegotiate`、兜底 8s / 20s 整条重连，实测仍慢；固定密码自动认证的整条重连 0.7~5s 就连上，用户要求断线直接重连。
  重载后临时验证码仍要重新输入，记住的固定密码会自动认证；`session.ts` 仍保留信令退避重连与 `notifyOnline`（保证重载后能马上连上服务器）。
- `src/bridge.ts`：`window.ppdesk`（`ED`）的浏览器实现：`getSession` / `submitCode` / `sendSignal` /
  `onSignal` / `close` / `ended` / `setTitle` / `setFullScreen` / `isFullScreen` /
  `onWindowFocus` / `readClipboard` / `writeClipboard` / `pickFiles` / `readPickedFile` / `fileRecv*`
  （内存收集后触发浏览器下载）；`pickFiles` 用隐藏 `<input type="file" multiple>` 选文件，`change` /
  `cancel` 收口（旧版 WebView 无 `cancel` 事件时用 window `focus` 兜底），选中的 `File` 按不透明 id 登记，
  `readPickedFile` 按偏移 `slice` 后读成 `ArrayBuffer`（无 `Blob.arrayBuffer` 时退回 `FileReader`）；
  `rememberDevice` 把设备记进连接历史。`backToMainOnEnd` 为 `false`，对端结束时停在「已结束」卡片而不是关闭页面。
  剪贴板优先走 Android 壳注入的 `window.DeskNative`（系统剪贴板同步读写），没有时退回 `navigator.clipboard`；
  每次 `readClipboard` 结束后派发 `desk-web:clipboard-read`（detail 带 `ok` / `text`），供输入面板在同步发出后
  安排粘贴。
- 被控端配套：`ppdesk-core` 的 `valid_peer_platform` 与 LAN 解析接受 `android` / `ios`；被控端
  `Session::start` 在控制端平台是 `android` / `ios`（或未知空平台）时默认选 H.264 兜底，只有控制端在 `auth`
  里带上 `h265: true` 且本机有硬件 HEVC 编码器时才用 H.265；收到 `client` 的视口后按 `abr::viewport_display_width`
  算横屏 1:1 显示要的宽度，H.265 会话且超过 1600 时用 `abr::for_mobile_wide` 的放宽上限。

## Android 打包（WebView 壳）

- 工程在 `apps/desk-web/android/`：纯 Java 的最小 `Activity` + `WebView`（不引 AndroidX / Compose / Kotlin 运行时），
  `applicationId` 为 `com.muyian.deskweb`，`minSdk 26` / `compileSdk 36` / `targetSdk 36`，桌面显示的应用名
  为 `MuDesk`（`app/src/main/res/values/strings.xml` 的 `app_name`）。
- **资源加载**：Gradle 的 `assets.srcDirs` 直接指向 `apps/desk-web/dist`（构建 APK 前先跑
  `pnpm -F @workbench/desk-web build`，不复制文件）；页面入口是 `https://appassets.local/index.html`，
  `MainActivity` 的 `WebViewClient.shouldInterceptRequest` 把该域名的请求从 assets 返回（等价
  `WebViewAssetLoader`，不引入额外依赖）。用 https 本地源是为了让页面处于安全上下文，`localStorage` /
  WebCrypto / WebRTC 都正常；`shouldOverrideUrlLoading` 只放行这个本地源。另通过
  `addJavascriptInterface(new ClipboardBridge(), "DeskNative")` 暴露系统剪贴板读写（`getClipboardText` /
  `setClipboardText`）、屏幕方向锁定（`isOrientationLocked` / `setOrientationLock`，只在 `viewer.html` 生效）、
  系统栏图标明暗（`setSystemBarTheme`）与边缘手势排除（`setGestureExclusionRect`，CSS px 换算成物理像素后调
  `View.setSystemGestureExclusionRects`，Android 10+），均在 UI 线程同步执行，供 `bridge.ts` 的剪贴板、
  输入面板「发送」、右侧工具栏方向锁定 / 拖动把手与 `theme.ts` 的主题切换使用。
- WebView 设置：JS、DOM storage、`setMediaPlaybackRequiresUserGesture(false)`（`<video muted autoplay>` 能播）、
  禁缩放 / 禁文件访问、`setAllowContentAccess(true)`（选文件后 WebView 要读 `content://` URI）；debug 构建开
  `setWebContentsDebuggingEnabled(true)`。权限只申请 `INTERNET` 与
  `ACCESS_NETWORK_STATE`，`usesCleartextTraffic="false"`（只走 `wss://` / https）。
- **发送文件**：`ChromeClient.onShowFileChooser` 拉起系统文件选择器（`ACTION_GET_CONTENT`、`CATEGORY_OPENABLE`、
  `EXTRA_ALLOW_MULTIPLE`），`onActivityResult`（`REQ_PICK_FILES`）把单选 `data.getData()` 或多选
  `data.getClipData()` 的 URI 数组交回 `ValueCallback<Uri[]>`，取消交 `null`；页面侧由 `bridge.ts` 的
  `pickFiles` / `readPickedFile` 驱动。
- 全屏：`WebChromeClient.onShowCustomView` / `onHideCustomView` 切换全屏视图；首页（连接界面）
  固定竖屏（manifest 默认 `portrait`，`MainActivity` 按当前页面切换），进入 `viewer.html` 会话页后
  默认锁定横屏（`LANDSCAPE`，方向锁定按钮初始即为闭锁态），会话页内可点方向锁定按钮解锁为
  `FULL_SENSOR` 随传感器自动旋转，或再点按当前实际朝向固定（`SCREEN_ORIENTATION_LOCKED`，不翻转 180°）；
  回到首页自动清除锁定并锁回竖屏。
  `configChanges` 保留避免配置变化重建 Activity；
  `FLAG_KEEP_SCREEN_ON` 会话期间不锁屏。首页（`index.html`）显示系统状态栏 / 导航栏（透明背景、图标明暗经
  `DeskNative.setSystemBarTheme` 跟随网页主题，默认浅色用深色图标；系统栏占位计入 `--safe-*`，页面背景仍铺满），
  进入 `viewer.html` 会话页后仅横屏按视频播放器形态做沉浸全屏、竖屏仍显示系统栏（系统栏区域由
  `html.viewer-themed-bars` 的固定条铺成黑色、图标强制浅色，始终黑底白图标、不跟网页主题）：
  `LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES`（API 28+）+ API 30+ `setDecorFitsSystemWindows(false)` / 旧版
  `SYSTEM_UI_FLAG_LAYOUT_*` 让画面铺到挖孔/圆角后面，并用 `WindowInsetsController`（旧版 `SYSTEM_UI_FLAG_IMMERSIVE_STICKY`）
  隐藏状态栏与导航栏、边缘滑动临时呼出（`onWindowFocusChanged` / `onResume` / `onConfigurationChanged` 重应用）。
  `root` 只按 `ime()` 底部留白（键盘弹出时抬到键盘上方），不再给系统栏或挖孔垫常驻 padding；
  挖孔安全边距通过 `onApplyWindowInsets` 以 CSS 变量 `--safe-top/right/bottom/left` 注入页面（`onPageFinished`
  重注入），网页浮层（工具栏与收起把手、流程卡片、toast、banner、文件传输等，见 `src/viewer-extra.css`、
  `src/landing.css`）按 `--safe-*` 内缩（浏览器里回退 `env(safe-area-inset-*)`，两个 HTML 都带
  `viewport-fit=cover`），远程画面本身保持满屏不避让。
- **应用图标**：自适应图标（`mipmap-anydpi-v26/ic_launcher.xml`），前景
  `drawable/ic_launcher_foreground.xml` 复用连接等待卡片的机器人吉祥物（同 `viewer.html` 的 SVG 路径，
  去掉地面阴影、按机身中心居中并等比缩进 108dp 安全区，避免图标底部露出黑色阴影块），背景
  `drawable/ic_launcher_background.xml` 为主题深色渐变 + 蓝色光晕。
- **签名**：当前只打 debug APK（Android Debug 证书，可直接安装）；正式分发需自行配 release 签名。WebView
  不处理 `blob:` 下载（对方发来的文件接收在浏览器里可用，在 Android 壳里暂不落盘）。
- 构建：`pnpm -F @workbench/desk-web build` 后，在 `apps/desk-web/android/` 下跑 `gradle assembleDebug`
  （首次需联网拉 AGP 依赖，产物在 `app/build/outputs/apk/debug/app-debug.apk`；Gradle 产物已加入 `.gitignore`）。

## 运行与验证

- 开发：`pnpm -F @workbench/desk-web dev`（默认端口 5275，Vite 直接把上游 viewer 文件打进产物）。
- 构建：`pnpm -F @workbench/desk-web build`（产物在 `apps/desk-web/dist/`，已忽略）。
- 单测：`pnpm -F @workbench/desk-web test`（`src/spake2.test.ts` 跑 `auth-vectors.json` 全部向量；
  `src/history.test.ts` 覆盖连接历史的去重 / 排序 / 上限 / 坏数据与删改；`src/passwords.test.ts` 覆盖
  `rememberDecision` 与固定密码存取；`src/theme.test.ts` 覆盖主题解析 / 地址参数优先 / 存储读写 / 异常回退
  与 `data-theme` 切换；
  `src/session.test.ts` / `src/session-remember.test.ts` 覆盖自动认证只发 fixed 份额、
  失败清除且不重试与手动勾选保存 / 不勾清除；`src/h265.test.ts` 覆盖 H.265 能力识别与缺失 / 异常回退，
  `session-remember.test.ts` 验证认证消息按能力带 / 不带 `h265: true`；`src/session-reconnect.test.ts` 覆盖通话中信令掉线
  的退避重连（原设备身份重新注册、`session-active`、`onSignalLost` / `onSignalingBack`）与 `notifyOnline` 立刻重连）；
  根 `pnpm test` 也会带上这个工程。

## 涉及文件

- `apps/desk-web/index.html`、`viewer.html`
- `apps/desk-web/src/main.ts`、`viewer-main.ts`、`session.ts`、`session.test.ts`、`session-remember.test.ts`、
  `session-reconnect.test.ts`、`bridge.ts`、`history.ts`、`history.test.ts`、`passwords.ts`、`passwords.test.ts`、`touch.ts`、
  `keyboard.ts`、`quick-actions.ts`、`quick-actions.test.ts`、
  `h265.ts`、`h265.test.ts`、
  `spake2.ts`、`spake2.test.ts`、`theme.ts`、`theme.test.ts`、`theme.css`、`viewer-extra.css`、`landing.css`
- `apps/desk-web/vite.config.ts`、`vitest.config.ts`、`package.json`
- `apps/desk-web/android/settings.gradle`、`build.gradle`、`gradle.properties`、`app/build.gradle`、
  `app/src/main/AndroidManifest.xml`、`app/src/main/java/com/muyian/deskweb/MainActivity.java`、
  `app/src/main/res/values/strings.xml`、`app/src/main/res/mipmap-anydpi-v26/ic_launcher.xml`、
  `app/src/main/res/drawable/ic_launcher_foreground.xml`、`app/src/main/res/drawable/ic_launcher_background.xml`
- 复用：`apps/desktop/src/renderer/src/remote-viewer/{viewer.js,rtc-common.js,i18n.js,viewer.css}`；其中
  `viewer.js` 的键盘捕获在原子上加了一条：焦点在 `input` / `textarea` / `contenteditable` 时按键留给本机输入框
  （手机输入面板要用），右键菜单放行 `input` / `textarea`；另加 `ppdesk-type-text` 事件监听（手机输入面板「发送」→ ctrl `type`）
  与 `input-caps` 能力处理；`client` 消息带视口 `vw` / `vh` / `dpr`。
- 被控端配套：`apps/desktop/src-tauri/crates/ppdesk-core/src/session.rs`（`valid_peer_platform`、
  `Host` 记录 auth 的 `h265` 并随 `HostStart` 下发）、`apps/desktop/src-tauri/crates/ppdesk-core/src/lan.rs`（平台字段）、
  `apps/desktop/src-tauri/crates/ppdesk-host/src/session.rs`（`select_video_codec`：默认 H.264 兜底，声明能力且有硬件 HEVC 才 H.265；
  `client` 的视口经 `mobile_wide_cap` 判定是否放宽上限）、`apps/desktop/src-tauri/crates/ppdesk-host/src/abr.rs`
  （`viewport_display_width`、`for_mobile_wide`）
