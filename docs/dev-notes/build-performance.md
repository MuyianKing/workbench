# 构建与打包性能

「改一行 Rust → 拿到安装包」这条链上的时间几乎全在 Rust 的 release 编译，前端不是瓶颈
（`vite build` 实测 1.2s 上下；换成 vite 8 / rolldown 之前是 6～17s，取决于系统缓存暖不暖）。
本文记录能把它压到多快、怎么量、以及量的时候容易掉进去的坑。

## 现状与改法

| release 档位 | 边际重建（只改一行 Rust） | 产物体积 |
|---|---|---|
| 改前：`lto = true` + `codegen-units = 1` + MSVC `link.exe` | 3m03s | 5,729,280 B |
| 改后：`lto = "thin"` + `codegen-units = 16` + `rust-lld` | **49.9s** | 6,325,760 B（+10.4%） |

上表的体积是**当时**量的（功能还少）：同一份配置下现在实测 `workbench.exe` 已是 8,077,312 B。
`lto` 两档之间的相对结论不受影响，但拿这里的绝对值去复核「某次改动省了多少体积」会得出错误结论。

壁纸（`apps/desktop/resources/backgrounds/`，随包安装）才是安装包体积的大头：7 张 4K 原图按接近无损编码，
合计 9.0 MB。按 q85 重编码后是 4.2 MB（分辨率不动，观感差异在默认 0.6 alpha 的蒙版下看不出来）。
实测安装包 **12,062,079 B → 7,594,154 B（−4.26 MB，−37%）**，同期 `workbench.exe` 8,077,312 → 8,105,472 B
（功能在长，exe 基本持平）。JPEG 本身 LZMA 压不动，所以壁纸体积几乎 1:1 进安装包，
调图比调编译档位划算得多。后续又走 2560/q82（2.2MB）→ **1920/q82 progressive（1.6MB，2026-11-25）**，
每一步安装包几乎 1:1 跟着降；`五星红旗.jpg` 本来就是 1920 但按近无损编码、单张约 836KB，这一轮只重编码就省 70KB。

两处改动：

- `apps/desktop/src-tauri/Cargo.toml` 的 `[profile.release]`：`lto` 由 `true`（fat）改为 `"thin"`，
  `codegen-units` 由 1 改为 16。fat LTO 会把所有 crate 的 IR 汇进单个 codegen 单元，
  由单个 LLVM 线程做完优化与代码生成，而这一步**改任何一行 Rust 都要整份重付**；
  thin LTO 允许 16 个单元并行，代价是体积涨约一成。
- `.cargo/config.toml`（仓库根），链接器换成工具链自带的 `rust-lld`。

`strip = true` / `panic = "abort"` / `opt-level = "s"` 保持不动 —— 体积的大头在它们身上，
拿它们换编译速度不划算。

改档位或换链接器都会让整个 `target/` 缓存失效，下一次构建必然全量重来：实测全量重建 3m21s
（283 个编译单元）。这是一次性成本，不是配置写错了。

## 完整打包链路

`pnpm run dist`（即 `tauri build`）依次做三件事：跑 `beforeBuildCommand` 编前端、编 Rust、
用 makensis 出安装包。实测两次连续打包：

| | 首次（`target/` 里还没有 `custom-protocol` 变体） | 第二次 |
|---|---|---|
| 前端 `vite build` | 1.2s | 1.2s |
| Rust | 1m27s（含 tauri 栈重编） | 42.9s（只重编 `workbench`） |
| NSIS 工具链下载 + makensis | 含下载 | 已缓存 |
| **合计** | **1m50s** | **1m02s** |

前端那一行是换到 vite 8（打包器换成 rolldown）之后重量的，vite 7 时是 6.19s。
Rust 两行与前端用什么打包器无关；**合计两行仍是 vite 7 那次的原值**，
按新的前端耗时各减去约 5s 才是现在的链路总耗时。

