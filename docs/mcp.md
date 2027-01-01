# 用 MCP 查询 Pulse

[首页](../README.md) · [连接客户端](#连接客户端) · [工具速查](#工具速查) · [查询示例](#查询示例) · [内存分析](#内存分析) · [结果与排错](#结果与排错)

Pulse 提供 7 个只读工具。它们共用一个开关，默认关闭。**开启后，同一 macOS 账户下运行的其他本机程序也可以查询，并非只授权给指定的 AI 客户端。**

- 进程和连接明细仅限当前用户。整机汇总不受界面搜索和分组影响。还可查询账户名、应用签名与脱敏路径、系统服务和启动项。
- 连接明细默认包含完整的本地和远程 IP。AI 客户端可能把结果发给外部模型。Pulse 不通过 MCP 提供工作目录、完整启动命令、环境变量、通信内容或进程控制。
- 授权重启后仍有效。可在设置中关闭，或从菜单栏波形图标选择「关闭 AI 访问（MCP）」。关闭后不再接受查询，无法撤回客户端已取得的数据。

## 连接客户端

1. 启动[打包好的 Pulse](../README.md#快速开始)，按 **⌘,** 打开「设置 → AI 访问」，开启「允许 AI 客户端访问」并确认。
2. 点击「复制指令」，粘贴给能修改自身 MCP 配置的客户端。复制操作本身不会修改客户端。要手动配置，使用「复制 JSON」。
3. 重新加载客户端的 MCP 服务，问「用 Pulse 查看现在最占内存的 5 个进程」。可在「最近访问」核对最近一次查询的时间。客户端名称由对方自报，不是身份凭证；握手和列举工具不算查询。

### 手动配置

客户端通过 stdio 启动 **`pulse-mcp`**，不是图形程序 `Pulse`。无需端口、参数或 API 密钥。按客户端要求合并配置，保留其他服务。以下示例适用于放在「应用程序」的 Pulse Native。直接运行预览包时，请使用其设置里的真实路径。预览版与正式版不共用授权或套接字：

```json
{
  "mcpServers": {
    "pulse": {
      "command": "/Applications/Pulse Native.app/Contents/MacOS/pulse-mcp"
    }
  }
}
```

如果移动了应用，请重新复制配置。升级后重启 Pulse 并重新加载客户端的工具列表；仅在设置提示旧授权失效时重新确认。

## 工具速查

| 工具 | 用途 | 常用参数 |
| --- | --- | --- |
| `get_overview` | 五个资源页的汇总、电池、可用时的设备 GPU 利用率 | `trend_seconds` 取 1–60；省略时只查当前值 |
| `list_processes` | 列出进程，或按外层应用包合计 | `name`、`pid`、`sort`、`group_by`、`app_ref` |
| `get_process` | 查询单个进程、父链和直接子进程 | 必填 `process_ref`；`include` 可选 `identity`、`memory_growth`、`network`、`subtree` |
| `list_connections` | 按需查看本机 TCP/UDP 套接字 | `process_ref`、`app_ref`、`name`、`address`、`local_port`、`remote_port`、`protocol`、`family`、`state`、`group_by`、`include_addresses` |
| `get_memory_breakdown` | 按需查看物理内存分类、两次读数间各项增减、峰值、堆与增长趋势 | 必填 `process_ref`；`include_heap` 默认开启 |
| `list_services` | 列出已加载的服务 | `state`：`running`、`loaded_idle` 或 `unknown` |
| `list_startup_items` | 列出登录与启动登记及触发条件 | `kind`、`enabled`；未知不等于禁用 |

进程默认返回 10 行，连接默认 20 行，每页最多 50 行。把 `next_offset` 传给下一次查询的 `offset`，保持其余条件不变。每页重新读取，可能重复或遗漏正在变化的记录。完整参数见客户端 `tools/list` 返回的 [工具声明](../pulse-mcp/src/main.rs)。

## 查询示例

下面用「工具名 + JSON 参数」表示一次调用。带尖括号的值由客户端替换为上一步返回的引用。

### 找出最耗资源的进程

- 上传最快的五个进程：`list_processes` → `{"sort":"upload","limit":5}`。
- Chrome 整个应用用了多少内存：`list_processes` → `{"group_by":"app","name":"Chrome","sort":"memory"}`。查看成员时传回 `app_ref`，去掉应用分组。不能确认应用归属时单列，不按名称合并。
- 最近一分钟可读进程的功率合计：`get_overview` → `{"trend_seconds":60}`。查看 `energy.readable_power_mw` 和 `energy.coverage`。这不是整机功率。曲线最多 128 点，`continuous:false` 表示断点；不记录历史进程排行。

| 指标 | `list_processes` 支持的 `sort`（降序） |
| --- | --- |
| CPU | `cpu`（默认）、`cpu_time`、`threads` |
| 内存 | `memory`、`rss`、`memory_growth`（仅单进程） |
| 能耗 | `power`、`energy`、`wakeups` |
| 磁盘 | `disk`（总速率）、`read_rate`、`write_rate`、`read`、`write` |
| 网络 | `network`（总速率）、`download`、`upload`、`received`、`sent` |

网络排序和显式查询网络读数优先使用快照，不足时可按需调用 `nettop`。请核对测量区间和可读范围。[界面与查询的统计口径](guide.md#资源读数)一致。

### 从端口追到进程树

1. 谁在监听 8080？用 `list_connections` → `{"local_port":8080,"state":"listen","include_addresses":false}`。无需打开「连接」页。即使省略地址，也可以用 `local_scope` 区分回环、通配和指定地址。监听不代表公网可达。
2. 它由谁启动？把该行的 `process_ref` 传给 `get_process` → `{"process_ref":"<引用>","include":["identity","subtree"]}`。也可以先用 `list_processes` 按 PID 查引用，不能直接用 PID 代替。签名信息不代表可信发布者。
3. 它和后代合计用了多少资源？看 `data.subtree` 的 `members` 和 `readable`。父链和直接子项各最多展示 50 项，汇总仍包括自身和所有能核实的同账户后代，不跨越其他账户或身份不明的中间节点。

连接查询支持 `group_by:"process"` 或 `group_by:"app"`，返回按连接数排序的 `groups`。名称按忽略大小写的子串匹配，`address` 匹配本地或远程 IP 文本。UDP 不能指定 TCP 状态。检查 `matched`、`counts` 和 `coverage`：短连接、其他账户或不可读进程可能未计入，空结果不代表端口空闲。

### 区分服务与启动项

`list_services` 回答「现在加载了什么」，已加载但空闲不等于禁用。`list_startup_items` 回答「登记了哪些启动方式」，覆盖旧式登录登记和标准 LaunchAgent / LaunchDaemon 目录，不完整覆盖现代后台任务和审批状态。只有明确的 launchd 覆盖设置才能据此判断启用或禁用。

两者都支持 `name`、`scope`（默认 `user`，也可选 `system` 或 `all`）、`limit`（默认 20，最多 50）。同一授权下，用户域和系统域分别缓存清单 15 秒。翻页时把 `next_cursor` 作为 `cursor`，不要改动筛选条件。游标失效后从第一页重新查询。以 `observed_at_ms` 和 `coverage.domains` 为准。

## 内存分析

先用 `list_processes` 取得目标的 `process_ref`，再调用 `get_memory_breakdown`。只想看分类可传 `{"process_ref":"<引用>","include_heap":false}`。

- `memory_bytes` 和 `rss_bytes` 来自快照。`peak_footprint_bytes` 是启动以来的峰值。`footprint.categories_bytes` 来自独立诊断，时间不同，总量可能和快照不同。
- 分类与堆分别调用系统的 `footprint` 和 `vmmap -summary`，不提升权限。堆分析可能使目标短暂停顿，不建议循环查询。相同目标和选项的最近一份报告可在开始后 5 秒内复用。注意 `cached` 及各项观测时间。
- 即使 `status:ok`，也请检查 `coverage.footprint`、`coverage.heap` 和 `coverage.peak`。缺失项不算零。堆、RSS、峰值不能与物理内存分类相加，碎片不等于可释放内存。

**刚才涨的是哪一类？** 先查一次，执行要复现的操作，距首次查询超过 5 秒后用同一 `process_ref` 再查。两次都可用 `include_heap:false`。例如，关窗后若主要减少的是 `graphics`，说明释放的主要是图形内存，不能由此断言堆泄漏。

- `footprint_change.status:ok` 时，`from_ms`、`to_ms` 是两次分类时间。`from_total_bytes` 为前次总量，`delta_bytes` 为净变化，等于 `categories_delta_bytes` 中八个增减值之和。负数表示下降。`malloc` 是分配器占用的物理页，不是仍在使用的对象大小。
- `baseline` 表示只有本次基线；`unavailable` 表示分类不可用，不用零代替。缓存命中只返回上次比较，不是新观测。同一授权下的客户端共用一个比较位置，核对时间再归因。仅保留上一次的数值基线，最多 10 分钟；切换进程、暂停、撤销授权或分类不完整后重新建立。

**最近十分钟是否持续增长？** 开启 AI 访问后，Pulse 约每分钟记录一次当前用户进程的物理占用，最多 512 个可靠身份、每个 11 点，仅保存在内存中。`memory_growth` 给出首末值、采样范围内的最低和最高值、上涨和下降次数及净变化；它不是上面两次分类读数的差。10 段里至少 8 段上涨且净增至少 64 MiB 和 20% 才标记持续增长，不代表存在泄漏。数据不足时返回 `warming_up`。暂停、授权变化或长时间断采后需重新积累。这与[详情窗口的自身内存变化](guide.md#内存变化)无关。

## 结果与排错

读取 `structuredContent` 或等价的文本 JSON。先看 `status`，再看 `data` 和可读范围。实时快照的 `sampled_at_ms` 是 Unix 毫秒，`interval_ms` 是有效采样间隔。比较两次响应时核对 `generation`；连接、清单和内存诊断另有观测时间。

| 现象 | 处理 |
| --- | --- |
| 提示「未找到 pulse-mcp」 | 使用打包生成的应用。单独运行桌面程序不会构建桥接程序。 |
| 能列工具但查不到数据 | 桥接程序不会自动启动 Pulse。检查主程序、AI 访问开关和暂停状态。关窗后仍要查询，请开启[后台运行](guide.md#设置)。 |
| `warming_up` / `paused` | 等待读数积累或恢复刷新，不拿旧数据作答。 |
| `stale` / `sampling_failed` | 等待有效快照；服务和启动项仍可独立查询，不关联旧进程。 |
| `process_changed_or_unavailable` | 重新列出进程并核实身份，不复用旧引用。 |
| `busy` | 稍后重试，避免并行重复诊断。 |
