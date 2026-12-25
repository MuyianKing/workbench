# 远程协助：被控端锁屏键鼠注入方案尝试记录

背景：被控端（Windows）锁屏后，控制端能看到锁屏界面，但鼠标、键盘都点不动、输不进。
目标：锁屏界面能注入键鼠，同时不影响正常桌面原有的键鼠控制。

## 关键事实（实测 / 日志证据）

- 被控端正常桌面：本进程直接 `SendInput` 正常。
- 被控端锁屏（Winlogon 安全桌面）：本进程 `SendInput` 返回失败，日志为
  `SendInput 被拒绝（前台可能是管理员程序或 UAC 安全桌面）：拒绝访问。 (os error 5)`。
- 被控端正式版清单是 `requireAdministrator`，运行进程为 Elevated；令牌里有
  `SeDebugPrivilege`（默认禁用，可启用）、`SeImpersonatePrivilege`（已启用）、
  `SeIncreaseQuotaPrivilege`，但**没有** `SeAssignPrimaryTokenPrivilege`。
- `CreateProcessAsUserW` 需要 `SeAssignPrimaryTokenPrivilege`，在正式版下失败：
  `启动锁屏输入辅助进程失败（需要管理员权限）：客户端没有所需的特权。 (0x80070522)`（1314）。
- `CreateProcessWithTokenW` 只需要 `SeImpersonatePrivilege`，可以成功以当前会话
  `winlogon.exe` 的 SYSTEM 令牌启动辅助进程。
- 本地对照实验（自定义桌面启动进程）：`OpenInputDesktop/OpenDesktop("Default")` +
  `SetThreadDesktop` 后 `SendInput` 可以影响 Default 桌面；但**实际 SYSTEM 辅助进程**
  从 `Winlogon` 启动后切到 `Default`，日志显示桌面切换成功、`SendInput` 也没有报错，
  却没有输入效果（`[input-helper] desktop=Default`，无 `sendinput-failed`）。

## 试过的方案

### 方案 1（原始）：本进程直接 SendInput

- 做法：`ppdesk-input/src/win.rs` 的 `WinBackend` 直接调用 `SendInput`。
- 结果：正常桌面可用；锁屏界面完全无法注入（系统以 `ERROR_ACCESS_DENIED (5)` 拒绝）。
- 结论：仅能覆盖正常桌面，无法覆盖锁屏；保留作为正常桌面的主路径。

### 方案 2：CreateProcessAsUserW + 继承管道

- 做法：锁屏时经 WTS 判断后，启用 `SeDebugPrivilege` /
  `SeAssignPrimaryTokenPrivilege` / `SeIncreaseQuotaPrivilege`，复制当前会话
  `winlogon.exe` 的 SYSTEM 主令牌，`CreateProcessAsUserW(lpDesktop = "WinSta0\Winlogon")`
  启动同一 exe 的 `--ppdesk-secure-input` 辅助模式，匿名管道继承传递指令。
- 结果：失败。正式版管理员默认没有 `SeAssignPrimaryTokenPrivilege`，
  `CreateProcessAsUserW` 报 `ERROR_PRIVILEGE_NOT_HELD (1314)`，控制端收到 toast：
  “被控端已锁屏，无法向锁屏界面注入键鼠…”。
- 结论：换 API，不再使用 `CreateProcessAsUserW`。

### 方案 3：CreateProcessWithTokenW + 命名管道 + 按 WTS 锁屏状态路由

- 做法：启用 `SeDebugPrivilege` / `SeImpersonatePrivilege`，复制 `winlogon.exe` 的
  SYSTEM 主令牌，`CreateProcessWithTokenW` 启动辅助进程（`lpDesktop = WinSta0\Winlogon`）；
  `CreateProcessWithTokenW` 不支持继承句柄，改为辅助进程建命名管道服务端（SDDL 仅允许
  SYSTEM 和 Administrators），父进程作为客户端写指令。
- 结果：
  - 辅助进程可以成功启动（日志：`已启动锁屏输入辅助进程（Winlogon 桌面）`）。
  - 按 WTS `SessionFlags == WTS_SESSIONSTATE_LOCK` 做路由，解锁后仍出现输入全部失效，
    正常桌面也不可用；日志中存在辅助进程在 `Winlogon` 桌面的记录。
- 结论：不能把“辅助进程存活 / WTS 状态”作为路由依据；业务上需要恢复“正常桌面本进程
  SendInput”这条已验证可用的路径。

### 方案 4：全部输入走辅助进程 + 辅助进程动态切换当前输入桌面

- 做法：父进程所有键鼠事件都发给辅助进程；辅助进程每次注入前调用
  `OpenInputDesktop`，与当前线程桌面名字不同就 `SetThreadDesktop`，然后 `SendInput`。
- 结果：
  - 日志显示 `[input-helper] ready desktop=Winlogon`、`[input-helper] desktop=Default`，
    没有 `sendinput-failed`；
  - 但实际鼠标、键盘在所有界面都无效（正常桌面也失效）。
  - 对照实验说明 `SetThreadDesktop` 在普通进程里有效，但 SYSTEM 辅助进程从
    Winlogon 切到 Default 后 `SendInput` 返回成功却无效果。
