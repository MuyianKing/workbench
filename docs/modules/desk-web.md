# 网页控制端（desk-web）

C 方案最小版远程控制端：浏览器 / WebView 里直接跑桌面渲染层的上游 `viewer.js`，用 WebSocket 信令 +
WebCrypto SPAKE2 / `fmac` + 浏览器原生 `RTCPeerConnection` 连 Workbench 被控端。只做远程控制端（viewer）。

## 约束

- **复用上游控制端脚本**：`apps/desk-web` 通过 Vite 别名 `@viewer` 直接打包
  `apps/desktop/src/renderer/src/remote-viewer/` 的 `viewer.js`、`rtc-common.js`、`i18n.js`、`viewer.css`，
  不在本应用里复制或改写它们；`viewer.html` 是桌面 `remote-viewer.html` 的 DOM 副本（脚本入口改成本应用的
  `src/viewer-main.ts`）。改上游交互或 DOM 时两处要同步。
- **协议与安全逻辑原样复用**：`src/spake2.ts` 是 `ppdesk-auth` 的逐函数移植（SPAKE2 常量、`Ctx` 拼接顺序、
  `fmac` 的 SDP 指纹排序规则），必须与 `apps/desktop/src-tauri/testdata/auth-vectors.json` 字节级一致；
  改协议字段或跳过校验会连不上 / 破坏中间人防护。改动后跑 `pnpm -F @workbench/desk-web test` 对拍。
- **浏览器侧只存连接所需的最小持久状态**：`localStorage` 只放信令服务器下发的 `deviceId` / `deviceKey`、
  服务器地址、连接历史（设备 ID、对方主机名 / 平台、最后连接时间）与「记住密码」保存的固定密码
  （`desk-web.passwords`，设备 ID → 固定密码，明文 JSON，仅用于下次自动认证）；会话密钥、challenge 的
  `ys`、`nonce` 只在当前页面内存里。固定密码没有系统加密，删连接记录 / 清空历史时一并清除。
- **网页版只走公网信令**：浏览器拿不到 UDP 43789 局域网发现与原始 TCP，局域网直连不在本应用范围；
  没有局域网发现列表，入口页只支持手输 9 位设备 ID 或点连接历史直接连接。
- **默认以手机 / 浏览器身份注册**（`platform` 为 `android` / `ios`；UA 不是 iOS 时默认 `android`），
  这样被控端会触发移动端码率上限（`client mobile:true`）并固定用 H.264 兜底（见
  [remote-desk.md](remote-desk.md)）。可用 `?platform=` 覆盖。
- **哈希优先 WebCrypto、无安全上下文退回纯 JS**：`crypto.subtle` 只在安全上下文（`localhost` / `https`）可用；
  局域网 `http://<ip>` 打开时自动退回 `spake2.ts` 内置的纯 JS SHA-256 / SHA-512 / HMAC-SHA-256
  （常量由素数根公式在启动时算出，单测与 `node:crypto` 对拍）。
- **最小版不做的能力**：图片 / 文件剪贴板同步（不提供 `ED.clipProbe` 等，`viewer.js` 会自动降级；文字剪贴板仍可用）、
  发送文件（不提供 `ED.pickFiles`）、拖拽发送、长按右键。接收对方发来的文件会走浏览器下载。

## 实现

- 入口页 `index.html` + `src/main.ts`：输入 9 位设备 ID（自动按 3-3-3 格式化）与信令服务器地址（默认
  `wss://www.muyian.top`，存 `localStorage` 的 `desk-web.server`），提交后跳
  `viewer.html?peerId=<9位>&server=<编码后的地址>`。下方「连接历史」按最后连接时间倒序列最近 20 台设备
  （`src/history.ts`，存 `desk-web.history`：设备 ID / 主机名 / 平台 / 最后连接时间，按 ID 去重，坏数据条目
  忽略），点一条即按当前服务器地址直接跳会话页连接；每条右侧 `×` 删单条（同时清掉该设备已保存的固定密码）、
  「清空」点一次变「确认清空？」、3 秒内再点一次整份清空（同时清掉全部已保存密码）；`pageshow` / `storage`
  时重新渲染。历史只在验证码通过后写入（`viewer.js` 调 `ED.rememberDevice`，经 `bridge.ts` 落盘）。