安装包落在 `apps/desktop/src-tauri/target/release/bundle/nsis/`。上表那次的体积是 11,012,639 B；
2026-11-25 实测 **11,426,900 B**（11,922,639 → 11,426,900，壁纸降档那一步 −484KB；
同轮 Pi 网页扩展砍冗余格式 −80KB，那 0.3MB 的 gzip 估算是错的，见 [[bundle-size-budget]] 的口径）。

几点必须知道：

- **每次 `tauri build` 都会重编 `workbench` 这个最终 crate**，即使一行源码都没改。
  原因是 `beforeBuildCommand` 重写了 `apps/desktop/out/renderer`，而前端产物是在编译期内嵌进二进制的，
  `tauri-build` 盯着它。所以 release 档位的 LTO 设置**对每一次打包都直接生效** ——
  这也是为什么 fat LTO 改成 thin LTO 的收益在打包链路上是全额兑现的。
- `tauri build` 实际执行的是
  `cargo build --bins --features tauri/custom-protocol --release`
  （`tauri build -v` 可看到），比手敲 `cargo build --release` 多一个 `custom-protocol` feature。
  两者在 `target/` 里是**两个独立的编译变体、各自缓存**：只在首次切到 `tauri build` 时
  多编一遍 tauri 及其依赖（约 +48s），之后来回切不再重复付。
- NSIS 工具链只下载一次，缓存在 `%LOCALAPPDATA%\tauri\NSIS`
  （`nsis-3.11.zip` 与 `nsis_tauri_utils-v0.5.3.dll`）。首次打包要联网。

### Pi 的随包内置（`vendor-pi.mjs`）

`pnpm run dist` 与 `pnpm run dev` 都会先跑它。**不要整棵 `npm install`**：pi-coding-agent
声明的依赖树（云厂商 SDK、protobuf…）装出来 139MB / 15,165 个文件，裁完只剩约 14MB（Pi 本体，1.10.0 实测 10.5MB；
连网页扩展整棵 14.9MB）——
那 125MB 纯属「装完就删」。现在改成 `npm pack` 只取 Pi 自己的 tarball（7.8MB）+
`pi-ai` 的模型数据（0.8MB，生成完预填表就删），再 `npm install` 两个运行期小包
（`jiti` 0.4MB、`photon-node` 0.7MB）。实测（npm 缓存都是热的）：

| | 装出来的 | 文件数 | 耗时 |
|---|---|---|---|
| 旧：整棵 `npm install` | 139MB | 15,165 | 12.1s |
| 新：tarball + 两个包 | ~26MB | ~1,250 | **5.7s** |

冷缓存时差距更大（下载量约 9.4MB，旧的要几十兆）。stamp（`apps/desktop/resources/pi/.pi-version`）命中时
整步 <0.3s，所以热构建里它基本不占时间。

## 验证链的耗时

打包那条链是几分钟一次，这条是**每改完一轮都要付一次**：
`pnpm run lint:fix && pnpm run lint && pnpm run typecheck && pnpm run build:renderer && pnpm test`。
2026-10-19 在这台机器上实测（热盘、全绿）：

| 命令 | 耗时 | 说明 |
|---|---|---|
| `lint:fix` + `lint` | 19.5s + 19.0s | **同一份活跑两遍**：整仓库从头解析两次 |
| `typecheck` | 11.2s | 两段串行：`vue-tsc`（渲染层 + 域包，约 5.5s）+ `tsc`（用例，约 5.7s） |
| `build:renderer` | 3.4s | 最便宜的一条 |
| `pnpm -r test`（当时的 `pnpm test`） | 17.1s | 见下 |
| **串起来** | **约 70s** | |

两处大头都**不是看上去那样**：

- **ESLint 那 20s 与类型无关**：`eslint.config.mjs` 没给 antfu 传 `tsconfigPath`，所以不是类型感知 lint
  （那套配置里的 `isTypeAware` 为 false）—— 这 20s 全是它的规则集跑 396 个文件。
  加上 `--cache` 之后：冷启动 20.2s、**热缓存 4.8s**、只改过一个文件之后 5.0s。
