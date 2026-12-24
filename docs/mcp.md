# 用 MCP 查询 Pulse

从 v0.2.0 构建 11 开始，Pulse 随应用提供本地 [stdio](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) 桥接程序。可以问「我开的应用里，谁最占 CPU？」或「把 node 按内存排序，列出第一名的父进程链」。结果来自最新一次采样，不能回溯过去的尖峰。

## 让 AI 帮你配置

1. 从菜单栏选择「Pulse → 设置…」或按 **⌘,**。在「AI 访问」下打开「允许 MCP 只读访问」，确认授权。默认关闭，授权后重启仍有效。
2. 从构建 13 起，点击「复制提示词」，粘贴到要接入的 AI 客户端。提示词已带上当前安装路径，要求 AI 按客户端格式合并配置、保留其他服务，并调用 `get_overview()` 验证连接。复制本身不会授权或修改客户端。
3. 如果客户端需要重启，重启后再问：「用 Pulse 查一下现在最占内存的 5 个进程。」若能列出工具但不能查询，检查 Pulse 是否运行、AI 访问是否打开、刷新是否暂停。

**授权范围**：开启后，同一 macOS 用户运行的其他程序也可以查询，不是只授权某个 AI 客户端。客户端可能把结果发给其模型服务。可在设置中关闭开关，或从菜单栏波形图标选择「关闭 AI 访问（MCP）」。关闭后已发出的数据无法撤回。

## 手动配置

如果 AI 无权修改客户端配置，点击「复制 JSON」（构建 12 为「复制配置」），按客户端要求合并到现有配置。命令指向 **`pulse-mcp`，不是 `Pulse`**。无需参数、端口或 API 密钥。安装到「应用程序」后配置如下：

```json
{
  "mcpServers": {
    "pulse": {
      "command": "/Applications/Pulse.app/Contents/MacOS/pulse-mcp"
    }
  }
}
```

保存后重新加载客户端的 MCP 服务，再调用 `get_overview()` 确认返回 `status: ok`。

## 谁负责采样

Pulse 主进程是唯一采样者。客户端用 stdio 启动随应用分发的轻量桥接程序 `pulse-mcp`，通过本机 Unix 域套接字向主进程查询。桥接程序不打开窗口，不初始化 GUI，不直接读系统进程。主程序完全退出时提示启动 Pulse，不自动拉起。

- **AI 访问默认关闭**：不创建接口。关窗后继续运行仍是独立选项；如开启，延续只采整机 CPU 和内存的省电模式。
- **AI 访问开启、窗口打开**：读前台已有快照，采样频率、页面、排序和搜索均不受查询影响。
- **AI 访问开启、关窗后继续运行**：停止渲染、释放图标和表格缓存，保留进程采样。沿用用户的后台间隔（默认 5 秒），不运行进程网络采集，不读取启动参数。即使客户端未连接也会有采样开销。
- **暂停或采样失败**：明确返回暂停、过期或暂不可用，不唤醒采样器。关闭 AI 访问立即拒绝新旧连接；若此时在后台，切回整机模式并丢弃进程表。

## 首版查询

1. `get_overview()`：整机 CPU、物理内存、已用内存估算、交换空间和进程数。
2. `list_processes(name?, sort?, limit?)`：名称包含匹配，不区分大小写；按 `cpu`（默认）、`memory` 或 `disk`（读写合计字节/秒）降序，默认 10 条、至多 50 条。返回进程引用、PID、名称和读数。
3. `get_process(process_ref)`：该进程的 CPU、内存占用、RSS、线程数、已核实的父级链和直接子进程。身份变化时要求重新查询，不按同一 PID 猜测。

只提供本用户可见范围内的进程明细（UID 必须等于当前用户）；整机统计不受筛选影响。每次回答附采样时间、实际采样间隔、快照代次及状态。进程 CPU 按单核 100% 计，内存按字节返回。缺失值用 `null` 和原因区分，不填 0。进程名当作不可信文本，不拼成指令。

