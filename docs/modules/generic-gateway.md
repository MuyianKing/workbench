# 通用网关（OpenAI 兼容上游反代）

## 约束

一条本机反代，把多个 OpenAI 兼容上游（DeepSeek、OpenCode Zen 等）收进一个本地端点。
与 [gateway.md](gateway.md)（TBuddy / CodeBuddy 反代）是**两套完全独立**的网关：端口、密钥、配置文件、页面都不共用。

- **只监听 `127.0.0.1`**，默认端口 17880（TBuddy 17878、历史 Qoder 17879）。端口可改、回环不可改。
  监听外壳复用 `relay_core.rs`（Config / 密钥 / 启停 / `Status` / `Access`），但状态形状自己定义：
  这里只有「服务」，字段叫 `providers` / `enabled`，不借 TBuddy 的 `accounts` / `ready` 口径。
- **网关密钥默认开启**（`wbg-` + uuid），除 `/health` 外一律校验；上游 provider 的 API Key **只进凭据管理器**
  （`Workbench/gateway/<name>/token`），渲染层只能拿到「配没配」的布尔值，读不回明文。
- **不做账号池、积分、签到、指纹清洗、形状归一、会话 id 派生**。DeepSeek 与 OpenCode Zen 都是标准
  `openai-completions`，上游回什么就转什么 —— 这是这条网关与 TBuddy 网关最根本的分工。
- **按路径前缀分厂商**：`/<name>/v1/chat/completions`、`/<name>/v1/models`；全局 `/v1/models` 回所有启用服务的
  模型合集（`owned_by` 标明厂商）。同名模型不歧义，也不用维护「模型 → 厂商」映射表。
- **状态锁只在取快照 / 合回时持有，网络在锁外**：处理函数锁内 clone 服务清单与网关密钥，转发跑完即返回；
  长上游首帧不堵住界面命令（与 TBuddy 网关 2026-11-13 的 IPC 卡死教训同源）。
- **流式首字后 120 秒无有效 `data:` 帧主动收尾**：心跳帧在 `wb_sse::Decoder` 里被丢掉、不刷新计时；
  首字之前不启用这个计时（交给 WinHTTP 的 300s 读超时），避免误杀慢首帧。
- 密钥、服务清单、模型缓存都只在本机；**不做多机流水同步**，不写 git 同步仓库。
- 页面是独立顶级页 `proxy`（导航栏「通用网关」），不是 TBuddy 页的页签 —— 两者的数据模型没有任何交集。

### 覆盖范围与服务配置

- 服务 = name + label + baseUrl + apiFormat + enabled + 模型清单。name 同时是路由前缀与凭据目标名的一段，
  只收小写字母 / 数字 / 连字符（≤32 位）。apiFormat 目前只认 `openai-completions`。
- 厂商预设只填地址（`AI_PROVIDER_PRESETS` 同源）：`deepseek` → `https://api.deepseek.com/v1`、
  `opencode` → `https://opencode.ai/zen/go/v1`。预设不内置模型清单，清单由用户点「获取列表」从端点拉。
- `{baseUrl}/models` 的回包认 `data` / `models` / 顶层数组，每条只取 `id`，排序去重；上游没给的字段不猜。
- OpenCode **Zen 云 API** 与本机 `opencode serve` 是两回事：后者不是 OpenAI 格式，不在这条网关的范围内。

### 页面与落位

- 页面 `components/proxy/ProxyView.vue`：页首状态与启停常驻，下面一张卡一个服务（启用开关 / Key 配置 /
  模型刷新 / 移除），「添加服务」弹层挑预设或填自定义地址，「接入信息」弹层抄网关地址与密钥。
- 密钥配置走 `ElMessageBox.prompt`（密码框），留空即清除；Key 只写凭据管理器，界面不回显。
- 新页登记两处：`packages/appearance/src/views.ts` 的 `VIEW_IDS` / `VIEW_LABELS`（追加到末尾，自动出现在导航栏）
  与 `App.vue` 的 `VIEWS` / `components/NavRail.vue` 的 `ICONS`（缺 key 会编译期报错，不会漏配）。
- 状态与「随程序启动」都在页首/页面里，不占设置·通用那一行；不新增第 7 个设置页签。

## 实现

### 分层

单向依赖：命令 → 状态 → 路由 → 转发；纯配置与文件 I/O 独立成一层。反向 import 一律不允许。