- 会话页 `viewer.html` + `src/viewer-main.ts`：设置 `window.__PPDESK_BOOT__`，按序动态 import
  `@viewer/i18n.js` → `@viewer/rtc-common.js`，挂 `window.ppdesk`（`src/bridge.ts`），再 import
  `@viewer/viewer.js`，最后 `session.start()` 打开信令连接。`src/touch.ts` 在触屏设备上做触控板式鼠标：
  独立指针（`#touch-cursor`）始终显示在远端画面上（进入流式默认居中），单指滑动手指向哪滑多少，指针就按屏幕位移
  移动多少（相对移动、不与手指重合；缩放后按变换后的画面尺寸换算，视觉仍是 1:1）；单指短按在当前指针位置左键
  单击（按间隔发 `detail` 2/3），单指按住约 360ms 后按下左键进入拖动、移动手指拖动、抬手松开；单指划过 6px
  只移动指针不点击；双指轻点（未移动、<400ms）在当前指针位置右击；双指捏合 / 平移把本地画面放大 1~5 倍
  （只改 `#video` 的 CSS `transform`，不发远端指令；`viewer.js` 用 `getBoundingClientRect()` 做的坐标映射与
  远端光标位置自动对齐，非流式/转屏时复位）。远端自己移动鼠标时上游更新 `#remote-cursor` 的 `transform`，
  `touch.ts` 把本机指针同步过去并隐藏上游箭头（`body.touch-input`），全程只显示一个指针。
  触屏下工具栏线路详情（`#tb-stats` 的 `.net-pop`）改为点击切换 `.open`、点别处 / 工具栏收起 / 离开流式时收起，
  `viewer-extra.css` 在 `(pointer: coarse)` 下关掉对应的 `:hover` 弹出与 `.sub:hover > .menu`（触屏没有鼠标离开，
  纯 `:hover` 会粘住关不掉）。
- 键盘输入面板 `src/keyboard.ts`：触屏设备在页面右侧插入可收起的竖排工具栏 `#side-toolbar`（从上到下：
  退格按钮 `#btn-backspace`、键盘图标 `#btn-osk`、收起把手 `#side-toolbar-toggle`；收起后只剩把手），点键盘图标
  打开底部 `#osk` 面板时右侧工具栏自动收起，面板下方「收起」按钮可关闭面板（同时收起系统输入法）。面板不压缩
  画面，上面的文本框唤起手机系统输入法（中文 / 英文切换、候选词、长按退格都交给输入法），文本框随内容自动长高
  （最高 42vh）完整预览要发送的文字；输入框下方只留一排状态提示、「收起」与「发送」，输入框上方不放其他
  操作。右侧工具栏的退格按钮在 `window` 上合成 `Backspace` 的 `keydown` / `keyup`
  走 `viewer.js` 转发到对方焦点输入框，专门用于删除对方输入框里的字，长按 420ms 后每 70ms 连发，不抢输入框焦点；
  点「发送」时把文字写进系统剪贴板（Android 壳的 `window.DeskNative`，浏览器走 `navigator.clipboard`），
  由 `bridge.ts` 读剪贴板时派发的 `desk-web:clipboard-read` 事件确认 `viewer.js` 已把 `clip` 发往被控端，
  等 320ms 后在当前指针位置合成 Ctrl+V（`kd`/`ku`）粘贴，成功后清空文本框；剪贴板同步关闭 / 超时 / 读回内容
  不一致时在状态位提示。面板与右侧工具栏均为不透明纯黑底（无毛玻璃）；右侧收起后的竖条把手与顶部收起把手同款
  （52×16 / 16×52、纯黑底、同一边框与投影、14px 箭头）；右侧工具栏的收起把手可上下拖动调整纵向位置（位置按占屏高
  比例存 `localStorage` 的 `desk-web.sideRailY`，收起 / 展开 / 转屏后按比例重新摆位，拖动超过 6px 算拖动、否则算
  点击展开 / 收起）；离开流式时面板自动收起。