读取 `structuredContent` 或等价的文本 JSON。`status` 为 `ok` 时读取 `data`；`warming_up`、`paused`、`stale`、`sampling_failed` 时不返回旧表。时间戳 `sampled_at_ms` 为 Unix 毫秒，`interval_ms` 为相邻有效基线间隔，首次无基线时为 null。`get_process` 的 `ancestors` 从父进程开始，和 `children` 分别最多 50 项。收到 `process_changed_or_unavailable` 后重新查询列表。

## 实现边界

- 复用 `pulse-core::Monitor`，由现有 `Pulse::collect` 消费 `take()`，向查询端发布最近一份不可变 `Arc<Snapshot>`。不让 MCP 去抢占消费队列。保留计算差值所需的基线，不排队存进程表，不落盘。
- 在 `pulse/src/background.rs` 处理前后台与开关切换。AI 访问开启时使用 `Monitor::resident` 保留进程计数基线；关闭后回到整机采样。通过代次过滤切换前在途结果。
- 复用 `ProcessKey` 和 `Snapshot::parent`，对外只发可重新核实的引用。不可靠身份不接受后续查询，跨用户父子链到边界即停止。
- 套接字只允许当前本机用户：私有目录、双方核对对端 UID，禁用时关闭连接并移除端点。不监听 TCP。stdio 每行最多 64 KiB，本机查询请求最多 4 KiB、响应最多 256 KiB，最多 8 个并发连接，单连接限时 2 秒。
- 只读工具白名单，不提供退出进程、修改设置、完整命令、环境变量、私人路径或网络连接。明确告知用户：AI 客户端可能把结果发送给模型服务。

## 复测

打包后可运行双客户端回放。先关闭其他 Pulse 实例的 AI 访问。测试只发布测试进程自身的进程行，验证暂停、后台切换、撤销与客户端复用。

```sh
./packaging/build.sh
PULSE_MCP_BIN="$PWD/target/Pulse.app/Contents/MacOS/pulse-mcp" cargo test --locked -p pulse live_mcp_bridge -- --ignored
```

构建 11：两个独立桥接进程完成握手、工具枚举和查询。另测单个打包后的桥接进程，握手及枚举后在访问关闭的状态下空闲 15 秒，footprint 中位数 1.2 MiB，观察到的 CPU 时间增量为 0。此数值不含 Pulse 主程序，不代表持续查询或开启后台进程采样的开销。

在同一台 Mac 上分别运行两个独立的 Release 进程，预热两次后，每 5 秒采样一次，共 12 个间隔。只记录数量和资源消耗。

```sh
cargo build --locked --release -p pulse-macos --example sampling_cost
target/release/examples/sampling_cost system
target/release/examples/sampling_cost processes
```

单核平均 CPU 百分比 = 各间隔 CPU 毫秒之和 ÷ 总经过毫秒 × 100。比较各次采样后 footprint 的均值，不把 RSS 与 footprint 相加。该测试只测现有采样路径，不包含界面、桥接进程、查询或历史存储。

本机基线（Build 10 源码，两个进程错开 2.5 秒启动，各测 60 秒）：仅整机平均 CPU 0.006%、footprint 2.04 MiB；加上 684–694 个进程及系统资源统计，平均 CPU 0.125%、footprint 3.06 MiB。按未舍入值计算，差额约为单核 0.12 个百分点和 1.03 MiB。未启用逐进程网络统计。此结果不能推算完整 MCP 的峰值或长期占用。

上线前需在真机复测 AI 关闭、开启但未连接、连接空闲、持续查询四种状态，合计主进程与所有桥接进程的 CPU 和 footprint。验证多客户端不增加采样次数、关窗后无绘制、慢查询不阻塞、关闭访问后旧连接无法继续取数，以及 PID 复用和权限变化时不返回错误目标。