- **`pnpm test` 的 17s 主要不是测试慢**，是 18 个包各起一个 vitest 进程：单包（`core`）实测 1.7s，
  其中真正跑用例只有 0.77s，剩下约 0.9s 是进程与配置启动。
  换 `pnpm -r --parallel test` 只到 13.1s（最慢那个包自己就要 11.3s），而且它抢 CPU 会把基于真实 git 的
  用例撞成假失败（AGENTS.md 第 6 节那条），不划算。

改法收在 `scripts/verify.mjs`（`pnpm run verify`）里：

| 步骤 | 形状 | 热缓存实测 |
|---|---|---|
| `lint:fix` | 串行（它会写文件，必须独自跑完） | 4.3s |
| `contract:check` / `lint` / `typecheck:code` / `typecheck:test` / `build:renderer` | **五条并行** | 见 `scripts/verify.mjs`（`contract:check` 后加；各步耗时随代码量变化） |
| `test` | 串行（它要独占 CPU） | 12.2s |
| **合计** | | **23.5s** |

各步相加 41s、墙钟 23.5s，差的就是并行省下的那一段。注意这五条**单独跑都比表里快**
（5.1s / 5.5s / 5.7s / 3.6s）—— 并行组里它们互相抢 CPU，**五条已经到边际**：再往里塞就是把每条都拖慢。
（只做前两条改动时整条链是 32.5s；`test` 那一步怎么从 17.1s 降到 11.8s、typecheck 怎么从 10.4s 降到 5.7s，见下面。）
`build:renderer` 改成无条件跑：它只有 3.6s，塞在并行组里等于免费，于是「这轮动没动过 `.vue` 模板」
这个判断可以从流程里去掉 —— 它那件非跑不可的事（模板标签不配平只有真编译一遍才发现）没变，见 AGENTS.md 第 6 节。

**`test` 与 `cargo` 不要同时跑**：两边抢 CPU 会把那几条基于真实 git 的重用例撞成 5 秒超时（假失败），
复跑单独那一个包即可确认，别当成真失败去改代码 —— 这也是上面 `test` 在 `verify` 里串行、独占 CPU 的原因。
Rust 那条是 `pnpm run verify:rust`（`cargo clippy --all-targets -- -D warnings` + `cargo test` + `cargo build`，
flags 与 CI 同款），与 `pnpm run verify` 串行跑。

**工具版本钉死**：TypeScript 锁 6.0.x，别升 7（vue-tsc 与 TS 版本配套，升 TS 要连 vue-tsc 一起验）。
vue-tsc 曾锁 3.3.13 —— 当时 3.3.14 的模板 dot-value 断言会把以 `Record<…>` 常量做下标的表达式
误判成缺 `.value`（`AccountDialog.vue` 曾因此报三处 TS2339）。2026-12-18 实测升到 **3.4.2**：
peer 是 `typescript >=5.0.0`（不禁止 TS 7），`pnpm run typecheck` 全绿、那三处 TS2339 不再复现；
判据是**升级必须连 `pnpm run typecheck` 一起跑**，别按版本号推断兼容性。
`@antfu/eslint-config` 从 9.5.1 升到 10.0.0（2026-12-18）：v10 启用 `antfu/reasonable-newline`、
稳定 `consistent-list-newline`，`eslint.config.mjs` 的选项没有破坏性变更；但首次 `lint:fix` 会一次性
重排全仓库 .ts/.vue（三元展开、数组/对象拆行、单语句 if 加大括号，纯格式无语义），当时 379 个文件
约 +12k/-3k 行。这是升级带来的**一次性**改动，跑过一遍后 `lint:fix` 幂等，不必再动。

**第一遍是例外**：没有 `.eslintcache` 时实测 40.2s（其中 `lint:fix` 一个人跑了 19.5s），得跑第二遍才落到 23.5s。
缓存落在仓库根（`.eslintcache`，已 ignore、不提交）；CI 上每次都是空的，等于每次多付约 1s 冷启动。

### typecheck 的两段（为什么拆成两个脚本）