- `src/session.ts`（`RemoteSession`）：
  - 连 `wss://` 信令服务器：打开即 `register {name, platform, version, deviceId?, deviceKey?}`，收到
    `registered` 保存 `deviceId` / `deviceKey`、记录 `iceServers`（及 `iceTtl` 到期前发 `ice-refresh`），
    然后发 `connect {targetId, connId}`；每 10s 发 `ping`。
  - 收 `signal.data`：`challenge` 存 `nonce` / `ys` 并交给 viewer 显示验证码框；`auth-result` 用
    `viewerFinish` 校验 `confirm` 后才置为 active 并回 `session-active`；`offer` 用会话密钥 K 校验 `fmac`
    后才交给 viewer（失败发 `bye insecure`）；`ice` / `toast` / `hangup` 透传；server 的
    `connect-error` / `relay-full` / `bye` / `kicked` 转成 viewer 的 `kind`。
  - 收 viewer 的 `sendSignal`：`answer` 用 K 计算 `fmac` 后发 `signal`；`relay` 转
    `session-relay`；`hangup` / `ice` / `renegotiate` / `punch` 按 active 门槛转发。
  - `submitCode(code, remember)` 用 `spake2.ts` 的 `viewerRespond` 计算 `xs` / `tags` 后发 `auth`；`ended` 发
    `bye` 保留「已结束」页面（`重新连接` 重载本页）；`close` 发 `bye` 后回入口页。
  - 记住密码 / 自动认证（与桌面控制端同规则）：`challenge` 里若有固定密码份额（`ys.fixed`）、本机存着该设备的
    固定密码且本会话还没自动试过，就先发 `challenge {autoAuth: true}` 给 viewer（界面显示正在用保存的密码连接），
    随即用 `viewerRespond` 只回应 `fixed` 份额；失败 `bad-code` 时清掉保存的密码并在 `auth-result` 带
    `savedInvalid: true`，本会话不再自动重试。手动提交成功后按 `rememberDecision(remember, via, matched)` 处理
    （只保存经 confirm 校验的固定密码；没勾就清除；临时验证码不动），`auth-result` 回 `pwSaved` / `autoAuth`。
  - `src/passwords.ts`：固定密码存取（`desk-web.passwords`，按 9 位设备 ID 索引）与 `rememberDecision`
    （逐条对齐 Rust `ppdesk_auth::remember_decision`）。
  - 通话中信令 WebSocket 掉线按 1s → 10s 指数退避自动重连（带已保存的 `deviceId` / `deviceKey` 重新注册，
    已建立的会话再发 `session-active`），首次断开经 `onSignalLost` 通知页面；非 active 阶段掉线照旧按
    `server-offline` 结束。桌面版的信令重连由 Rust 信号客户端负责，这里只补网页版。
- 断线重连（浏览器没有桌面原生版的本机地址变化通知）：`viewer-main.ts` 用 `online` / `offline` 与
  `visibilitychange`（回到前台，含锁屏解锁、切回应用）派发与原生同形的 `ppdesk-net-changed`，
  `viewer.js` 据此显示「网络中断，正在重新连接…」/ 本机无网卡片。网页版（`backToMainOnEnd === false`）
  断线超过 `AUTO_RECONNECT_MS`（20s）仍在线就整条会话重载重连（同「重新连接」按钮，10 分钟内最多 2 次），
  桌面版仍只在本机网络确实变过时做；重载后临时验证码仍要重新输入，记住的固定密码会自动认证。
- `src/bridge.ts`：`window.ppdesk`（`ED`）的浏览器实现：`getSession` / `submitCode` / `sendSignal` /
  `onSignal` / `close` / `ended` / `setTitle` / `setFullScreen` / `isFullScreen` /
  `onWindowFocus` / `readClipboard` / `writeClipboard` / `fileRecv*`（内存收集后触发浏览器下载）；
  `rememberDevice` 把设备记进连接历史。`backToMainOnEnd` 为 `false`，对端结束时停在「已结束」卡片而不是关闭页面。
  剪贴板优先走 Android 壳注入的 `window.DeskNative`（系统剪贴板同步读写），没有时退回 `navigator.clipboard`；
  每次 `readClipboard` 结束后派发 `desk-web:clipboard-read`（detail 带 `ok` / `text`），供输入面板在同步发出后
  安排粘贴。
- 被控端配套：`ppdesk-core` 的 `valid_peer_platform` 与 LAN 解析接受 `android` / `ios`；被控端
  `Session::start` 在控制端平台是 `android` / `ios`（或未知空平台）时固定选 H.264 兜底。

## Android 打包（WebView 壳）

- 工程在 `apps/desk-web/android/`：纯 Java 的最小 `Activity` + `WebView`（不引 AndroidX / Compose / Kotlin 运行时），
  `applicationId` 为 `com.muyian.deskweb`，`minSdk 26` / `compileSdk 36` / `targetSdk 36`。
- **资源加载**：Gradle 的 `assets.srcDirs` 直接指向 `apps/desk-web/dist`（构建 APK 前先跑
  `pnpm -F @workbench/desk-web build`，不复制文件）；页面入口是 `https://appassets.local/index.html`，
  `MainActivity` 的 `WebViewClient.shouldInterceptRequest` 把该域名的请求从 assets 返回（等价
  `WebViewAssetLoader`，不引入额外依赖）。用 https 本地源是为了让页面处于安全上下文，`localStorage` /
  WebCrypto / WebRTC 都正常；`shouldOverrideUrlLoading` 只放行这个本地源。另通过
  `addJavascriptInterface(new ClipboardBridge(), "DeskNative")` 暴露系统剪贴板读写（`getClipboardText` /
  `setClipboardText`，在 UI 线程同步执行），供 `bridge.ts` 的剪贴板与输入面板「发送」使用。
- WebView 设置：JS、DOM storage、`setMediaPlaybackRequiresUserGesture(false)`（`<video muted autoplay>` 能播）、
  禁缩放/禁文件访问；debug 构建开 `setWebContentsDebuggingEnabled(true)`。权限只申请 `INTERNET` 与
  `ACCESS_NETWORK_STATE`，`usesCleartextTraffic="false"`（只走 `wss://` / https）。
