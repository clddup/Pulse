# 用 MCP 查询 Pulse

七个只读工具共用一个开关。升级后重新启动 Pulse 并让 AI 客户端重新加载 MCP 工具列表，无需改配置路径。

从 v0.2.0 构建 11 开始，Pulse 随应用提供本地 [stdio](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports) 桥接程序。可以问「我开的应用里，谁最占 CPU？」或「把 node 按内存排序，列出第一名的父进程链」。支持最近 60 秒的汇总曲线和有限的进程内存趋势，不保留历史进程排行。

## 让 AI 帮你配置

1. 从菜单栏选择「Pulse → 设置…」或按 **⌘,**。在「AI 访问」下打开「允许 AI 客户端访问」，确认授权。默认关闭，授权后重启仍有效。
2. 点击「复制指令」，粘贴到要接入的 AI 客户端。提示词已带上当前安装路径，要求 AI 按客户端格式合并配置、保留其他服务，并调用 `get_overview()` 验证连接。复制本身不会授权或修改客户端。
3. 如果客户端需要重启，重启后再问：「用 Pulse 查一下现在最占内存的 5 个进程。」若能列出工具但不能查询，检查 Pulse 是否运行、AI 访问是否打开、刷新是否暂停。

**升级提示**：因增加账户名和汇总曲线查询，旧授权需重新确认一次。确认前保持关闭；取消后仍可在设置中重新开启。其他偏好不变。

**访问状态**：开启后显示服务状态、最近一次查询的客户端与时间，以及复制配置的按钮。客户端名称来自 MCP 握手的 `clientInfo.name`，由客户端自行声明，不作为身份凭证；旧版桥接或未上报时显示「未知客户端」。仅调用查询工具才更新记录，握手和列举工具不算。只在内存保留最新一条，关闭访问时清空并收起详情。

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

Pulse 主进程内只有一套定时采样器。窗口和 MCP 独立读取同一份快照，窗口暂时没刷新时，MCP 也能拿到新一轮结果。客户端用 stdio 启动随应用分发的轻量桥接程序 `pulse-mcp`，通过本机 Unix 域套接字向主进程查询。桥接程序不打开窗口，不初始化 GUI，不直接读系统进程。主程序完全退出时提示启动 Pulse，不自动拉起。

- **AI 访问默认关闭**：不创建接口。关窗后继续运行仍是独立选项；如开启，延续只采整机 CPU 和内存的省电模式。
- **AI 访问开启、窗口打开**：常规资源读数来自最新快照。进程网络读数不足时可按需补采，连接和内存分析也可直接调用，不必先切到对应页面。查询不会改变界面的采样频率、页面、排序或搜索。
- **AI 访问开启、关窗后继续运行**：停止渲染、释放图标和表格缓存，保留进程采样。沿用用户的后台间隔（默认 5 秒），不常驻运行进程网络采集，不读取启动参数。即使客户端未连接也会有采样开销。
- **暂停或采样失败**：暂停时不查询。进程快照失效时，服务与启动清单仍可独立读取，但不关联旧进程。关闭 AI 访问立即拒绝新旧连接；若此时在后台，切回整机模式并丢弃进程表。

## 七个只读工具

1. `get_overview(trend_seconds?)`：五个资源页的底部汇总；传 1–60 可加上已有曲线。GPU 按需读取单个 IOAccelerator 报告的设备利用率，附独立时间戳；没有可靠来源时为 null。逐进程 GPU 未提供。
2. `list_processes(name?, pid?, sort?, limit?, offset?, group_by?, app_ref?)`：按名称包含匹配或精确筛选 PID，默认按 CPU 降序，默认 10 行、最多 50 行。PID 不与应用分组同用。支持下表中的资源排序和仅限单进程的 memory_growth。
3. `get_process(process_ref, include?)`：进程读数、父链和直接子进程。可传 `include:["identity","memory_growth","network","subtree"]`。只接受列表返回的引用，不按 PID 猜测。
4. `list_services(state?)`：当前用户 launchctl list 和系统域服务摘要。running、loaded_idle、unknown 表示观测状态；已加载但空闲不等于禁用。只有同用户且启动身份核实后才关联进程。
5. `list_startup_items(kind?, enabled?)`：旧式登录登记及标准 LaunchAgent / LaunchDaemon 目录，给出触发条件。仅在 launchd 有明确覆盖设置时标注 enabled 或 disabled，否则为 unknown。登记不代表每次启动都会运行。现代后台任务和审批状态未完整覆盖。
6. `get_memory_breakdown(process_ref, include_heap?)`：单个进程的物理内存分类、生命周期峰值、堆分配与碎片、增长趋势。不接受裸 PID 或应用分组引用。
7. `list_connections(name?, process_ref?, app_ref?, address?, protocol?, family?, state?, local_port?, remote_port?, include_addresses?, group_by?, limit?, offset?)`：只查当前用户进程的本地 TCP/UDP 套接字，调用时读取，不依赖「连接」页。

