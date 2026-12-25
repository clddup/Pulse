# 开发与验证

[返回 Pulse](../README.md)

## 模块

- `pulse-core`：采样调度、计数差分、进程身份、排序与筛选。
- `pulse-macos`：读取 macOS 指标，封装进程操作和 AppKit 控件。
- `pulse-mcp`：[本机查询与 stdio 桥接](mcp.md)。按需开放 Unix 域套接字，测试需要本机套接字权限。
- `pulse`：窗口、进程表、趋势图和本地偏好。偏好文件位于 `~/Library/Application Support/Pulse/preferences.toml`。

## 如何读数

| 指标 | 统计范围 |
| --- | --- |
| CPU | 进程以单核 100% 计，多线程可超过 100%。底部曲线按所有核心的 tick 差值计算。 |
| 内存 | 「内存」是物理占用 footprint，「实际内存」是驻留集 RSS，不能相加。整机已用内存为估算值，不是内存压力。 |
| 能耗 | 两次采样间的能量差除以实际间隔。合计仅含可读进程，不代表整机功率或 Apple 的能耗影响评分。 |
| 磁盘 | 表格按进程计数，底部按存储设备计数，两者不一定相等。 |
| 网络 | 仅在网络页用 `nettop` 获取进程收发汇总。整机曲线统计启用的 en 类接口，不包含回环和隧道。 |

调速沿用上次计数。暂停恢复、身份变化、计数回退或采样中断后，等待有效样本再计算速率。进程操作需重新核实目标身份，无法验证时禁用，不退回到仅凭 PID 发送信号。

底部图表显示最近 60 秒。Core Animation 只移动曲线和悬停标记，不触发额外采样或进程表重绘。最右端水平线表示上次读数的延续，不是新样本；悬停只显示实测值。开启 macOS「减弱动态效果」后，图表按采样刷新。

## 本地检查

在仓库根目录执行：

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --locked
```

以下检查需要 macOS 本机环境。窗口预览使用合成数据，不要将真实进程列表、个人路径或命令行作为截图提交。

```sh
# 打开合成数据窗口；可附加 --compact
cargo run --locked -p pulse --features lifecycle-test -- --sample-window --tree --dark

# 半秒采样与频率切换
cargo test --locked -p pulse live_ -- --ignored --nocapture --test-threads=1

# 以 0.5 秒间隔回放进程列表、详情、搜索自身 PID、快速滚动和进程树
# cpu 为进程单核百分比，frames 是两窗口 UI 回调次数（含布局重跑），sample_ms 是采样耗时
cargo run --locked --release -p pulse --features lifecycle-test -- --lifecycle-test --cpu

# 回放分页、搜索、关窗和重开，观察资源占用
cargo run --locked --release -p pulse --features lifecycle-test -- --lifecycle-test --memory-pages

# 0.5 秒采样，搜索自身 PID，六轮前后台切换；对照相同窗口状态下的 footprint 和 heap
cargo run --locked --release -p pulse --features lifecycle-test -- --lifecycle-test --memory-cycles

# 前台 120 秒，0.5 秒采样；切换五个分页、打开自身详情、跳转列表、搜索自身 PID
cargo run --locked --release -p pulse --features lifecycle-test -- --lifecycle-test --memory-foreground

# 原生工具栏、搜索框与图表动画
clang -fobjc-arc -framework AppKit -framework QuartzCore -framework IOSurface pulse-macos/tests/search.m -o target/check-search
target/check-search

