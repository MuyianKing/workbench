# 环境配置

## 约束

关键落点：`apps/desktop/src-tauri/src/env.rs`（探测 / 路径缓存 / 脱离应用起进程）、
`packages/environment/`（启动 / 停止命令构造、运行时长等展示口径）、
`apps/desktop/src/renderer/src/workbench/env.ts`（编排：起进程、等端口、停不下来时按端口收进程树）、
`apps/desktop/src/renderer/src/stores/environment.ts`（快照与动作态）、
`apps/desktop/src/renderer/src/components/env/`（页面与两张卡片）、
`apps/desktop/src/renderer/src/components/LocalServicesPanel.vue`（首页的紧凑版卡片）。
跨模块通用事实见 [features-and-architecture.md](../features-and-architecture.md)，红线见 [AGENTS.md](../../AGENTS.md)。

- **只管理用户态进程，不碰 Windows 服务、不请求管理员权限**：MySQL / Redis 是用户从安装目录
  直接起的 `mysqld.exe` / `redis-server.exe`；要管理员权限的 `net start` / `sc start` 不在这页做。
- **运行时只读**：**环境配置页**的 Node / Java / Python 卡片只探测版本、来源、包管理 / 编译器和安装路径，
  本页**不提供升级、切换版本、改 PATH / 环境变量**的操作，页脚那句「仅读取本机环境，不修改系统环境变量」是本页的边界。
  **例外**：首页「系统状态」卡片的 nvm 下拉可全局切 Node 版本（经独立命令 `nvm_use` 重建软链，需管理员、影响所有新终端），
  那条路径不归本页管，口径见 [projects.md](projects.md) 的「nvm 全局版本切换」。
- **服务只有两个、定义写死**（MySQL 3306 / Redis 6379）：不在这一版做通用服务注册表或用户自定义服务。
  多出来的抽象只会让「启动哪条命令」散成一份配置。
- **服务「在运行」的判据是端口 + 映像名**：端口在监听且占用者的映像名对得上 `mysqld.exe` /
  `redis-server.exe` 才算 `running`；端口被别的程序占着是 `conflict`（红色「端口被占用」），
  不是「已停止」，也不允许启动第二个实例。
- **启动命令在渲染层构造**（`packages/environment` 的 `serviceStartCommand`），Rust 的
  `env_spawn_detached` 只认程序 + 参数数组 + 工作目录，不经 shell。MySQL 有 `my.ini` / `my.cnf` 就走
  `--defaults-file`，否则退回 `--datadir` + `--port`；两样都没有不启动（空起的 mysqld 必然失败）。
  Redis 有 `redis.windows.conf` / `redis.conf` 就让它读配置（cwd = 程序目录，`dir ./` 才落对），没有配置就只监听 `127.0.0.1`、
  数据落程序目录。
- **停止先优雅、再兜底**：Redis 走同目录的 `redis-cli shutdown`，MySQL 走 `mysqladmin shutdown`；
  CLI 不存在 / 需要密码 / 命令被配置禁用时，才用 `kill_port_process` 按端口收整棵进程树。
  **成功与否只看端口有没有真的空出来**，不看命令退出码。
- **启动 / 停止都等端口**：启动最多等 20 秒；停止先给 CLI 8 秒宽限，再探测 3 秒，必要时按端口收进程树并最多再等 10 秒端口空出；
  动作期间卡片显示琥珀色「启动中… / 停止中…」并禁用按钮。超时如实报错，不把「命令起起来了」当成「服务起来了」。
- **「固定到首页」只是一个本机展示清单**：环境配置页每张服务卡上那颗星标按钮（悬停提示
  「固定到首页」/「取消固定到首页」，已固定时用主题色）切换本机设置的 `envHomeServices`
  （只认 mysql / redis、不进外观同步）；固定的服务出现在首页「本地服务」卡片里，
  **停着也在**（于是能从首页一键启动），没固定的不画。它与探测、启停状态无关 ——
  不启动也会展示，固定了也照旧可以在这里停。
- **服务路径缓存是本机定位缓存**：`data/environment.json`（`ENV_FILE`），只记每个服务的可执行文件。
  它不进同步仓库、可以随时删掉重扫；自动探测不到时卡片的「选择程序」会写这一份。
- **不联网**：扫描只跑 `where` / `--version` / 读本机配置文件 / 查 TCP 表，没有任何网络出口。
- **身份色与状态色是两套**：Node 草绿、Java 砖红、Python 青绿、MySQL 深蓝、Redis 玫红只落在
  图标（底色与线稿）与左上角 11% 角色晕上；版本标签用 `--ink-3` 弱墨色；运行中绿、已停止灰、启动中琥珀、冲突红仍取
  `--st-*`。Java 的红是身份色，不是失败色，两者不能互相顶替。五个身份色只定义一处
  （`global.css` 的 `.env-*`），环境配置页与首页「本地服务」卡片共用。

## 实现

### 扫描（Rust `env.rs`）

- 三个运行时 + 两个服务各占一条线程（`std::thread::scope`）：每一项都要起子进程，串起来最坏十几秒。
- 运行时：`where` 找可执行文件 → 直启 `<exe> --version`（Java 用 `-version`，它在 stderr）→
  解析版本；npm / pip 走 shell（`.cmd`）。只找到文件读不出版本的，卡片标「版本读取失败」，
  不冒充「没装」。Node 的来源：nvm 当前版本与探测到的版本一致就写 `nvm-windows`，否则 `系统 PATH`；
  Java 看 `JAVA_HOME` 是否覆盖 `java.exe`。Node 不猜 LTS / Current —— `node --version` 不提供这个信息。
