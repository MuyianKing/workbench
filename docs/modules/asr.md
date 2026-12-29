# 语音识别（asr）

全局热键驱动的语音转文字：按一下开始录本机麦克风，再按一下停止，整段文本写进系统剪贴板。识别走**腾讯云实时语音识别
WebSocket V2**（`wss://asr.cloud.tencent.com/asr/v2/<appid>`），是唯一用 WebSocket、也是唯一发用户音频的一条出口。
**默认关闭**，设置 → 语音 里打开并配好热键才注册；关着时这条出口不连网。

原来独立项目 `whisper-service`（本地 Qwen3-ASR / 834MB 模型）已弃用，本模块与它无关，也不碰它的代码。

## 约束

- 默认关闭；开关存 `settings.asrEnabled`（`false`），只有开了才把 `asrHotkey` 注册成全局热键（与其它两条一起整批注册）。
- 凭据（AppID / SecretId / SecretKey）**从 `oauth.local.json` 的 `asr` 段读**（`build.rs` 编译期内嵌，见 oauth.rs 的 `AsrConfig`）：`appid` / `secretId` / `secretKey`，可选 `engine`（默认 `16k_zh`）、可选 `hotwords`（热词数组，
  格式与规则见「凭据与签名」）。不写数据文件、不进仓库、
  不随包分发、不回渲染层、不读密码库里那条「腾讯语音识别」。缺项或为空则热键不生效、弹通知让填 `oauth.local.json` 的 `asr`。
  填完必须**重新构建**才生效（`oauth.local.json` 是 build script 的输入，cargo 会检测到变更重编）。
- 录音采集与 WSS 全在 Rust：**触发时窗口可能在后台**，渲染层 `getUserMedia` 用不了；也不改 CSP `connect-src`。
- 出口白名单钉死 `asr.cloud.tencent.com` 一个主机；只发用户按下热键之后说出的音频，无账号体系、无遥测、不留历史。
- 音频格式 16kHz / 16bit / mono PCM，40ms 一帧（1280 字节）= 1:1 实时率，太快会触发腾讯云 4008/4000 错误。
- 签名是 `Base64(HmacSha1(签名原文, SecretKey))`，签名原文 = 不含协议的 URL + 除 `signature` 外参数按字典序拼接（见实现）。
- 增量文本经 `asr:text` 事件回传；完成写剪贴板（复用 `clipboard.rs::write_text`）后发 `asr:done`（成功不弹提示），失败发 `asr:error` 并弹系统通知。
- 为这条出口**知情新增**了 `tungstenite`(`native-tls`) / `sha1` / `hmac` 三个编译单元——AGENTS.md「不新增编译单元」的
  知情例外之一（与邮箱 TLS、应用内更新、远程协助并列，见 AGENTS.md 第 1 节）。相比本地 ASR 要带 1.9GB 模型，这里只增加约 1~2MB，不据此推广到别的模块。

## 为什么用云端而不是本地模型

项目曾评估本地 Whisper / Qwen3-ASR：模型量化后 834MB~1.9GB，进安装包基本 1:1（约 100 倍体积）；且按 AGENTS.md 的依赖
约束，`whisper-rs` / `candle` / `ort` 都要新拉整套推理栈。云端方案把体积代价压到几百 KB 级，代价是唯一一条发用户音频的
出口——因此做成默认关 + 配置文件显式配置（构建期内嵌、不进仓库），并在 [privacy.md](../privacy.md) 里登记。

## 会话流程

1. 热键按下：`asr::toggle` 走三态状态机 `AsrState`（`Idle → Recording → Finalizing → Idle`）：
   Idle 按一下开始、Recording 按一下发停止信号并进 Finalizing、Finalizing 期间再按直接拒绝
   （「上一轮还在收尾」）。**这个状态是必需的**：早先把 active 直接置空，用户停止后立刻再点开始，
   就在旧 waveIn 设备还没关干净时又 `waveInOpen`，Windows 上第二次开麦直接挂死——踩过一次。
   会话线程收尾时**先 drop 麦克风（关设备）再清回 Idle**，确保下一轮设备是干净的；单测
   `phase_machine_allows_second_session_only_after_finish` 钉住这个时序。
   前端「语音测试」停止后也做 1.2s 冷却，避免用户抢在收尾前连点。