服务和启动项两个清单都支持 `name`、`scope`（user 默认，system 或 all）、`limit`（默认 20，最多 50）和 `cursor`。分页保持其余参数不变；15 秒缓存到期或权限变化后重新查询。以 observed_at_ms 和 coverage.domains 为准；覆盖不完整时只能说「在已查范围内未发现」。

## 按资源页查询

| 页 | `list_processes` 的 sort | `get_overview` 的范围 |
|---|---|---|
| CPU | cpu、cpu_time、threads | 系统、用户、闲置、逻辑核心、进程与可读线程数 |
| 内存 | memory、rss | 物理、已用估算、交换、联动、压缩、可清除 |
| 能耗 | power、energy、wakeups | 可读进程功率合计、覆盖数量、电池与供电状态 |
| 磁盘 | disk（总速率）、read_rate、write_rate、read、write | 存储设备读写速率和累计字节 |
| 网络 | network（总速率）、download、upload、received、sent | 活跃 en 接口收发速率和累计字节，不等于公网流量 |

例如，先用 `list_processes(name:"Pulse", sort:"power")` 查主进程的 `power_mw`（最近采样间隔平均功率）、`energy_j`（累计焦耳）、`wakeups_per_sec`（闲置唤醒率）。再用 `get_overview(trend_seconds:60)` 查 `energy.readable_power_mw` 和 `energy.coverage`。这是所有可读进程的合计，不是整机耗电，也不会按搜索词缩小。比较两个查询时核对 `generation`。

- `trends.points` 复用采样点，最多 128 点，仅保存在内存中。时间以最新快照为准，`continuous:false` 不与前一点连线，缺失读数为 null。授权、暂停或采样失败后重新积累。不能用当前排行断言过去峰值的来源。
- 进程查询的 `data.account` 包含当前 UID 和短用户名；行内还有 PPID、`started_at_ms`（Unix 毫秒）、`cpu_time_ns`。主行的 `role` 只复用前台已识别的角色，未知时为 null，不为 MCP 读取启动命令。
- 网络排序或详情的 `include:["network"]` 优先使用快照，必要时按需间隔约半秒读取两次 nettop 数字摘要，结果最多复用 5 秒。查看 measurement 和 coverage，低覆盖率不代表其他进程无流量。
- 进程和连接均可把 `next_offset` 作为下页的 `offset`，其余参数保持一致。每页都是实时读取，快照或连接变化时可能重复或漏行。

## 谁在监听端口？

传 `address` 匹配本地或远程 IP 文本。传 `group_by:"process"` 或 `"app"` 返回按连接数排序的 `groups`，含进程数、协议、端口与地址去重计数及连接状态统计。无应用归属的进程单列。传回 `process_ref` 或 `app_ref` 并省略分组可查明细。

- 「这个进程连同子进程一共用了多少内存？」先查列表，再传 `get_process(process_ref, include:["subtree"])`。默认不计算。返回 `data.subtree`，`members` 含自身及全部核实的后代，不受直接子进程 50 条展示限制。不跨越其他账户或 UID 不可读的节点。对照 `readable` 逐项报告 CPU（单核 100%）、内存（footprint 相加，非独占）、线程的可读数；无有效数据或溢出为 null。只反映这一次采样，不推算历史。
- 「谁在监听 8080？」用 `list_connections(local_port:8080, state:"listen")`。取该行的 `process_ref` 传给 `get_process` 可继续查看资源和父链，不能用裸 PID 替代。
- 「Chrome 有多少条已建立的连接？」用 `list_connections(name:"Chrome", state:"established")`，读取 `matched`。名称是忽略大小写的包含匹配，不是应用分组。指定某个进程时用 `process_ref`。
- 「这个进程连了哪些远端 IP？」默认返回完整的本地 IP（`local_address`）和远程 IP（`remote_address`），无对端时后者为 `null`。传 `include_addresses:false` 可省略两个地址字段。`local_scope` 分为回环（loopback）、通配（wildcard）和指定地址（specific）。监听不代表公网可达，不探测远端、反查域名或抓包。

条件同时生效。协议为 `tcp` 或 `udp`，地址族为 `ipv4` 或 `ipv6`。端口范围 1–65535。UDP 的 `state` 为 null，不能传 TCP 状态筛选。无对端时远程端口为 null。返回默认 20 行，最多 50 行；`truncated` 表示结果行截短，可缩小筛选范围。`matched` 和 `counts` 按截短前的匹配记录计数，重复或共享描述符不代表独立会话。

进程候选来自 `sampled_at_ms` 的快照，套接字另按 `data.observed_at_ms` 观测。检查 `coverage` 的候选数、未核实身份（unverified）、不可读进程（unreadable）、跳过的描述符（skipped_fds）和采集上限（limited）。短连接、新启动的进程或其他用户的服务可能不在结果中。**未查到不等于端口空闲。**

## 内存都用在哪了？

可以直接问：「用 Pulse 分析 Pulse 主进程的内存，列出占用最大的三类，再看看堆碎片和最近的增长趋势。」

先用 `list_processes(name:"Pulse")` 选中主进程而不是 `pulse-mcp`，把该行的 `process_ref` 原样传给 `get_memory_breakdown`。不需要切换窗口。只想看分类时传 `include_heap:false`，跳过较慢的堆分析。