| 段 | 单独跑 | 说明 |
|---|---|---|
| `typecheck:code`（`vue-tsc -p tsconfig.json`） | 5.5s | 渲染层 + 全部域包；根配置 `composite: true`，增量一直在生效 |
| `typecheck:test`（`tsc -p tsconfig.test.json`） | 5.7s | 只有 85 个用例文件，但它们把各域包的源码整个拉进图里 |
| 原来串成一条 | **10.4s** | 两份 tsconfig 前后脚查完，墙钟是两者之和 |
| 改成两条并行 | **5.7s** | 互不写同一批文件，墙钟就是最慢那条 |

顺带一个反直觉的负结果：给 `tsconfig.test.json` 加 `"incremental": true` **更慢** —— `noEmit` 下它仍要读写
那份 419 KB 的 `tsbuildinfo`，实测串行 11.2s、并行 8.6s（不加是 10.4s / 5.7s）。别加。
（顺带说明：增量不是「一定更快」的开关，得在目标形态下量 —— 根 `tsconfig.json` 那份 `composite` 是有效的。）

`test` 那一步的启动税也砍掉了：根上新增一份 `vitest.config.ts`，用 `test.projects` 把 20 个域包与两个应用项目（`apps/desktop`、`apps/desk-web`，共 22 个 project）收进**一个**
vitest 进程（各包自己的 `vitest.config.ts` 仍是配置来源，`pnpm -F @workbench/<包> test` 照旧可用），
实测 **17.1s → 12.1s**（`verify` 里那一步 11.8s；用例数对齐过：85 个文件 / 1526 条，与旧的聚合完全一致）。

量过但没采纳的两个：

- **把 85 个用例文件合成一个项目**（不用 `projects`，根配置里直接写 `include` 与 `@` 别名）：实测 10.5s，
  只快 1.5s —— 代价是模块映射与 `include` 要在根上再描述一遍、与那 19 份包配置并存（两处会飘），不值当。
- **`fsModuleCache: true`**（vitest 在输出末尾自己提示的「把 transform 落盘复用」）：连量三遍都是 12.1s，
  时长构成里 transform 仍占 40%，没有收益，撤掉了 —— 它只多出一个缓存目录。

### 用例里的真定时器（2026-11-16）

那 12.1s 到 2026-11 涨到了 13.9～14.8s（用例从 85 个文件 / 1526 条涨到 113 个 / 1805 条），其中一半是空等：
`stores/zentao.test.ts`、`stores/vault.test.ts`、`stores/mail.test.ts`、`stores/notes.test.ts` 的 `settle()`
用 `setTimeout(resolve, 0)` 让出宏任务。**Windows 上事件循环空闲时定时器地板约 15.6ms** ——
实测 60 次 `setTimeout(0)` 要 932ms，同样 60 次 `setImmediate` 只要 1ms。

- 单这一条就压住关键路径：`stores/zentao.test.ts` 12 条用例 6.78s，而且是最后一个跑完的
  （整条跑到 13.5s 才收尾）；把它排除掉整条从 13.9s 掉到 8.9s。
- 四处 `settle()` 改成 `setImmediate(resolve)`（语义不变，都是让出一次宏任务，只是不等定时器队列）：
  **14.8s → 9.1s**，连量两遍一致，1805 条全绿。这条文件本身 9.3s → 2.5s（剩下的是 import/transform）。
- 结论：用例里要「让几轮宏任务落地」时用 `setImmediate`，不要用 `setTimeout(…, 0)`；也别用真实
  `setTimeout(ms)` 等状态，要等就用假定时器（`vi.useFakeTimers` + `advanceTimersByTimeAsync`，
  见 `stores/projects.test.ts`）。

降到 9.1s 之后剩下的构成是 transform 39% / import 32% / tests 28%：`workbench/index.test.ts`、
`workbench/work-log-sync.test.ts`、`workbench/activity.test.ts`、`workbench/token.test.ts` 的每条用例
都 `vi.resetModules()` 后重新 import 整层适配层 + `initState()`，首条用例要 2～3s。要再往下压得改测试结构
（一次 boot 多处复用），收益约 2～3s、风险明显更高，暂不动。