2. 读内嵌配置（oauth.rs 的 `asr_config()`）；`asr_audio::Capture::start` 打开默认输入设备（waveIn，`CALLBACK_FUNCTION`，4 帧环形缓冲），
   回调每 40ms 把 PCM 经 mpsc 送出。**WAVEHDR 数组必须在 prepare 前用 `Box<[WAVEHDR]>` 固定住地址**：winmm 记住的是
   header 的指针，早先版本用循环里的栈变量，回调里 `waveInAddBuffer` 解引用失效栈地址会直接把进程搞崩
   （native 访问违规，不进 panic.log，表现为「点一下程序就退出」）——踩过一次，别改回去。
3. 开 WSS：`build_url` 生成 voice_id（UUID）、timestamp（当前秒）、expired（+1 小时）、nonce（UUID 低 30 位），
   配了热词再带 `hotword_list`；按字典序拼签名原文并 HMAC-SHA1+Base64，`&signature=<urlencoded>` 附在查询串末尾。
4. 单线程循环持有 WebSocket：底层 TCP 设 100ms 读超时，读超时返回时回去把 mpsc 里攒的音频帧发完；
   收到文本帧解析 JSON——**标准引擎 `16k_zh` 的结果是 `result.voice_text_str`（从句子开头到当前的累积文本）+
   `result.index`（句号）+ `result.slice_type`（0 开始 / 1 中间 / 2 结束带标点）**；说话人分离引擎才是
   `sentences[].sentence` + `sentence_id`。两种都收进 BTreeMap（同 id 的新文本覆盖旧的），拼起来 emit `asr:text`，
   并把新增尾部 SendInput 打到当前焦点输入框（见第 6 点）。
   见 `final:1` 或 Close 结束。看见停止信号就发 `{"type":"end"}`，继续收尾直到 final（最多等 20 秒）。
   **踩过的坑**：早先只解析 `sentences`，标准引擎根本不发这个字段，导致「边说边不出字」——真实返回要用
   `result.voice_text_str`。多句行为已用两句带停顿的 TTS 音频实测（原始序列，打字单测的测试向量就来自它）：
   `index` 按 VAD 分句递增（0→1），`voice_text_str` 句内累积（"你好"→"你好我是木"→"你好我是穆易安"→
   定稿"你好，我是穆易安。"），**中间态与定稿都会修正已出的字**（木→穆、先→想、插标点）。
5. 收尾：`clipboard::write_text` 写完整文本进剪贴板（与实时输入并存），emit `asr:done`；
   **成功不弹任何提示**（字已打进输入框、也在剪贴板，再提示就是噪音），只有失败才 emit `asr:error`
   并弹系统通知。`Capture::stop()` + Drop 停采、复位、关设备。
6. **实时输入到输入框**（asr_typing.rs）：腾讯的 `voice_text_str` 是句内累积文本，但**中途会修正
   已出的字**（实测两句音频的原始序列："我先"→"我想当一"、"你好我是穆易安"→定稿
   "你好，我是穆易安。"——插标点+改误识）。早期版本只做尾部追加，定稿一插标点就被判成
   "改写"而整句重打，输入框满屏重复（踩过）。现行策略：每帧与本句已打文本求**公共前缀**，
   分叉处**退格重打**（`Typing::Correct{backspaces,text}` → VK_BACK × n + 重打），中途错字
   自动纠正，最终输入框与剪贴板一致；换句（index 变化）清零重打、不退格。逐字符 SendInput
   （`KEYEVENTF_UNICODE` + UTF-16 code unit，不依赖键盘布局）。SendInput 投到**当前前台窗口**，
   所以只有**用全局热键触发**且触发前光标已在目标输入框时，字才会打进那个框；从设置页
   「语音测试」按钮触发时焦点在设置窗口，字会打到那里（测试区仍能通过 `asr:text` 事件看到文字）。
