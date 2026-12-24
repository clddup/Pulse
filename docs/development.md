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
clang -fobjc-arc -framework AppKit -framework QuartzCore pulse-macos/tests/search.m -o target/check-search
target/check-search

# 菜单栏入口、关窗隐藏程序坞及恢复
clang -fobjc-arc -framework AppKit -framework QuartzCore pulse-macos/tests/status.m -o target/check-status
target/check-status
```

前台回放不关闭主窗口。第 5 秒开始，每 20 秒一轮，共 5 轮；对比第 22、42、62、82、102 秒（CPU 页、仅自身一行、详情已关闭），最后 15 秒保持搜索。用 `footprint` 对照列表内存，`heap` 是分配器统计的在用字节，不要用两者之差直接估算泄漏。若日志跳秒或窗口、行数不符，需重测；抓取 `vmmap` 等诊断快照应和计时回放分开。

## 发布前检查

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