worker 池也扫过两轮（定时器账修完之后重量）。默认 `maxWorkers` 是 `CPU-1`（16 线程 → 15），
22 个 project 共用这个池：

| 配置 | 时长 |
|---|---|
| 默认（`forks` / 15） | 8.4～9.3s |
| `--maxWorkers=8` | 11.8～13.2s |
| `--pool=threads` | 7.1～9.9s |
| `--pool=threads --maxWorkers=8`（或 12） | 25～27s |

- **池保持默认 `forks`、worker 数不写**。`--pool=threads` 单开是快一截，但 12 次全量里挂了 2 次：
  `workbench/activity.test.ts` 的「没配仓库 / 退出登录时只剩本机」拿到 `{ run: 3 }`（应为 1）——
  前一条用例记的两笔漏进了后一条，`vi.resetModules()` 在 threads 池下没兜住。为 1s 换一个 15% 的假失败率不划算。
- 显式给 `maxWorkers` 只会更慢；`threads` + 显式 `maxWorkers` 这一档在 vitest 5.0.3 上是坏的（25s+），别这么配。

### 量这条链的坑

- **别在别的进程抢 CPU 的时候量**。同一条 `eslint .` 今天先量到 31.5s、十分钟后单独量到 19.0s；
  `lint:fix` 冷缓存下量到过 38s（热缓存 4.5s）。要一个能下结论的数，就先把编辑器、应用与别的构建停掉，
  并且**同一状态量两遍**。这与打包那边是同一个坑（见「坑」一节：3m03s 被量成 2m23s 与 3m47s）。
- 第一遍永远更贵：系统页缓存冷的时候同一命令会多付一截（`eslint .`：31.5s vs 19.0s）。
  报数字时说清是第几遍、缓存热不热。

## 怎么量

要量的是**边际重建**，不是全量构建。日常「改代码 → 打包」时依赖早就缓存在 `target/` 里，
只有最终 crate 会被重编，这一段的耗时才是每次都要付的那一份。

```bash
cd apps/desktop/src-tauri
touch src/main.rs            # 只动 mtime，不改内容
time cargo build --release
```

这层 `cd` 只是让 `src/main.rs` 这个相对路径成立：`.cargo/config.toml` 在仓库根，
cargo 从 cwd 往上找，仓库里任何目录（仓库根 / `apps/desktop` / `apps/desktop/src-tauri`）读到的
都是同一份 `rust-lld` 配置、同一套缓存，`pnpm run verify:rust`（仓库根）与 dev / 打包不再互相作废。

cargo 按 mtime 判定新鲜度，所以 `touch` 既触发了重编，又没往仓库里塞任何语义变化。
对比前后必须用同一条命令、同一个 `touch` 目标，否则量到的不是同一件事。
（注意上面这条命令量的是 `cargo build` 那个变体；要量打包链路上的那个变体，
把命令换成 `pnpm run dist:dir`。）

## 坑

### `vendor-pi.mjs` 解 tarball：别把 Windows 盘符交给 GNU tar

`npm pack` 出来的 tarball 用系统的 `tar` 解（Windows 10 1803+ 与 Git 都带）。两个坑都撞过：

- **`-f` 别传 `E:\...`**：GNU tar 会把冒号前那段当远程主机名，报
  `tar (child): Cannot connect to E: resolve failed`。做法是把 `cwd` 设在 tarball 那一层、
  `-f` 只给文件名；
- **`-C` 的盘符路径换成正斜杠**：MSYS 版 tar 会把反斜杠参数再转义一次
  （`E\:\\muyian\\…` → `Cannot open: No such file or directory`）。

### 打包时不要在同一个仓库里跑 `tauri dev`

两个 cargo 对同一个 `target/` 目录会互相等文件锁，dev 的 watcher 还会因为同一批改动反复重编，
两边都变慢。更隐蔽的是**测量会被污染**：同一个操作在有人并行编译时先后量到 2m23s 与 3m47s，
而干净环境下是 3m03s —— 差 40% 以上，足以让人对优化效果得出完全错误的结论。