# 菜单栏入口、关窗隐藏程序坞及恢复
clang -fobjc-arc -framework AppKit -framework QuartzCore -framework IOSurface pulse-macos/tests/status.m -o target/check-status
target/check-status
```

前台回放不关闭主窗口。第 5 秒开始，每 20 秒一轮，共 5 轮；对比第 22、42、62、82、102 秒（CPU 页、仅自身一行、详情已关闭），最后 15 秒保持搜索。用 `footprint` 对照列表内存，`heap` 是分配器统计的在用字节，不要用两者之差直接估算泄漏。若日志跳秒或窗口、行数不符，需重测；抓取 `vmmap` 等诊断快照应和计时回放分开。

## 内存验收

目标：前台 35–40 MiB（更低也通过），关闭最后一个窗口后后台 ≤25 MiB。按 Release 版的物理占用 `footprint` 计，若拆分主程序则合计同时运行的组件；客户端启动的 `pulse-mcp` 桥接进程另列。不以从未开窗的冷启动数值代替关窗结果，也不通过降低刷新频率或关闭功能达标。

用 `--memory-cycles` 连续测六轮，前台取每轮搜索前的完整列表（第 3、11、19、27、35、43 秒），后台取每轮关窗后的首个零窗口读数。逐轮对照上限，缺轮重测。此回放默认关闭 MCP；还需分别复核启用 MCP、长时间使用和切页后的占用。

构建 22 工作区基线（约 680 个进程，未启用 MCP）：前台 37.28 / 40.44 / 40.92 / 41.22 / 41.42 / 42.06 MiB，后台 30.72 / 33.61 / 33.95 / 34.28 / 34.45 / 35.17 MiB。两项均未通过。

### 构建 23：单进程堆占用

通过 [LSEnvironment](https://developer.apple.com/library/archive/documentation/General/Reference/InfoPlistKeyReference/Articles/LaunchServicesKeys.html) 在启动主应用前设置 `MallocSpaceEfficient=1`。这是 [Apple libmalloc 的实现选项](https://github.com/apple-oss-distributions/libmalloc/blob/main/src/malloc.c)，不是跨系统版本的占用保证。不改系统设置，不向 `nettop` 或 `launchctl` 传递。直接运行可执行文件时不读取该 plist，命令行需显式设置。对照时使用同一份二进制：

```sh
cargo build --locked --release -p pulse --features memory-stats
env -u MallocSpaceEfficient target/release/pulse --lifecycle-test --memory-cycles
MallocSpaceEfficient=1 target/release/pulse --lifecycle-test --memory-cycles
```

macOS 27.0.1 arm64，前台 0.5 秒，后台 5 秒。以下为六轮主进程 footprint 中位数（MiB），每组仅在组内比较，不将 CoreServices 的波动计作优化收益。

- 命令行、MCP 关闭：默认 → 优化，前台 47.95 → 42.05，后台 41.16 → 34.97。末轮关窗后 `vmmap -summary` 报告分配器在用约 12.2 → 12.3，碎片约 12.0 → 5.9。另试主动回收，六次均返回 0，未采用。
- 用 `open -n -W` 启动两个单独签名的诊断包，确认环境值，开启隔离的 MCP 端点（无客户端查询），先测优化再测默认。默认 → 优化，前台 42.24 → 34.89，后台 35.27 → 27.25。两边的 CoreServices 中位数均为 0.61，后台 Malloc Small 为 25.01 → 16.91。优化后前台 33.69–39.05，后台 26.70–27.86。两组 CoreServices 基线不同，**不能推断打开 MCP 会省内存**。
- 独立 AppKit 测试用弱引用跟踪主窗口、工具栏、搜索框和选中指示器，六轮关闭后均无残留。另在隔离进程中只查运行中的应用对象，CoreServices 记账很低；进一步读取全部应用图标时该项升至 9.64 MiB。该实验不是正常滚动负载，仍保留按可见行加载的原生图标。
- CPU 对照：同一诊断二进制跑 `--cpu`，两轮对调顺序，tick 3–57 平均单核占用分别为 3.56% → 4.72%、2.98% → 3.13%；快速滚动 tick 36–47 两轮均增加 0.33 个百分点。第一轮优化组详情页曾出现 20.44% 的半秒尖峰，第二轮同一阶段最高 1.92%。首轮同时有编译负载，不能将尖峰归因于分配器，也不能排除 CPU 回退。
- **整体未达标**：后台两组均高于 25 MiB，前台也并非每组都能保持在 40 MiB 内。短测不能替代长时间开窗、切页和 MCP 查询负载验收。

### 分配与回收对照

用 `cargo run --release --locked --offline -p pulse --features memory-stats -- --lifecycle-test --memory-cycles` 记录 Rust 活跃分配和峰值（`rust`、`rust_peak`，MiB）。只统计经 Rust 全局分配器请求的字节，不含原生框架直接分配、页内空闲和共享映射。默认构建不启用计数。另对测试 PID 运行 `footprint -p PID -f bytes` 核对 CoreServices 分类，验收不扣除此项。

- Release 诊断版、MCP 关闭，每组 6 轮，按相同时间点读数。两组系统分配器前台中位数 47.64 / 45.05 MiB，关窗后 40.89 / 39.40 MiB，Rust 活跃分配仅 0.029–0.062 MiB。**前后台均未达标**，不能用这组数据推断已开启 MCP 的长期占用。
- 仅在隔离副本更换 Rust 分配器为 mimalloc，对调运行顺序复测。第一组后台中位数 35.00 MiB，但 CoreServices 比对照少约 7 MiB；第二组 CoreServices 接近时为 40.14 MiB，未复现收益。另在首个零窗口读数后调用 `malloc_zone_pressure_relief(NULL, 0)`，六次均返回 0 字节。均未引入正式构建。
- 同一测试程序分别跳过、正常调用应用图标和占位图标接口，各 6 轮。后台中位数分别为 35.56 / 41.72 MiB，其中 CoreServices 中位数 2.70 / 7.92 MiB。单次配对无法确定图标的净成本，跳过图标仍未达标，正式版保留图标。
- MCP 合成对照：在单线程 Release 测试中，512 个可读进程、11 次快照、间隔 60 秒，按 `memory_growth` 返回前 10。以初始快照为基线，趋势历史新增的 Rust 活跃分配从 201800 降到 111944 字节；以完成预热为基线，查询新增分配峰值从 548180 降到 43399 字节。返回的 `data` 完全一致。这是 Pulse 内部的查询开销，不是独立桥接进程或主程序的物理占用。

## 发布前检查

构建 16 后台内存回归（Release，约 780 个进程）：

- 用上面的 `--memory-cycles` 对照构建 15 与本次修改。按 `windows=1 → 0` 计实际关窗次数，取每轮关窗后首个 `windows=0` 的 footprint。六轮分别为 40.61 / 44.49 / 47.84 / 51.14 / 54.44 / 58.34 MiB（旧）和 36.17 / 38.34 / 38.30 / 38.99 / 37.38 / 37.97 MiB（新）。新版第五轮首次读数在第 39 秒，非第 38 秒。该回放不启用 MCP。
- 另跑诊断回放，关窗后用 `vmmap -summary <测试进程 PID>` 看 `owned unmapped`。修复前前四轮为 3152 / 6304 / 9456 KiB / 12.3 MiB，每轮新增一张 1120 × 720 的 32 位画面（按页取整）。仅在真正关窗时清除 CPUI 呈现层的 IOSurface 后，前两轮不再有该项。原生测试覆盖主窗口、详情、隐藏窗口、设置和非呈现层。
- 临时隔离回放另开测试 socket，启用 MCP 并将后台间隔设为 2 秒。前五次关窗的首个读数由 40.64 增至 54.53 MiB（旧）、37.92 至 38.03 MiB（新）。两边均有定时事件跳过，第六次不作比较；新版有一次最新曲线点未连接。单独复测新版完成六次关窗，30.19 至 30.58 MiB，16 次后台概况查询均为 `ok`，各次查询时最新点均已连接。不同轮次的起始占用有变化，不把跨轮次差额算作优化收益。
- 这是短时开关窗回归，不代表长期内存上限。未达到 20 MiB 的后台目标。单独尝试过通知分配器释放缓存，六轮均返回 0 字节，未采用。

构建 10 前台内存对照（Release，单次配对，约 550–650 个进程）：原版在五个相同搜索状态下的 footprint 分别为 47.97、49.22、50.20、50.92、51.11 MiB，在用堆从 17.09 增至 18.39 MiB。对比第 6–105 秒的每秒读数，原版中位数 50.14 MiB，按最近使用的采样轮次淘汰图标、目标 128 项的实验版为 50.13 MiB。实验版每秒观测到的缓存图标像素最多 200 KiB，第 110 秒前台调用一次 `malloc_zone_pressure_relief(NULL, 0)` 返回 0 字节。未采用这两项改动。没有复现 69.2 MiB，短测不能判断长时间增长是否停止。

0.2.0 构建 10：本机 0.5 秒采样，约 640–670 个进程。按新旧、旧新顺序回放两轮，取每轮连续快速滚动 6 秒的 12 个进程 CPU 读数（tick 36–47），旧版峰值 29.7% / 30.6%，优化后 21.7% / 22.2%。最终包对应代码另测峰值 21.8%。打开详情的首个半秒仍出现过 10.0%，下一次为 2.9%；仅显示自身并保持详情打开时均值 2.5%。这是短时回放，不是空闲占用承诺。工作区 42 项通过、5 项默认跳过，其中 2 项实时采样测试另行通过。原生图表双线同步、悬停和暂停检查通过。

待复核：其中一次优化版测试进程冷启动时，外部计数器记录到约 100% 的半秒峰值，UI 日志从 tick 2 跳到 6。后续回放未复现；启动阶段不在上述滚动区间内。

0.2.0 构建 9：验证了前台 → 关闭最后一个窗口 → 重开时的应用模式切换（Regular → Accessory → Regular）。测试中将后台采样间隔改为 2 秒，确认只采集整机数据，不枚举进程，重开后窗口重新获得焦点、曲线连续。手动固定在程序坞的快捷方式不由 Pulse 管理。

0.2.0 构建 8 在 Apple M3、macOS 27.0.1 上完成本机预览验证。工作区 40 项通过，5 项默认跳过，其中 2 项实时采样测试另行通过。0.5 → 1 → 2 → 5 → 0.5 秒切换时，首批之后的 8 个 CPU 差值连续。860 和 1120 pt 测试窗口均验证了两次采样间的双图同步滚动、暂停和页面切换。部署目标 14.0 不代表已验证全部系统版本。

- [ ] 与活动监视器同频对照，记录缺失率、平均误差与峰值。
- [ ] Release 前台静置、后台运行各测 120 秒，连续滚动 30 秒，长跑 2 小时并关窗重开 20 次。分别跟踪 footprint、RSS、CPU 和线程数。
- [ ] 复测休眠唤醒、中文输入法、VoiceOver、独立 GUI 应用拒绝退出和系统接口不可用时的行为。
- [ ] 验证系统兼容性、第三方许可、签名公证和干净账户安装。普通进程退出依赖非公开接口，公开分发前需要重新评估。

## 后续方向

优先按网卡和物理磁盘查看趋势，再评估端口归属、硬件指标及摄像头和麦克风使用提示。隐私监控只提示活动，不采集内容。暂不做清理、应用聚合或额外的菜单栏监控面板。

## 构建 17：MCP 只读诊断

- 工作区 `cargo test --workspace --offline --locked` 55 项通过，7 项默认跳过。另行运行原生设置窗口与工具栏测试、`live_diagnostics`，以及双客户端 `live_mcp_bridge`，均通过。为避免干扰已安装版本，桥接测试在临时副本中仅替换套接字目录前缀，使用调试构建；正式包单独验证签名、ZIP 完整性和五项工具声明。
- 本机只读复测取得 IOAccelerator 百分比、进程网络计数、用户和系统服务清单、标准启动项登记及测试进程签名元数据。旧式登录项和 plist 不代表全部现代后台任务，跳过项和不可用来源会计入覆盖信息。签名只读元数据，不执行信任验证。
- 仍需验证：整机 GPU 在其他机型、不同负载下的对照；逐进程 GPU 无可靠来源，未开放。内存增长窗口使用合成快照验证，不视为泄漏判定。尚未完成构建 16/17 空闲 CPU、内存和六轮关窗的同机对照，设计目标不是实测结果。

## 构建 18：统一 AI 访问

- 旧版的 `mcp_enabled` 只触发一次升级确认，不作为新范围的授权。确认后仅保存 `mcp_read_only`。关闭时撤销接口、清空最近查询；旧版桥接仍可查询，但不提供客户端名称，需要重新加载 MCP 才能显示名称。
- 工作区 58 项通过，7 项默认跳过；格式、Clippy、AppKit 设置与菜单栏测试通过。原生测试等待主队列处理事件，验证状态切换、旧访问事件丢弃与未上报客户端的回退。签名与 ZIP 完整性通过；安装后核对构建号、进程路径和五项工具声明。未代用户确认授权，未使用安装版读取扩展数据。

## 构建 24：MCP 内存分析

- 工作区全特性测试 67 项通过，8 项默认跳过。格式、Clippy、应用签名、ZIP 完整性和正式包的六项只读工具声明通过。
- 另跑 `live_memory_child`：本机测试子进程仅查分类约 22 ms，再查分类和堆，两次合计约 1.13 s。核对分类、峰值、堆及退出后拒绝查询。单次读数不代表其他进程的耗时。
- 双客户端 `live_mcp_bridge` 在仅改套接字目录前缀的临时副本中验证。初次扩展断言误将资源能力的 `available` 当成授权标记 `enabled`，修正后复测通过：后台分析测试进程、分类求和、堆和峰值、跨客户端缓存均正常。
- 拒绝访问和未知输出格式通过模拟输入验证，未对受保护进程实测。其他 macOS 版本的输出格式和大型进程耗时尚未验证。无法核对总数时不返回分类；单项失败时查看 `coverage`，不将缺失值视为零。
