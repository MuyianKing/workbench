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
- **浏览器侧不存会话密钥材料之外的持久状态**：只把信令服务器下发的 `deviceId` / `deviceKey` 与服务器地址
  存 `localStorage`；会话密钥、challenge 的 `ys`、`nonce` 只在当前页面内存里。
- **网页版只走公网信令**：浏览器拿不到 UDP 43789 局域网发现与原始 TCP，局域网直连不在本应用范围；
  没有局域网发现列表，入口页只支持手输 9 位设备 ID。
- **默认以手机 / 浏览器身份注册**（`platform` 为 `android` / `ios`；UA 不是 iOS 时默认 `android`），
  这样被控端会触发移动端码率上限（`client mobile:true`）并固定用 H.264 兜底（见
  [remote-desk.md](remote-desk.md)）。可用 `?platform=` 覆盖。
- **哈希优先 WebCrypto、无安全上下文退回纯 JS**：`crypto.subtle` 只在安全上下文（`localhost` / `https`）可用；
  局域网 `http://<ip>` 打开时自动退回 `spake2.ts` 内置的纯 JS SHA-256 / SHA-512 / HMAC-SHA-256
  （常量由素数根公式在启动时算出，单测与 `node:crypto` 对拍）。
- **最小版不做的能力**：图片 / 文件剪贴板同步（不提供 `ED.clipProbe` 等，`viewer.js` 会自动降级；文字剪贴板仍可用）、
  发送文件（不提供 `ED.pickFiles`）、拖拽发送、长按右键、虚拟键盘、`requireConfirm` 的记住密码
  （`remember` 参数忽略）与自动认证。接收对方发来的文件会走浏览器下载。

## 实现

- 入口页 `index.html` + `src/main.ts`：输入 9 位设备 ID（自动按 3-3-3 格式化）与信令服务器地址（默认
  `wss://www.muyian.top`，存 `localStorage` 的 `desk-web.server`），提交后跳
  `viewer.html?peerId=<9位>&server=<编码后的地址>`。
- 会话页 `viewer.html` + `src/viewer-main.ts`：设置 `window.__PPDESK_BOOT__`，按序动态 import
  `@viewer/i18n.js` → `@viewer/rtc-common.js`，挂 `window.ppdesk`（`src/bridge.ts`），再 import
  `@viewer/viewer.js`，最后 `session.start()` 打开信令连接。`src/touch.ts` 在触屏设备上把 `#video` 的
  单指触摸合成 `mousemove` / `mousedown` / `mouseup`（按下延迟 80ms 或拖动超 6px 才按下，避免双指捏合误点）；
  双指捏合把本地画面放大 1~5 倍并可双指平移（只改 `#video` 的 CSS `transform`，不发远端指令；缩放后
  `viewer.js` 用 `getBoundingClientRect()` 做的坐标映射与远端光标位置自动对齐，非流式/转屏时复位）。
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
  - `submitCode` 用 `spake2.ts` 的 `viewerRespond` 计算 `xs` / `tags` 后发 `auth`；`ended` 发 `bye` 保留
    「已结束」页面（`重新连接` 重载本页）；`close` 发 `bye` 后回入口页。
  - 通话中信令 WebSocket 掉线按 1s → 10s 指数退避自动重连（带已保存的 `deviceId` / `deviceKey` 重新注册，
    已建立的会话再发 `session-active`），首次断开经 `onSignalLost` 通知页面；非 active 阶段掉线照旧按
    `server-offline` 结束。桌面版的信令重连由 Rust 信号客户端负责，这里只补网页版。
- 断线重连（浏览器没有桌面原生版的本机地址变化通知）：`viewer-main.ts` 用 `online` / `offline` 与
  `visibilitychange`（回到前台，含锁屏解锁、切回应用）派发与原生同形的 `ppdesk-net-changed`，
  `viewer.js` 据此显示「网络中断，正在重新连接…」/ 本机无网卡片。网页版（`backToMainOnEnd === false`）
  断线超过 `AUTO_RECONNECT_MS`（20s）仍在线就整条会话重载重连（同「重新连接」按钮，10 分钟内最多 2 次），
  桌面版仍只在本机网络确实变过时做；网页版不存密码，重载后仍要重新输入验证码 / 密码。
- `src/bridge.ts`：`window.ppdesk`（`ED`）的浏览器实现：`getSession` / `submitCode` / `sendSignal` /
  `onSignal` / `close` / `ended` / `setTitle` / `rememberDevice` / `setFullScreen` / `isFullScreen` /
  `onWindowFocus` / `readClipboard` / `writeClipboard` / `fileRecv*`（内存收集后触发浏览器下载）。
  `backToMainOnEnd` 为 `false`，对端结束时停在「已结束」卡片而不是关闭页面。