7. **两种模式 + 悬浮指示窗**（asr_focus.rs / asr_indicator.rs + asr.html）：按下热键**开始录音那一刻**看键盘焦点在不在输入框，定死本次会话模式（中途切焦点不换）：
   - **模式 0（MODE_INPUT，焦点在输入框）**：维持原来的实时打字（`SendInput`），用户按 **Enter** 结束 —— Enter 由 `asr_focus.rs` 安装的 `WH_KEYBOARD_LL` 低级键盘钩子识别（`EnterHookGuard`），回调只置全局 `AtomicBool`，`run_session` 循环通过 `take_enter_pressed()` 读取后走 `toggle()` 的 Stop 分支（**必须走 toggle 推进 phase，否则状态卡在 Recording、热键再也呼唤不出来**）；不是轮询 `GetAsyncKeyState`（100ms 采样会漏掉短按）。两种模式下 Enter 都可结束；不吞按键（输入框多个换行无妨）。胶囊是 96×36 纯穿透（`set_ignore_cursor_events(true)`），声波 + 麦克风。
   - **模式 1（MODE_DISPLAY，焦点不在输入框）**：**完全不打字**，文字只进剪贴板 + 指示窗。窗口放大为 320×150：上方一枚**白色气泡**显示累积识别文字、气泡底部小三角指向胶囊（不显示「按什么键结束」的提示行——用户不要）；下方仍是绿色胶囊。写剪贴板成功后气泡收起、胶囊变成**绿底白字小提示「✓ 已复制到剪贴板」**（用户口径：绿底白字，不要浅绿底深字；也不要右下角系统通知），2s 后收窗。此模式下 `set_ignore_cursor_events(false)` 放行鼠标。
   - 焦点判定（asr_focus.rs）：优先 UI Automation（`GetFocusedElement` + `CurrentControlType == UIA_EditControlTypeId`，覆盖 Win32 编辑框 / Chromium / WebView2 / 微信自绘输入框）；UIA 可用且明确给出非编辑框（如页面文档 / 按钮）时直接判「不在输入框」，不再用类名兜底。UIA 失败或只拿到顶层 `Window` / `Pane` 外壳（页面树不可用）时回退 `GetGUIThreadInfo` 焦点子窗口类名白名单（`class_is_edit`，有单测），并把**顶层**的 Chromium 外壳窗 `Chrome_WidgetWin_1` 按输入框处理（`class_is_chromium_shell`）：360 极速浏览器等 Chromium 分支不向 UIA 暴露页面树，键盘焦点 HWND 就是顶层 `Chrome_WidgetWin_1` 本身，判不出页面里有没有输入框，按键由浏览器路由到当前聚焦的控件（页面无输入框时按键落空、文本仍在剪贴板）；WebView2 的 `Chrome_WidgetWin_1` 是子窗口，不套这条，仍由 UIA 判定。**尽力而为的启发式**：自绘且未暴露 UIA 的输入框判不出来；`focused(false)` 铁律不变（显示时不激活窗口，否则模式 0 的字打不进目标框），**绝不调 set_focus()**。
   - 指示窗铁律：预建隐藏窗 + show/hide 复用（`focused(false)`、窗口尺寸严格等于内容）；两种模式都把**胶囊中心钉在同一处**（模式 1 面板比胶囊高出的部分都向上长，见 `place_at` 与单测 `capsule_center_stays_same_in_both_modes`）。

   显隐全由 Rust 在 `toggle()` 的各出口直接调 show/hide，不经前端事件（避免 WebView 加载时机竞态）。**动画只由响度驱动（用户口径：理论上只和有没有在说话有关，别和判定耦合）**，
   形态是**声波**：竖条高度 = 真实响度振幅 × 正弦包络，相位由前端 rAF 连续滚动（隐藏窗浏览器自动暂停
   rAF），波从麦克风向两边流动；停顿（rms ≤0.2）缩回 3px 小圆点。数据链：`rms_level` 以 **0.1 精度**
   （0~1000）每帧存 `AsrState.level` → 前端**每 120ms invoke `asr_indicator_state` 轮询**（一次拿全
   响度 / 累积文字 / 模式 / 复制提示；请求-响应必达，**eval 和事件先后都在真机上不可靠，两次踩坑，跨窗口状态一律走 invoke 轮询**）→ EMA 平滑 →
   CSS 变量 `--lv`（真 rms）→ `--loud`（地板 0.2、饱和点 2.2，两数即灵敏度旋钮，按真机「响度采样」日志定标；
   压低饱和点让普通说话也接近满幅，否则波动太小看不出来）。竖条高度 = 3px 基线 + `--loud` ×
   (0.5+0.5·cos) × 30px，波谷贴回基线、波峰冲到 ~33px；相位由 rAF 以 ~10 rad/s 滚动（约 0.63s 一整波）。
   前端 EMA、相位均在组件内自足，Rust 不推事件。
   **精度坑**：`rms_level` 早期四舍五入成 0~100 整数，低增益麦克风（增益 55%）说话 RMS 只有 0.5~1.5，
   被舍成 0~1 甚至 0——识别照常出字（腾讯自己有 AGC）、动画层却拿不到振幅（真机踩过）。
   曾经在这条链路上加过 VAD（VoiceGate：预热学噪声底 + 相对倍数阈值 + 迟滞），gate 一度被写进
   `run_session` 的循环体里每 ~100ms 重建、永远喂不满预热，加上阈值判不出低增益人声，两层坑叠加 →
   胶囊全程安静。已整体删除：**指示窗不做语音活动判定，响度本身就是答案**。
   竖条每侧 5 根、宽 2px、间距 3px、两端 padding 各 9px（用户口径）。
   右侧用反序相位（3.6→0）镜像左侧（0→3.6），不用 `transform: scaleX(-1)`——变换走另一条栅格化路径，左右抗锯齿不一致。
   矩形判定 `rect_contains` 有负原点单测；尺寸逻辑像素、位置物理像素（缩放屏不错位）。