量之前先确认没有别的 cargo / rustc 在跑：

```bash
powershell -NoProfile -Command "@(Get-CimInstance Win32_Process -Filter \"Name='cargo.exe' or Name='rustc.exe'\").Count"
```

`AGENTS.md` 里「改 Rust 前先关掉正在运行的应用」原本只讲了 exe 被占用（os error 5），
并行编译本身也是打包变慢的一大来源。

### `cargo update` 后锁文件里多出的 html5ever / selectors 不进 Windows 编译图

`wry` 的 `dom_query` 挂在 `cfg(target_os = "android")` 下，但 `cargo update` 仍会把
html5ever / cssparser / selectors / servo_arc / string_cache / phf / web_atoms 一整套写进 `Cargo.lock`。
它们在本机**不编译**，别按「新增编译单元」把它们退回。`dom_query` 的版本随 `wry` 漂移
（2026-12 的 `cargo update`：wry 0.57.2→0.58.2，dom_query 0.29→0.30，web_atoms 0.2.6 那条随之消失），
判据看的是 `cfg(target_os)` 而非钉死的版本号：

```bash
cargo tree -e normal -i html5ever@<lock里的版本> --target x86_64-pc-windows-msvc   # nothing to print
```

核实要带 `--target`，包名同版本共存时还得带 `@版本`（`tauri-utils` 自己也有一条 `dom_query` / `html5ever`
在 Windows 图里，和 wry 那条重名，只写包名会报 ambiguous）。

### 跨主版本升 Rust 依赖：先看 MSRV 与 clippy 的联动，再看 breaking change

约束内的 `cargo update` 只改 `Cargo.lock`；跨主版本要改 `Cargo.toml` + 调用代码。评估这些升级时：

- **MSRV 与 clippy 联动（大坑）**：把 `rust-version` 提到高版本后，clippy 1.100 会按它启用一批新 lint
  （`is_none_or`、`is_multiple_of`、`chunks_exact` 常量长度、`map_or` 简化等），`cargo clippy -- -D warnings`
  会报一二十处与本模块无关的错。本项目 2026-12 升 rusqlite 0.44（MSRV 1.89）时**把 `rust-version` 从 1.77
  提到 1.89 做实**（随后依赖继续升到 1.90，当前 `Cargo.toml` 为 1.90），并用 `cargo clippy --fix --allow-dirty --bin workbench -- -D warnings` 批量修掉这批 lint
  （语义等价的机械替换：`chunks_exact(N)`→`as_chunks::<N>().0`、`map_or(true,f)`→`is_none_or(f)`、
  `% N == 0`→`is_multiple_of(N)`）。判断 lint 是否由 MSRV 触发：临时把 `rust-version` 改回 1.77 重跑 clippy，
  全绿即证实因果。CI 与本机都用最新 stable，所以 MSRV 声明跟着依赖实际要求走不会卡构建。
- **本地 clippy 必须带 `--all-targets`**：裸 `cargo clippy`（或 `--bin workbench`）不查 `#[cfg(test)]`，测试里的新 lint 会漏到 CI
  才红 —— 2026-12-18 发 0.6.1 时 `asr_typing` / `ble_battery` 测试里 4 条 `chunks_exact_to_as_chunks` 就是这么漏的
  （`cargo test` / `cargo build` 只编译不 lint）。本地统一跑 `pnpm run verify:rust`，别手敲旧命令。
- **walkdir 3（2→3）**：完全重写（修 TOCTOU，改走 openat/fstatat），顶层 API 基本兼容，但
  `DirEntry::metadata()` 返回 `walkdir::Metadata` 而非 `std::fs::Metadata`。项目里的应对是把取 mtime 的辅助
  改成收 `io::Result<SystemTime>`（两种 Metadata 的 `.modified()` 都能传），保持 fd-based 元数据不退化成按路径重读。
