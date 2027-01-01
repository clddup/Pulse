# 开发与验证

[首页](../README.md) · [使用指南](guide.md) · [MCP 接入](mcp.md) · [版本记录与待验证项](roadmap.md)

## 构建

环境要求见[快速开始](../README.md#快速开始)。在仓库根目录执行：

```sh
# 只运行桌面界面
cargo run --locked --release -p pulse

# 构建完整应用和 target/Pulse-Native-arm64.zip
./packaging/build.sh
codesign --verify --deep --strict "target/Pulse Native.app"
unzip -tq target/Pulse-Native-arm64.zip
```

单独运行桌面程序不会生成 `pulse-mcp` 可执行文件。验证 AI 访问时请运行 `target/Pulse Native.app`，预览版独立使用 local.pulse.native 的套接字，正式版的桥接程序不能连接预览版。打包脚本使用本地签名，不包含 Apple 公证。

CPUI 使用 crates.io 的 0.5.0 版本，cpui-render 使用随源码分发的 [0.5.0 分块显示补丁](../vendor/README.md)，不修改 Cargo 缓存。打包时把 [上游 LICENSE 和 NOTICE](../packaging/cpui/) 写入应用资源目录。升级依赖时核对这两份文件与新版本一致。

默认不透明窗口保留原有组件和绘制命令，按物理像素分带绘制、裁剪和复用 Core Animation 子层。普通窗口无需轮换全尺寸 IOSurface。关窗销毁显示层，不更改后台采样频率。

在图形会话内回放六个页面、搜索、详情、设置、关窗重开、树形视图和两次往返缩放：

```sh
cargo build --release --locked -p pulse --features lifecycle-test,cpui-render/verify-layers
MallocSpaceEfficient=1 target/release/pulse --lifecycle-test --memory-cycles --native-check
```

校验版每次提交后用 Core Animation 软件合成结果与原整帧光栅逐像素比较 RGB。此检查不包含系统标题栏和原生控件，不测性能。测内存和 CPU 时仅启用 `lifecycle-test`，不能使用校验版。

macOS 窗口相邻两次尺寸变化间隔小于 11 ms 时，在 16 ms 内合并中间尺寸，减少中间尺寸的图层更新。固定尺寸刷新与进程采样不受此限制。运行 `cargo test --locked -p pulse --test resize` 验证时序；在 2× 屏幕上连续放大、缩小主窗口并停在不同尺寸，检查最后一帧是否与窗口匹配，再检查滚动、打开详情和关窗。重绘峰值使用独立进程的生命周期峰值计数，不使用每秒一次的样本代替。

透明窗口和带壁纸窗口仍走 IOSurface 路径。仅此路径使用 `Options::spare_surface_idle_timeout`，在停止绘制 100 ms 后允许系统回收备用缓冲。当前显示的画面不受影响，渲染器销毁时由 CPUI 清理自己的图层。升级后用 `--lifecycle-test --memory` 检查打开详情、关闭主窗口和重开时的 IOSurface 占用。

## 代码入口

| 模块 | 职责 |
| --- | --- |
| [pulse](../pulse/src) | CPUI 界面、进程详情、搜索、后台运行和偏好设置 |
| [pulse-core](../pulse-core/src) | 调度采样、差分计算、进程身份、筛选、分组和汇总 |
| [pulse-macos](../pulse-macos/src) | 系统计数器、进程操作、AppKit 菜单和窗口、Core Animation 曲线 |
| [pulse-mcp](../pulse-mcp/src) | 本机只读查询、Unix 域套接字和 stdio 桥接 |

本机偏好保存在 `~/Library/Application Support/Pulse Native/preferences.toml`。指标口径见[资源读数](guide.md#资源读数)。

### 采样与身份

[Monitor](../pulse-core/src/monitor.rs) 维护一套定时采样。界面通过 `take()` 获取最新进程表和期间积累的趋势点；授权后 [MCP 服务](../pulse-mcp/src/ipc.rs) 通过 `subscribe()` 直接接收同一份快照，不等待界面刷新。订阅回调不能做耗时查询或重入采样器。

- 调速沿用有效基线。暂停、断采、计数回退或身份改变后，不跨间断计算速率。曲线的水平延伸不是新样本。
- [关窗后](../pulse/src/background.rs)，仅在开启后台运行时保留采样。未授权 MCP 时只采整机 CPU 和内存；授权后保留进程采样，网络、连接和内存诊断可按需查询。撤销授权后丢弃旧查询上下文。
- 进程按 `ProcessKey` 核实，不能仅凭 PID 重定向旧选择。退出操作还要核对所有者和审计令牌。系统接口不可用时禁用操作，不退回到按 PID 发送信号。详见[退出实现](../pulse-macos/src/exit.m)。

## 日常检查

```sh
git diff --check
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
```

提交问题时请附 macOS 版本、芯片、复现步骤、预期与实际结果。提交界面截图只用示例数据，不要包含真实进程、路径、地址或命令行。

### 界面预览与截图

```sh
# 主窗口：去掉 --dark 可预览浅色；可加 --compact 或 --settings
cargo run --locked -p pulse --features lifecycle-test -- --sample-window --tree --dark

# 离屏详情：输出到 target/screens，包含 memory-change.png
mkdir -p target/screens
PULSE_TEST_OUTPUT="$PWD/target/screens" cargo test --locked -p pulse inspector_
```

修改界面后核对浅色、深色和窄窗口，按需更新[首页](../README.md)及[使用指南](guide.md#内存变化)的截图。检查详情只有自身、有可核实后代和无法核实三种状态。

### 真机集成测试

以下测试默认跳过，按改动选择。不要一次运行全部 `live_` 测试，部分测试依赖指定的应用或桥接程序。

```sh
# 采样节奏、切换频率、回环连接
cargo test --locked -p pulse live_half_second_cadence -- --ignored
cargo test --locked -p pulse live_rate_switch_keeps_chart -- --ignored
cargo test --locked -p pulse live_connections_table -- --ignored

# MCP 双客户端：先打包，再关闭其他实例的 AI 访问，避免占用同一套接字
PULSE_MCP_BIN="$PWD/target/Pulse Native.app/Contents/MacOS/pulse-mcp" cargo test --locked -p pulse live_mcp_bridge -- --ignored
cargo test --locked -p pulse-macos --lib live_diagnostics -- --ignored
```

原生图标、菜单、剪贴板与窗口生命周期检查需要 macOS 图形会话：

```sh
mkdir -p target
clang -fobjc-arc -framework AppKit -framework ImageIO -framework CoreGraphics -framework UniformTypeIdentifiers pulse-macos/tests/icons.m -o target/check-icons
target/check-icons
for test in search status; do
  clang -fobjc-arc -framework AppKit -framework CoreGraphics -framework CoreText -framework QuartzCore "pulse-macos/tests/$test.m" -o "target/check-$test" && "target/check-$test" || exit 1
done
```

列表缓存 32 px 缩略图，只为当前详情保留一张独立的 96 px 大图。打开、切换和关闭详情不应改变列表像素。原生测试核对浅色、深色外观，工作区离屏测试覆盖 1×、2×。

搜索结果文字和已有缩略图立即显示。输入停止 135 ms 后再批量查询缺失的行图标，避免连续输入时反复唤醒，也给上一次提交的备用缓冲留出回收时间。清空搜索或打开详情不需要等待该计时器。暂停采样时也会由定时重绘完成加载。

离屏应用组的成功缩略图可复用 10 秒，正常最多 32 张（RGBA 128 KiB），紧凑模式最多 8 张（32 KiB）。不保留离屏组的路径或失败记录。过期项在更新时清理，恢复前再次检查；外观、缩放变化及进入后台会清空。进程图标仍按进程身份独立查询。

图标优先用 ImageIO 解码应用包声明的 `.icns`。只尝试 `/Applications`、`/System/Applications`、`/System/Library/CoreServices` 下的应用；进程还须匹配包声明的主可执行文件，不向上查找宿主。直接读取不跟随符号链接，限制 Info.plist 为 256 KiB、图标为 8 MiB。无法读取、格式不支持或全透明时，进程回退到自身的 `NSRunningApplication.icon`，应用组回退到对应包的 `NSWorkspace.iconForFile:`。原生大图也不可用时沿用缩略图或占位图。

构建 63 在本机用 49 个系统应用、两种外观和两个尺寸与混合方案预览逐像素对照，196 组一致。每组 49 个应用中有 48 个直接解码，Books 全透明，回退到系统图标。比较对象不是纯 AppKit：动态、主题或自定义图标可能与 Finder 不同。

## 性能验收

预览版默认做功能检查和打包。以下是可选回放，不属于日常检查；长测仅在发布前确认后进行。

```sh
# 0.5 秒采样，六轮搜索、关窗与重开；默认未开启 MCP
cargo run --locked --release -p pulse --features lifecycle-test -- --lifecycle-test --memory-cycles
```

[回放程序](../pulse/src/lifecycle.rs) 不读写用户偏好。可将 `--memory-cycles` 换成 `--cpu`（滚动与进程树）、`--memory-pages`（分页与重开）或 `--memory-foreground`（120 秒前台交互）。测试设置窗口时使用 `--features memory-stats -- --lifecycle-test --memory-controls`。

- 六轮回放取第 3、11、19、27、35、43 秒搜索前的完整列表，以及每轮关窗后首个 `windows=0` 的读数。缺轮不能算通过。用物理占用 `footprint`，不把 RSS、堆或峰值相加。
- 正式对照在同一台 Mac 上使用 Release 构建，记录系统版本、显示缩放、进程数和采样间隔。以构建 47（`5d331f9`）为基线，600–1000 个进程，前台 0.5 秒采样至少 30 分钟，覆盖空闲完整列表、图表交互，再做六轮关窗。MCP 开、关分开验证，桥接进程另列。短回放不能代替长测。
- 发布目标：主程序前台 ≤40 MiB、关窗后后台 ≤25 MiB；同负载下平均内存增量 ≤1 MiB，空闲 CPU 增量 ≤0.3 个百分点（单核 100%）。不以降低刷新频率或关闭功能达标，不新增常驻进程、线程或默认历史写盘。

[尚未通过的项目与历史对照](roadmap.md#待验证项)