- 被控端配套：`ppdesk-core` 的 `valid_peer_platform` 与 LAN 解析接受 `android` / `ios`；被控端
  `Session::start` 在控制端平台是 `android` / `ios`（或未知空平台）时固定选 H.264 兜底。

## Android 打包（WebView 壳）

- 工程在 `apps/desk-web/android/`：纯 Java 的最小 `Activity` + `WebView`（不引 AndroidX / Compose / Kotlin 运行时），
  `applicationId` 为 `com.muyian.deskweb`，`minSdk 26` / `compileSdk 36` / `targetSdk 36`。
- **资源加载**：Gradle 的 `assets.srcDirs` 直接指向 `apps/desk-web/dist`（构建 APK 前先跑
  `pnpm -F @workbench/desk-web build`，不复制文件）；页面入口是 `https://appassets.local/index.html`，
  `MainActivity` 的 `WebViewClient.shouldInterceptRequest` 把该域名的请求从 assets 返回（等价
  `WebViewAssetLoader`，不引入额外依赖）。用 https 本地源是为了让页面处于安全上下文，`localStorage` /
  WebCrypto / WebRTC 都正常；`shouldOverrideUrlLoading` 只放行这个本地源。
- WebView 设置：JS、DOM storage、`setMediaPlaybackRequiresUserGesture(false)`（`<video muted autoplay>` 能播）、
  禁缩放/禁文件访问；debug 构建开 `setWebContentsDebuggingEnabled(true)`。权限只申请 `INTERNET` 与
  `ACCESS_NETWORK_STATE`，`usesCleartextTraffic="false"`（只走 `wss://` / https）。
- 全屏：`WebChromeClient.onShowCustomView` / `onHideCustomView` 切换全屏视图；转屏不重建 Activity
  （`configChanges`），避免会话被重载；`FLAG_KEEP_SCREEN_ON` 会话期间不锁屏。Android 15+ 强制 edge-to-edge，
  `MainActivity` 给根容器按 `systemBars | displayCutout | ime` 的 insets 设 padding，否则页面顶部（收起后的
  工具栏把手）会落在状态栏下面点不到（`@media (pointer: coarse)` 下把手加大到 88×28，见 `src/viewer-extra.css`）。
- **签名**：当前只打 debug APK（Android Debug 证书，可直接安装）；正式分发需自行配 release 签名。WebView
  不处理 `blob:` 下载（对方发来的文件接收在浏览器里可用，在 Android 壳里暂不落盘）。
- 构建：`pnpm -F @workbench/desk-web build` 后，在 `apps/desk-web/android/` 下跑 `gradle assembleDebug`
  （首次需联网拉 AGP 依赖，产物在 `app/build/outputs/apk/debug/app-debug.apk`；Gradle 产物已加入 `.gitignore`）。

## 运行与验证

- 开发：`pnpm -F @workbench/desk-web dev`（默认端口 5275，Vite 直接把上游 viewer 文件打进产物）。
- 构建：`pnpm -F @workbench/desk-web build`（产物在 `apps/desk-web/dist/`，已忽略）。
- 单测：`pnpm -F @workbench/desk-web test`（`src/spake2.test.ts` 跑 `auth-vectors.json` 全部向量）；
  根 `pnpm test` 也会带上这个工程。

## 涉及文件

- `apps/desk-web/index.html`、`viewer.html`
- `apps/desk-web/src/main.ts`、`viewer-main.ts`、`session.ts`、`bridge.ts`、`touch.ts`、`spake2.ts`、`spake2.test.ts`、
  `viewer-extra.css`
- `apps/desk-web/vite.config.ts`、`vitest.config.ts`、`package.json`
- `apps/desk-web/android/settings.gradle`、`build.gradle`、`gradle.properties`、`app/build.gradle`、
  `app/src/main/AndroidManifest.xml`、`app/src/main/java/com/muyian/deskweb/MainActivity.java`、
  `app/src/main/res/values/strings.xml`、`app/src/main/res/drawable/ic_launcher.xml`
- 复用（不改）：`apps/desktop/src/renderer/src/remote-viewer/{viewer.js,rtc-common.js,i18n.js,viewer.css}`
- 被控端配套：`apps/desktop/src-tauri/crates/ppdesk-core/src/session.rs`（`valid_peer_platform`）、
  `apps/desktop/src-tauri/crates/ppdesk-core/src/lan.rs`（平台字段）、
  `apps/desktop/src-tauri/crates/ppdesk-host/src/session.rs`（移动 / 浏览器控制端 H.264 兜底）