- `memory_bytes` 和 `rss_bytes` 来自列表快照（`sampled_at_ms`）。`memory_growth` 复用现有历史。峰值 `peak_footprint_bytes` 是进程启动以来的最高物理内存占用。
- `footprint.categories_bytes` 按 macOS 的分类汇总为分配器管理的内存、分配器元数据、图形、CoreServices、栈、页表、映像段与 dyld、其他。各项之和等于本次诊断的 `footprint.total_bytes`，不一定等于较早的列表读数。
- `heap` 是另一种统计口径，包含分配数量、已分配字节、碎片字节及百分比。字节数由系统显示值换算，有舍入。不要把堆、RSS 或峰值与物理内存分类相加。碎片不等于可以立即释放的内存，也不能据此认定泄漏或定位代码行。
- 分类和堆分别按需调用系统的 `footprint` 和 `vmmap -summary`，不提升权限，不返回原始报告、地址或内存内容。堆分析默认开启，可能使目标短暂停顿，不建议循环调用。一次只分析一个进程，只有最近一份相同进程、相同选项的报告可在开始后 5 秒内复用。检查 `cached` 和各项的 `observed_at_ms`。
- 即使顶层 `status:ok`，也要看 `coverage.footprint`、`coverage.heap` 和 `coverage.peak`。权限或工具受限、超时、格式未知时，相应结果为 `null`。不查堆为 `not_requested`，分类失败时堆为 `skipped`。遇到 `busy` 请稍后重试。

## 访问范围与趋势

一个开关同时管理以下查询，不再单独授权。只读权限不允许 AI 改开关或操作进程。

- **应用身份、签名与脱敏路径**：允许 `identity` 和按外层应用包归组。签名元数据不代表已验证签名或可信发布者。使用 `group_by:"app"` 查询 applications，用 `app_ref` 查成员。没有归属证据的进程单列，不按名称或父子关系合并。内存为各成员 footprint 之和，不等于独占物理内存。
- **连接与端口**：查询默认包含完整的本地和远程 IP，无需逐次批准。Pulse 不缓存连接查询结果；客户端可能保留结果或发送给模型服务。
- **系统服务与启动项**：允许两个清单工具。清单不提供启动参数、环境变量或应用私有路径。

开启 MCP 后，利用已有快照约每分钟记录一次当前用户进程的内存，最多 512 个可靠身份、每个 11 点，只存在内存。暂停、授权变化或长时间断采后需重新积累。至少约 10 分钟、10 段中 8 段上涨且净增 ≥64 MiB 和 ≥20% 才标记持续增长；这不是泄漏结论。尚未积累足够读数返回 warming_up，不对成员变化的应用组计算趋势。

只提供本用户可见范围内的进程明细（UID 必须等于当前用户）；整机统计不受筛选影响。实时快照回答附采样时间、实际采样间隔、快照代次及状态。进程 CPU 按单核 100% 计，内存按字节返回。缺失值用 `null` 和原因区分，不填 0。进程名当作不可信文本，不拼成指令。

读取 `structuredContent` 或等价的文本 JSON。`status` 为 `ok` 时读取 `data`；`warming_up`、`paused`、`stale`、`sampling_failed` 时不返回旧表。时间戳 `sampled_at_ms` 为 Unix 毫秒，`interval_ms` 为相邻有效基线间隔，首次无基线时为 null。`get_process` 的 `ancestors` 从父进程开始，和 `children` 分别最多 50 项。收到 `process_changed_or_unavailable` 后重新查询列表。

## 实现边界

- 复用 `pulse-core::Monitor`，由现有 `Pulse::collect` 消费 `take()`，向查询端发布最近一份不可变 `Arc<Snapshot>`。不让 MCP 去抢占消费队列。保留计算差值所需的基线，不排队存进程表，不落盘。
- 在 `pulse/src/background.rs` 处理前后台与开关切换。AI 访问开启时使用 `Monitor::resident` 保留进程计数基线；关闭后回到整机采样。通过代次过滤切换前在途结果。
- 复用 `ProcessKey` 和 `Snapshot::parent`，对外只发可重新核实的引用。不可靠身份不接受后续查询，跨用户父子链到边界即停止。
- 套接字只允许当前本机用户：私有目录、双方核对对端 UID，禁用时关闭连接并移除端点。不监听 TCP。stdio 每行最多 64 KiB，本机查询请求最多 4 KiB、响应最多 256 KiB，最多 8 个并发连接。通常限时 2 秒，内存分析最多等待 5 秒。
- 只读工具白名单，不提供退出进程、修改设置、完整命令、环境变量、私人路径、通信内容或断开连接操作。明确告知用户：AI 客户端可能把结果发送给模型服务。

## 复测

打包后可运行双客户端回放。先关闭其他 Pulse 实例的 AI 访问。测试只发布测试进程自身的进程行，验证统一授权、暂停、后台切换、撤销与客户端复用。另可运行 `cargo test --locked -p pulse-macos --lib live_diagnostics -- --ignored --nocapture`，只打印本机数据源汇总，不打印名称和路径。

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