| 层 | 文件 | 职责 |
| --- | --- | --- |
| 纯配置 | `generic_provider.rs` | 服务模型、两个预设、providers.json 读写、name 收敛、模型目录解析、凭据目标名 |
| 转发 | `generic_relay.rs` | 一次调用：两根线程 + mpsc 先拿状态码再决定回包形态；SSE 原样切帧写出；120s 停滞看门狗；模型目录拉取 |
| 路由 | `generic_router.rs` | `/health` 旁路、密钥校验、`/<name>/v1/...` 前缀分流、全局 `/v1/models` 合集 |
| 状态 | `generic_gateway.rs` | managed state、启停、providers 增删改、Key 写入 / 清除、Tauri 命令族 |
| 界面 | `components/proxy/ProxyView.vue` | 服务卡、接入信息、添加服务、状态与启停 |

**复用的现成设施**（不重复造）：`relay_core.rs` 的配置 / 密钥 / 启停 / `lock_or_recover`、
`wb_server.rs` 的 HTTP/1.1 服务与 `Response::sse` / `ChunkedWriter`、`http.rs` 的 WinHTTP 流式客户端
（`request_url_stream`，任意 http/https URL + 任意 headers）、`wb_sse.rs` 的 `Decoder` / `parse_frame` / `frame_text`、
`credentials.rs` 的凭据管理器读写、`fs_util::write_atomic`。

### 请求链路

1. 客户端把 Base URL 填成 `http://127.0.0.1:17880/v1/<name>`（或 `.../<name>/v1`），密钥填网关密钥；
   请求进 `generic_router::route`，先过 `/health` 旁路与密钥校验。
2. 路由从快照里取目标服务和网关密钥（锁内只 clone），按 `model` 之外不做任何改写 —— 请求体原样交给
   `generic_relay::spawn`，后者起后台线程打 `{baseUrl}/chat/completions`，带 `Authorization: Bearer <provider key>`。
3. 通道先把上游状态码送回来：非 2xx 聚合成错误 JSON 回给客户端；2xx 按请求里的 `stream` 决定回 SSE 流
   还是聚合 JSON。上游本来就是 OpenAI 形状，**不使用 `wb_sse::Normalizer`**（那是 TBuddy 的白名单重建）。
4. 流式每帧经 `Decoder` 切帧后原样写回，首字后启动 120s 停滞计时；正常 `[DONE]` 收尾，超时 / 空流给
   OpenAI 形状的错误帧。请求只在 stderr 留一行路由与耗时，不落 token 与密钥。

### 数据落位

```
%APPDATA%\Workbench\data\wb-proxy\   （开发版 %APPDATA%\Workbench-dev\data\wb-proxy\）
  settings.json      端口、网关密钥、随程序启动开关（relay_core::Config）
  providers.json     服务清单：name / label / baseUrl / apiFormat / enabled / models
```

provider 的 API Key 不在这两个文件里，在 Windows 凭据管理器 `Workbench/gateway/<name>/token`。
没有 usage.jsonl、没有信号日志、没有 perks 文件 —— 这一条网关不记账、不签到。

### 已知边界

- 只接 OpenAI 兼容的 Chat Completions（含 `/completions` 别名）；Responses API、Anthropic Messages、本机
  `opencode serve` 的原生协议都未接。
- 不做自动轮转 / 熔断：服务 `enabled` 由用户手动开关，没有账号池与配额护栏。
- 上游模型目录是**一次性拉取的缓存**：没点「获取列表」就是空表，全局 `/v1/models` 也只回缓存里的模型；
  不轮询、不定时刷新。
- 网关密钥不是防外人的（只监听回环），是防本机其它程序随手调，并满足客户端「key 不能为空」的要求。
- 流式 / 非流式都按上游给的字节转发；上游若返回非 OpenAI 形状的 JSON，本网关不做适配。

## 涉及文件

- `apps/desktop/src-tauri/src/generic_{provider,relay,router,gateway}.rs`（四层实现，单测内联）
- `apps/desktop/src-tauri/src/relay_core.rs` / `wb_server.rs` / `http.rs` / `wb_sse.rs` / `credentials.rs`（复用设施）
- `apps/desktop/src-tauri/src/paths.rs`（`proxy_dir` / `proxy_settings_file`）
- `apps/desktop/src-tauri/src/main.rs`（模块声明、第二个 managed state、命令注册、第二处自启分支）
- `apps/desktop/src/renderer/src/components/proxy/ProxyView.vue`
- `apps/desktop/src/renderer/src/types/proxy.ts`、`types/api/proxy.ts`、`workbench/proxy.ts`
- `apps/desktop/src/renderer/src/App.vue`、`components/NavRail.vue`
- `packages/appearance/src/views.ts`（`proxy` ViewId）