- 服务：`system::check_port` 拿 PID / 映像名 → 映像名对得上再取 `process_image_path`；
  已运行就缓存这个路径，版本用 `<exe> --version`，配置文件 / 数据目录从
  `my.ini` / `my.cnf`（`datadir`，缺失时回落到安装根下的 `data`）或 `redis.windows.conf` / `redis.conf`（`dir`，缺失时回落到可执行文件目录）里读；运行时长来自
  `proc::process_created_at`，连接数来自 `system::established_connections`（只数 ESTABLISHED，
  不连数据库、不要密码）。停止态先读缓存，再退回 `where`；都没有就是 `missing`。
- 缓存解析失败 / 读失败只记 `error.log` 并当空缓存重扫：它只是定位缓存，不是用户数据。

### 启停（TS 编排）

- `workbench/env.ts` 的 `startEnvironmentService`：`serviceStartCommand` → `env_spawn_detached` →
  `check_port` 轮询到监听 → 重扫快照。`stopEnvironmentService`：`serviceStopCommand` 走
  `runDetached`（8 秒上限）→ 端口没空就 `kill_port_process` → 等端口空出来 → 重扫。
- 动作态在 `stores/environment.ts` 的 `envAction`（`{ id, kind }`）：卡片据此画
  「启动中 / 停止中」，成功后拿重扫结果，不看命令退出码。
- 进页面扫一次，30 秒内重复进页面不重扫；手动「重新检测」强制扫。首次扫描失败给空态，
  已有快照时失败则保留旧结果并标一句「下面是上一次的结果」。
- **首页「本地服务」卡片共用这一份 store**：只画 `envHomeServices` 里的服务；卡片挂载时
  （首页是默认页，多数时候等于应用起来就问一遍）与切回首页时各扫一次，同样吃 30 秒的节流；
  一个都没固定时不扫（卡片只给空态），之后固定了一个由 watch 补扫。启停 / 选择程序 / 重新检测
  直接调这里那几个动作，状态文案与判定口径和页面上的服务卡完全一致。卡片只在两行里放
  「状态 + 端口 / 时长 / 连接 + 动作」，配置文件、数据目录、可执行文件仍只在环境配置页展示。

### 卡片外观

- 两张卡片都吃 `.panel`：底色浓度（`--card-alpha`）、磨砂（`--glass-filter`）、描边
  （`--glass-border-color`）与阴影全部来自 global.css 那一条，卡片自己**不覆盖 `border-color`** ——
  换成别的变量（早些时候写的是未定义的 `--glass-border`，回落到 `currentColor`）会让
  「毛玻璃描边」关掉后照样画出一圈浅色边。hover 也只换 `--glass-border-color-hover`，
  不拿身份色当描边：身份色只落图标与左上角那层淡晕（`radial-gradient` 11%），不上描边、不画上沿彩条。
- 卡片只有四层：身份头 / 大号版本 / 数据区 / 底栏；服务卡的底栏是「左侧可执行文件 + 右侧动作」，
  右侧依次是**固定到首页**（星标图标，已固定时用主题色，悬停提示「取消固定到首页」）、更换程序与启动 / 停止，
  上面一条分割线（`--border`），与数据区之间至少留 `--sp-5`，同排卡片被拉高时用
  `margin-top: auto` 压到底。**不垫底盘、不画格线、不加竖向分隔线** —— 底盘挡玻璃，
  格线会把卡片切成仪表盘。服务卡的端口 / 进程 / 已运行 / 连接是四个并列数据点；
  配置文件 / 数据目录在主体里**一行两格**（标签 `--fs-micro` 在上、路径在下，760 以下折成单列）；
  运行时卡的来源 / 工具 / 架构是一条「标签弱、值强」的间隔号行。
  两者都不复用 global.css 的 `.fact`（那是「标签左、值右」的明细行，值短时会被拉成一条散字）。
- 字号取 tokens（`--fs-micro` / `--fs-meta` / `--fs-body`），不再写 9.5 / 11.5 这类半档；
  等宽数字在同样字号下显得更大，压到 `--fs-meta` 与旁边的中文对齐。
- 运行时与服务**共用一套三列网格**（窗口 ≤1120 两列、≤760 单列），卡片同宽、两段的行节奏一致；
  服务目前只有两个，第三格留空。
- **卡片高度跟内容走，不写 `min-height`**：安装路径用 `margin-top: auto` 贴底，
  定死最小高度会在它之前留出一大段空白（同排卡片仍由网格拉齐，谁的内容高就以谁为准）。
  路径与内容之间**要留一段最小间距**（元信息行的 `margin-bottom`）—— 贴到底就只有 0 间距，
  内容会顶住分隔线；网格拉高时多出的空间再由 auto 吃掉。

## 涉及文件

```
  src/env.rs           运行时 / 服务探测、路径缓存、env_spawn_detached 命令
  src/system.rs        established_connections（已建立连接数）、process_image_path（进程映像路径）
  src/proc.rs          spawn_detached（不等退出、不接管输出）
  packages/environment/
    src/environment.ts serviceStartCommand / serviceStopCommand / formatUptime / formatConnections
    src/environment.test.ts
  apps/desktop/src/renderer/src/workbench/env.ts
                       扫描、启动、停止的编排
  apps/desktop/src/renderer/src/stores/environment.ts
                       envSnapshot / envScanning / envError / envAction 与动作
  apps/desktop/src/renderer/src/components/env/
    EnvView.vue         页面：页头、运行时区、服务区、页脚与身份色
    EnvRuntimeCard.vue  运行时只读卡片
    EnvServiceCard.vue  服务卡片：状态、端口 / PID / 运行时长 / 连接、启停
    EnvGlyph.vue        五个单色线稿图标
  apps/desktop/src/renderer/src/components/LocalServicesPanel.vue
                       首页「本地服务」卡片：MySQL / Redis 两行、状态与启停
```