- 结论：不能让辅助进程离开 Winlogon 桌面，也不能让正常桌面输入走辅助进程。

### 方案 5（当前）：按输入桌面路由到跟随桌面的 SYSTEM 辅助进程

- 做法：
  1. **路由依据是当前输入桌面**（`win_helper::secure_desktop_active()`：`OpenInputDesktop` 拿到的桌面名不是
     `Default` 即视为安全桌面），在每条键鼠事件注入**之前**判断，不是「本地 SendInput 失败再回退」；
  2. 安全桌面激活时，先把本地按住的键抬起（`release_local`），把事件转发给 SYSTEM 辅助进程；
     回到普通桌面时释放辅助进程按住的键（`helper.release_all`），恢复应用本进程 `SendInput`；
  3. 辅助进程懒启动：应用侧先 `TcpListener::bind("127.0.0.1:0")` 并生成随机令牌，启 `SeDebugPrivilege` 后复制活动
     控制台会话 `winlogon.exe` 的 SYSTEM 令牌，先用 `CreateProcessWithTokenW` 拉起辅助进程，失败再回退
     `CreateProcessAsUserW`；命令行是
     `workbench.exe --ppdesk-input-helper <端口> <令牌> [日志]`（`main.rs` 开头拦截，不进 Tauri）；
  4. 辅助进程连回 `127.0.0.1:<端口>`，首行发令牌，之后逐行收 JSON 输入事件，复用 `InputSession` 注入；
     **注入线程每次 `SendInput` 前经 `DesktopFollower` 跟随当前输入桌面**（`OpenInputDesktop` +
     `SetThreadDesktop`，Default ↔ Winlogon 都有效），不再「常驻 Winlogon 不切桌面」；
  5. 辅助进程直接把日志写进共享的 `ppdesk.log`（`FileLogger`），没有 ready / send-ok 之类的反向状态协议；
     `Ctrl+Alt+Del` 无法用 `SendInput` 合成，由辅助进程临时置 `SoftwareSASGeneration` 后调 `SendSAS`；
  6. 辅助进程随会话结束（回环连接关闭）退出；拉不起来（非管理员 / 找不到 `winlogon.exe`）时返回原因，回退本地注入并提示一次。
- 预期：
  - 正常桌面走应用本进程 `SendInput`；
  - 锁屏 / UAC 安全桌面（输入桌面不是 Default）走 SYSTEM 辅助进程并跟随桌面切换。
- 当前状态：已通过 `pnpm run verify:rust` 和 `pnpm run build`，真机锁屏输入已在 [remote-desk.md](../modules/remote-desk.md) 按已实现记录。

## 涉及文件

- `apps/desktop/src-tauri/crates/ppdesk-input/src/lib.rs`：输入路由（`secure_desktop_active()` 判断与本地 / 辅助进程切换、
  按住键的抬起恢复）、导出 `run_helper_cli`
- `apps/desktop/src-tauri/crates/ppdesk-input/src/win_helper.rs`：辅助进程启动（`spawn_helper` / 回环 TCP + 令牌协议）、
  `run_cli` / `run_helper`、`DesktopFollower`（跟随输入桌面）、`SendSAS` 与辅助进程日志
- `apps/desktop/src-tauri/crates/ppdesk-input/src/win.rs`：`WinBackend` 的 `SendInput` 后端与安全桌面鼠标坐标映射
- `apps/desktop/src-tauri/src/main.rs`：在初始化 Tauri 前拦截 `--ppdesk-input-helper <端口> <令牌> [日志]` 辅助模式
- `apps/desktop/src-tauri/crates/ppdesk-input/Cargo.toml`：`windows` crate 的 Win32 features
  （Foundation / Security / Security_Authentication_Identity / Diagnostics_ToolHelp / System_Environment / System_Registry /
  System_RemoteDesktop / System_StationsAndDesktops / System_Threading / UI_Input_KeyboardAndMouse / UI_WindowsAndMessaging），
  不新增 crate
- `docs/modules/remote-desk.md`：同步约束与实现说明

## 验证方式

1. 更新被控端「久沐」为新版并重启应用。
2. 先测正常桌面：鼠标移动 / 左键 / 键盘输入走本进程 `SendInput`，不应出现辅助进程日志。
3. 再测锁屏：锁屏后输入，日志应出现：
   - `[input] 已启动锁屏输入辅助进程（SYSTEM，pid <pid>，CreateProcessWithTokenW，按输入桌面切换）`
   - `[input-helper] 启动 pid=<pid> session=1 线程桌面=... 输入桌面=...`
   - 切换桌面时：`[input-helper] 输入桌面切换 ... → ...`
4. 若仍失败，重点看被控端
   `%APPDATA%\Workbench\data\remote\logs\ppdesk.log` 中 `[input]` / `[input-helper]` 行，以及
   `[input-helper] 切换输入桌面到 ... 失败` 警告。