## 凭据与签名

- `oauth.local.json` 里 `asr` 段缺项 / 值为空时 `asr_config_state` 返回 `ready:false` 与原因，设置页「语音 → 凭据」如实显示。
- 签名原文（去掉 `wss://` 前缀）：`asr.cloud.tencent.com/asr/v2/<appid>?<字典序参数>`，**参数值用原始值**（热词里的中文 / `,` / `|`
  不编码）；HMAC-SHA1 用的是 SecretKey，结果做标准 Base64 后再 URL 编码（`+`→`%2B`、`/`→`%2F`、`=`→`%3D`）拼进 URL。
  **query 里每个参数值都要 `urlencode`**，否则热词那串会被握手截断、与签名对不上
  （单测 `build_url_encodes_hotwords_but_signs_raw_values` 钉住这两侧）。
- **热词**（`asr.hotwords`，可选字符串数组，如 `["node", "pnpm|11"]`）：`build_url` 拼成 V2 的 `hotword_list` 参数。
  腾讯硬规则：最多 128 个、单条 ≤30 个字符（按 UTF-8 计，即最多 10 个汉字）且不能含空格、权重只能 1~11（11 = 超级热词）
  或 100（同音强制替换，仅 `8k_zh` / `16k_zh`）；不带 `|权重` 的按普通热词 10 处理，不合规条目直接丢掉
  （一个坏条目会让整次识别报错）。热词不额外计费。它治的是「node / pnpm / typescript 被识别成中文」这类专有词，
  **不解决跨句上下文修正**。