- 全屏：`WebChromeClient.onShowCustomView` / `onHideCustomView` 切换全屏视图；转屏不重建 Activity
  （`configChanges`），避免会话被重载；`FLAG_KEEP_SCREEN_ON` 会话期间不锁屏。壳层按视频播放器形态做沉浸全屏：
  `LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES`（API 28+）+ API 30+ `setDecorFitsSystemWindows(false)` / 旧版
  `SYSTEM_UI_FLAG_LAYOUT_*` 让画面铺到挖孔/圆角后面，并用 `WindowInsetsController`（旧版 `SYSTEM_UI_FLAG_IMMERSIVE_STICKY`）
  隐藏状态栏与导航栏、边缘滑动临时呼出（`onWindowFocusChanged` / `onResume` / `onConfigurationChanged` 重应用）。
  `root` 只按 `ime()` 底部留白（键盘弹出时抬到键盘上方），不再给系统栏或挖孔垫常驻 padding；
  挖孔安全边距通过 `onApplyWindowInsets` 以 CSS 变量 `--safe-top/right/bottom/left` 注入页面（`onPageFinished`
  重注入），网页浮层（工具栏与收起把手、流程卡片、toast、banner、文件传输等，见 `src/viewer-extra.css`、
  `src/landing.css`）按 `--safe-*` 内缩（浏览器里回退 `env(safe-area-inset-*)`，两个 HTML 都带
  `viewport-fit=cover`），远程画面本身保持满屏不避让。
- **签名**：当前只打 debug APK（Android Debug 证书，可直接安装）；正式分发需自行配 release 签名。WebView
  不处理 `blob:` 下载（对方发来的文件接收在浏览器里可用，在 Android 壳里暂不落盘）。
- 构建：`pnpm -F @workbench/desk-web build` 后，在 `apps/desk-web/android/` 下跑 `gradle assembleDebug`
  （首次需联网拉 AGP 依赖，产物在 `app/build/outputs/apk/debug/app-debug.apk`；Gradle 产物已加入 `.gitignore`）。

## 运行与验证

- 开发：`pnpm -F @workbench/desk-web dev`（默认端口 5275，Vite 直接把上游 viewer 文件打进产物）。
- 构建：`pnpm -F @workbench/desk-web build`（产物在 `apps/desk-web/dist/`，已忽略）。
- 单测：`pnpm -F @workbench/desk-web test`（`src/spake2.test.ts` 跑 `auth-vectors.json` 全部向量；
  `src/history.test.ts` 覆盖连接历史的去重 / 排序 / 上限 / 坏数据与删改；`src/passwords.test.ts` 覆盖
  `rememberDecision` 与固定密码存取；`src/session.test.ts` / `src/session-remember.test.ts` 覆盖自动认证
  只发 fixed 份额、失败清除且不重试与手动勾选保存 / 不勾清除）；根 `pnpm test` 也会带上这个工程。

## 涉及文件

- `apps/desk-web/index.html`、`viewer.html`
- `apps/desk-web/src/main.ts`、`viewer-main.ts`、`session.ts`、`session.test.ts`、`session-remember.test.ts`、
  `bridge.ts`、`history.ts`、`history.test.ts`、`passwords.ts`、`passwords.test.ts`、`touch.ts`、`keyboard.ts`、
  `spake2.ts`、`spake2.test.ts`、`viewer-extra.css`、`landing.css`
- `apps/desk-web/vite.config.ts`、`vitest.config.ts`、`package.json`
- `apps/desk-web/android/settings.gradle`、`build.gradle`、`gradle.properties`、`app/build.gradle`、
  `app/src/main/AndroidManifest.xml`、`app/src/main/java/com/muyian/deskweb/MainActivity.java`、
  `app/src/main/res/values/strings.xml`、`app/src/main/res/drawable/ic_launcher.xml`
- 复用：`apps/desktop/src/renderer/src/remote-viewer/{viewer.js,rtc-common.js,i18n.js,viewer.css}`；其中
  `viewer.js` 的键盘捕获在原子上加了一条：焦点在 `input` / `textarea` / `contenteditable` 时按键留给本机输入框
  （手机输入面板要用），右键菜单放行 `textarea`。
- 被控端配套：`apps/desktop/src-tauri/crates/ppdesk-core/src/session.rs`（`valid_peer_platform`）、
  `apps/desktop/src-tauri/crates/ppdesk-core/src/lan.rs`（平台字段）、
  `apps/desktop/src-tauri/crates/ppdesk-host/src/session.rs`（移动 / 浏览器控制端 H.264 兜底）
