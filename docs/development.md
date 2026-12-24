# 开发与验证

[返回 Pulse](../README.md)

## 模块

- `pulse-core`：采样调度、计数差分、进程身份、排序与筛选。
- `pulse-macos`：读取 macOS 指标，封装进程操作和 AppKit 控件。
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

# 回放分页、搜索、关窗和重开，观察资源占用
cargo run --locked --release -p pulse --features lifecycle-test -- --lifecycle-test --memory-pages

# 原生工具栏、搜索框与图表动画
clang -fobjc-arc -framework AppKit -framework QuartzCore pulse-macos/tests/search.m -o target/check-search
target/check-search

# 菜单栏入口、关窗隐藏程序坞及恢复
clang -fobjc-arc -framework AppKit -framework QuartzCore pulse-macos/tests/status.m -o target/check-status
target/check-status
```

## 发布前检查

0.2.0 构建 9：验证了前台 → 关闭最后一个窗口 → 重开时的应用模式切换（Regular → Accessory → Regular）。测试中将后台采样间隔改为 2 秒，确认只采集整机数据，不枚举进程，重开后窗口重新获得焦点、曲线连续。手动固定在程序坞的快捷方式不由 Pulse 管理。

0.2.0 构建 8 在 Apple M3、macOS 27.0.1 上完成本机预览验证。工作区 40 项通过，5 项默认跳过，其中 2 项实时采样测试另行通过。0.5 → 1 → 2 → 5 → 0.5 秒切换时，首批之后的 8 个 CPU 差值连续。860 和 1120 pt 测试窗口均验证了两次采样间的双图同步滚动、暂停和页面切换。部署目标 14.0 不代表已验证全部系统版本。

- [ ] 与活动监视器同频对照，记录缺失率、平均误差与峰值。
- [ ] Release 前台静置、后台运行各测 120 秒，连续滚动 30 秒，长跑 2 小时并关窗重开 20 次。分别跟踪 footprint、RSS、CPU 和线程数。
- [ ] 复测休眠唤醒、中文输入法、VoiceOver、独立 GUI 应用拒绝退出和系统接口不可用时的行为。
- [ ] 验证系统兼容性、第三方许可、签名公证和干净账户安装。普通进程退出依赖非公开接口，公开分发前需要重新评估。

## 后续方向

优先按网卡和物理磁盘查看趋势，再评估端口归属、硬件指标及摄像头和麦克风使用提示。隐私监控只提示活动，不采集内容。暂不做清理、应用聚合或额外的菜单栏监控面板。