- `engine_model_type` 默认 `16k_zh`（标准版，兼容性最好）。可选引擎与计费（[计费概述](https://cloud.tencent.com/document/product/1093/35686) 口径）：
  - `16k_zh`：标准引擎，**每月 5 小时免费额度只给它**。
  - 大模型 1.0：中英 `16k_zh_en`、电话 `8k_zh_large`、多语种 `16k_multi_lang`、英文 `16k_en_large`；
    **无免费额度**，实时识别预付费 4.5 元/小时（60 小时包 270 元）。
  - 大模型 2.0：`Hy-ASR-3.0-preview`（中英 + 20 种方言，官方写明带上下文感知；限制单次 5 分钟以内、仅 16k 单声道 PCM）；
    **无免费额度**，实时识别预付费 1 元/小时（60 小时包 60 元）。带 preview 字样，命名与可用性可能变，别写死。
  - 早先文档写的 `16k_zh_en_2.0` 在现行接口文档里**不存在**，照填会直接报错。
  - 后付费默认关闭：不开后付费又没买资源包时，切大模型引擎会调不通。

## 通道与事件

- `asr_config_state`：渲染层查询凭据是否齐全（设置页用）。
- `asr_toggle`：手动触发开始 / 停止（设置「语音测试」用，与全局热键同一条 `toggle`）。
- `asr_level`：响度（0.1 精度），保留给既有调用；指示窗已改用下面那条一次拿全。
- `asr_indicator_state` → `{ level, text, mode, copied }`：指示窗 120ms 轮询的一次性快照（响度 / 累积文字 / 会话模式 / 复制提示）。
- `asr:state` (`{ recording }`)：录音状态切换（开始 / 停止 / 会话自然结束都会发）。
- `asr:text` (`{ voiceId, text }`)：增量识别文本（设置页「语音测试」实时显示；`App.vue` 不订阅这一条，免得界面没开时刷屏）。
- `asr:done` (`{ text }`)：完成且已写剪贴板。
- `asr:error` (`{ message }`)：失败。`App.vue` 只订阅 `asr:error`，用 `ElMessage.error` 给一条失败提示（成功不弹）；
  设置页「语音测试」另外订阅 `asr:state`/`asr:text`/`asr:done`/`asr:error` 做实时区，切走该屏时退订。

**语音测试区**：设置 → 语音 → 「语音测试」，点「开始录音」说话，文字边说边出；再点停止，完整文本写进剪贴板，
区域下方显示错误（如 4002 鉴权失败）而不只是弹一下就消失。这是凭据配好之前就能用的可视化排查入口。

## 涉及文件

- `apps/desktop/src-tauri/src/asr.rs`：配置读取（含热词规整 `hotword_list`）、签名、WSS 会话、热键切换、命令与事件；`AsrState` 的
  `mode`/`live_text`/`copied`/`generation` 字段与 `asr_indicator_state` 快照命令；同文件 `#[cfg(test)]` 有签名 / 热词 / URL 单测。
- `apps/desktop/src-tauri/src/asr_audio.rs`：waveIn 采集（`Capture`）。
- `apps/desktop/src-tauri/src/asr_typing.rs`：增量计算（`typing_step`）与 SendInput 实时输入（`type_text`），只在模式 0 调用。
- `apps/desktop/src-tauri/src/asr_focus.rs`：焦点判定（UIA 三态 + 类名回退 + 顶层 Chromium 外壳窗；`class_is_edit` / `class_is_chromium_shell` 有单测）与 Enter 结束的 `WH_KEYBOARD_LL` 钩子（`EnterHookGuard` / `take_enter_pressed`）。
- `apps/desktop/src-tauri/src/asr_indicator.rs`：悬浮指示窗的预建、居中、两种 show（passive / interactive）、hide，胶囊中心两模式对齐的单测。
- `apps/desktop/src-tauri/src/main.rs`：`mod asr*`、`AsrState` 注册、`generate_handler!` 注册 `asr_config_state` / `asr_toggle` / `asr_level` / `asr_indicator_state`；
  `HotkeySet` 加 `asr` 一条并在全局热键回调里调 `asr::toggle`；setup 里预建指示窗。
- `apps/desktop/src/renderer/asr.html`、`src/renderer/src/asr/{main.ts,AsrIndicatorApp.vue}`：指示窗的第八个 HTML 入口与 UI（模式 0 胶囊 / 模式 1 白色气泡实时文字 + 小三角 + 绿底白字「已复制到剪贴板」胶囊）。
- `apps/desktop/vite.config.ts`、`src-tauri/capabilities/capture.json`：加入口与窗口标签。
- `apps/desktop/src-tauri/Cargo.toml`：`windows` crate 加 `Win32_UI_Accessibility` feature（UIA），只给已有 crate 加 feature、不新增编译单元。
- `apps/desktop/src-tauri/src/commands.rs`：`apply_hotkeys` 多收一个 `asr` 参数，整批重装。
- `apps/desktop/src/renderer/src/components/settings/AsrPane.vue`：设置「语音」屏（开关、热键、凭据状态、语音测试区：开始/停止 + 实时文字 + 错误）。
- `apps/desktop/src/renderer/src/types/settings.ts`、`persisted-data.ts`：`asrEnabled`/`asrHotkey` 字段、默认值与收敛。
- `apps/desktop/src/renderer/src/types/api/system.ts`、`workbench/api-events.ts`、`workbench/api-system.ts`：通道契约与适配。
- `apps/desktop/src/renderer/src/App.vue`：只订阅 `asr:error` 弹失败提示（成功不弹）。

## 验证

- **开发期改指示窗前端（`AsrIndicatorApp.vue` / `asr.html`）HMR 不生效**：胶囊窗平时是隐藏窗，
  WebView2 对不可见窗口挂起渲染与推送，vite 热更新到不了它——改完要重启应用
  （touch `src-tauri/build.rs` 触发 dev 监视器重启即可，增量编译几十秒）。
  真机踩过：灵敏度改了三轮全靠 HMR，用户测的始终是启动时加载的旧版。
- `cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml` 跑签名单测（字典序、确定性、HMAC-SHA1 输出长度、句子合并去重）、
  热词规整（权重补全 / 非法条目丢弃 / 128 条与 30 字符上限）与握手指令 URL（热词逐值 urlencode、签名用原始值）三条。
- 配了 `hotwords` 后真机说「node」「pnpm」→ 看是否出英文而不是音译中文；不出就调权重到 11（超级热词）再试，别一次塞满。
- `oauth.local.json` 里 `asr` 段留空（模板状态）启动 → 按热键弹「请填写 oauth.local.json 的 asr 并重新构建」；设置里显示未就绪。
- 填一组无效凭据并重新构建 → WSS 握手被腾讯云拒（`code:4002`）或连接失败，证明请求到达且签名解析正常；真实凭据不写进任何工具调用。
- 真实端到端由用户在 `oauth.local.json` 填好 asr 并重新构建、启动应用：按热键说一句中文 → `asr:text` 陆续回字 → 再按停止 → 剪贴板得到完整文本。