- **tungstenite 0.26+**：`Message::Text` 的 payload 由 `String` 改 `Utf8Bytes`、`Binary` 由 `Vec<u8>` 改 `Bytes`，
  发送处加 `.into()`；读侧 `&msg` 仍能当 `&str`，不用改。0.28 把 `Error` 内部 box 化（体积 136→32），
  匹配变体的写法不变。
- **sha1 0.11 / hmac 0.13 必须配套升**：两者都换到 `digest ^0.11`，单独升一个会让 `Hmac<Sha1>` 的 trait bound
  对不上；且 `new_from_slice` 移到 `KeyInit` trait，调用方要补 `use hmac::KeyInit;`。

评估不确定某个 API 改没改时，别只读 changelog：在临时目录建个最小 cargo 工程、用项目里同款写法写编译探针，
`cargo check` 报错信息会精确指出要改哪几行。

### `.cargo/config.toml` 的位置：仓库根，别放 `apps/desktop/` 或 `src-tauri/` 下

cargo 只从**当前工作目录及其父目录**找 `.cargo/config.toml`，与 `--manifest-path` 无关。
各入口的 cwd 不同：`pnpm run verify:rust` 与 CI 在仓库根，`tauri dev` / `tauri build` 与手敲
cargo 在 `apps/desktop` 或 `apps/desktop/src-tauri`。配置放在**仓库根** `.cargo/config.toml`，
这些入口向上找命中的是同一份。

**放在 `apps/desktop/.cargo/` 的代价**（2026-10-10 前的位置，2026-12-23 挪回仓库根）：根 cwd 的
cargo 读不到它，linker 回落到默认 `link.exe`；cargo 指纹里含 config 哈希，两套配置各自全量重编
并互相覆盖 —— 在 dev / 打包与 `pnpm run verify:rust` 之间切一次，依赖树就重编几分钟。2026-12-23
实测：同一配置热跑整条 `verify:rust` 22s（其中 654 条 Rust 用例 19s，改过源码 44s）；根 cwd
读不到配置的那一轮 `cargo test` 单独编了 4m04s（整条更久）。挪到仓库根后第一次要全量重编一次
（约 4～5 分钟，所有机器各付一次，CI 的 rust-cache 也会失效一次），之后各入口共用一套缓存。
别再往子目录挪。

验证配置有没有被读到不必真跑一遍构建，用 `cargo metadata` 看 `target_directory` 就够
（临时往配置里加一行 `[build] target-dir = "target-cfgtest"`，看完删掉）：

```bash
cargo metadata --manifest-path apps/desktop/src-tauri/Cargo.toml --format-version 1 | tr ',' '\n' | grep target_directory
```

### `rust-lld` 不在 PATH 上，裸名字却能解析

`rustc` 在 PATH 上找不到同名程序时会回退到 sysroot 的 `lib/rustlib/<target>/bin/`，
所以配置里写裸名 `rust-lld.exe` 在任何装了 rustup 的机器上都成立，不必写死绝对路径。

想确认它真在用 lld 而不是悄悄退回 `link.exe`，用一个不存在的名字做对照：
`rustc -C linker=definitely-not-a-linker.exe t.rs` 会报 `linker not found`，
说明该字段是被认真解析的。产物体积也会变：同一个 hello world，rust-lld 出 133,632 B，
link.exe 出 134,656 B。

### `tauri build` 没有 `--profile`

想把「日常构建」和「正式安装包」分成两个档位（日常 thin LTO、出包才 fat LTO）是行不通的：
`tauri build` 不接受 `--profile`，`tauri bundle` 也只认 `target/release/` 或 `target/debug/`
两个固定路径，自定义 profile 的产物它找不到。所以只有一个 `[profile.release]`，只能折中。

## 没有单独拆开归因

上面的 49.9s 是「thin LTO + 16 单元」与「rust-lld」两处一起改的结果，没有分别单独量过 ——
拆开每验证一次都要付一次全量重建（约 3.5 分钟）再加一次边际重建。从机制上看主因是前者：
fat LTO 的单线程 codegen 占了原来那 3 分钟里的绝大部分。
