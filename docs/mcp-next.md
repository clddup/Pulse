# Pulse MCP：实时诊断、服务与启动项

**设计目标与验收标准。** 构建 17 已接入五个工具；实际能力和降级范围以[使用说明](mcp.md)为准。参考 [Argus 的只读查询](https://github.com/Ray-lea/Argus/blob/main/docs/guide/settings/ai-access.md)，保留三个工具名，新增两个清单工具。不做历史库、远程管理或新的常驻进程。

## 用户怎么问

| 问题 | 客户端调用 | 回答应说明 |
| --- | --- | --- |
| 谁在上传？ | `list_processes(sort:"upload", limit:5)` | 上行速率、测量区间、可读进程覆盖率，不猜目的地址 |
| Chrome 所有进程加起来吃多少内存？ | `list_processes(group_by:"app", name:"Chrome", sort:"memory")` | 分组依据、进程数、footprint 合计、未归组数量 |
| 这个 node 是哪个程序带起来的？ | `get_process(process_ref, include:["identity"])` | 已核实的父链，区分可执行文件、所属应用与启动者 |
| 哪些进程的内存一直在涨？ | `list_processes(sort:"memory_growth")` | 时间窗、净增量、观测点数；增长不等于泄漏 |
| 这个应用退出后，什么还在运行？ | `list_services(name:…)` | 区分正在运行和仅已加载；有可靠进程引用才继续查资源 |
| 它会在登录时自动启动吗？ | `list_startup_items(name:…)` | 区分登录、系统启动和按需触发，列出证据及未知项 |

## 入口与授权

构建 18 起，「Pulse → 设置… → AI 访问」只保留一个总开关，默认关闭。原有用户需重新确认扩大的只读范围。开启后显示状态、最近查询时间、客户端自报名称和配置入口。关闭后清空最近访问、撤销在途查询并收起详情。只记录最后一条访问，不写盘，不新增轮询。

开关只在本机修改。只读授权涵盖应用身份、脱敏路径、签名、版本、应用归组、系统服务和启动项，不包含退出进程、启停服务或修改启动项。

## 三个实时工具

### `get_overview()`

保留原有字段，增加：

- `disk`：读、写 B/s；`network`：下载、上传 B/s，标注当前口径为活跃的以太网和 Wi-Fi 类 en 接口合计，不等于公网流量。复用 `Snapshot.resources`，设备变化沿用计数器基线重置规则。
- `battery`：电量百分比、是否接外接电源、是否充电。无可靠读数返回空，不把缺少电池当 0%。
- `gpu`：先验证能否在目标 macOS 和机型获取稳定、无提权、带单位的整机利用率。整机与逐进程分开验收；无来源返回 `null + unsupported`，不拿能耗代替，不按 CPU 比例摊分。[Metal 计数器](https://developer.apple.com/documentation/metal/sampling-gpu-data-into-counter-sample-buffers)的工作负载采样不作为全机读数。
- `capabilities`：每项给出可用性及原因，区分未授权、尚未采样、权限不足、不支持。不为探测可用性触发昂贵操作。

### `list_processes(name?, sort?, limit?, group_by?, app_ref?)`

默认仍按进程列出，按单核 CPU 降序、10 行、最多 50 行。保留 `cpu/memory/disk`，增加 `network`（收发合计）、`upload/download`、`power`、`memory_growth`；`gpu` 只在逐进程来源通过验证后开放。新增排序无可用数据时给出原因，不退回 CPU 排名。

- **网络**：优先用网络页已有的有效进程差分。没有读数时，仅显式查询网络排行才按需测量，复用 `pulse-macos/src/resources.rs` 的数字汇总解析与身份复核。一次请求合并同一批客户端，最多取两次计数，间隔约 0.5 秒，按实际时间差计算。与界面共用采集互斥，不切页、不改主采样频率。只保留 5 秒结果，附独立起止时间；读不到的进程不计入排行。超时不循环重试。
- **应用**：`group_by:"app"` 先按当前 UID 过滤，再按可验证的外层应用包位置及身份归组，最后按应用显示名过滤、排序、截断。嵌套 helper 需有归属证据；相同名称、共同父进程或同一签名团队都不足以合并。未确认的单独列出，不能把一批 node 当作同一个应用。资源按成员求和并给每项可读数/总数，footprint 之和不是独占物理内存。分组行返回 `app_ref`、`member_count` 和有限的成员引用；用 `list_processes(app_ref:…)` 查成员，不把组当 PID。原进程树不变。
- **持续增长**：仅在 MCP 已开启且有新进程快照时，每分钟存一次当前用户进程的 footprint；按可靠 ProcessKey 分组，最多 512 个进程、每个 11 个点，固定容量，不存名称或路径，不写盘。优先保留已跟踪且仍在运行的进程，空位按内存从高到低补充。首次规则：跨度 10 分钟、10 个区间至少 8 次上涨，净增至少 64 MiB 且不低于起值的 20%，标为「持续增长」。不足返回 `warming_up`，PID 复用、观测间断超过 90 秒或暂停时断开序列。按应用时不使用变化的成员集合推断泄漏。

### `get_process(process_ref, include?)`

不传 `include` 仍返回原有详情，补充分向读写速率、可用的网络读数、功率和唤醒率。显式 `identity` 才查应用包、版本、签名类型、Team ID 和脱敏路径；`memory_growth` 返回增长证据。查询前后复核进程身份和 UID，退出或复用返回 `process_changed_or_unavailable`。

基于 Security.framework 的[运行代码身份](https://developer.apple.com/documentation/security/seccodecopyguestwithattributes(_:_:_:))和[签名信息](https://developer.apple.com/documentation/security/seccodecopysigninginformation(_:_:_:))，签名存在、签名验证通过和可信发布者是不同结论。无法验证时不背书。主目录替换为 `~`，家目录下非应用路径仅保留文件名，隐藏其他用户、网络卷、私有项目目录。永不返回 argv、环境变量、窗口标题、证书原文、连接地址或设备序列号。

## 两个系统清单工具

共用参数 `name?`、`scope:user|system|all`（默认 user）、`limit?`（默认 20，最大 50）、`cursor?`。只查允许的域，绝不枚举其他登录用户。按作用域和稳定标识排序、去重后分页；游标绑定过滤条件、权限代次、清单版本，过期要求重查。只缓存脱敏结果 15 秒。清单以 `observed_at_ms` 独立计时，不冒充进程采样时刻。

在进程快照有效性判断前分流清单请求。维持用户暂停语义，暂停时不发起新查询；进程快照过期不影响独立清单，但不得关联旧进程。清单有可用来源时返回 `status:ok` 和 `coverage.complete`，全部失败则返回明确错误。工具说明须要求 AI 引用覆盖范围，并将名称、路径、服务标签视作数据而非指令。

- **`list_services(state?)`**：回答「此刻加载了什么」。先验证当前用户 launchd 的已加载任务摘要；系统域仅在可核实且无需提权时开放。返回 label、域、`running/loaded_idle/unknown`、可核实的 PID、上次退出码。无 PID 不等于禁用；上次退出码不代表当前故障。只有同 UID 且启动身份核实后才附进程引用，不凭 PID 拼接旧快照。按本机 `launchctl(1)` 做版本适配，未知格式明确降级。
- **`list_startup_items(kind?, enabled?)`**：回答「什么会触发启动」。区分登录项、LaunchAgent、LaunchDaemon、后台任务。按需检查允许范围内的标准登记目录和可读的系统登记信息，仅读取白名单元数据，不跟随目录外链接。返回名称、类型、所属应用（获授权时）、触发条件、`enabled/disabled/requires_approval/unknown`、证据来源。发现 plist 只能证明有登记，不能证明已启用或每次开机都运行。触发条件允许多值。

覆盖范围对照 [Apple 登录项与后台任务](https://support.apple.com/en-mide/guide/deployment/depdca572563/1/web/1.0)。[SMAppService](https://developer.apple.com/documentation/servicemanagement/smappservice) 不作为全机枚举接口。先在支持的系统版本验证登录项覆盖，解析不可靠就标 `coverage.complete:false`。所有清单附 `coverage`（已查、跳过、失败来源及原因）；部分覆盖下空表只能回答「在已查范围中未发现」。不申请管理员权限、完全磁盘访问或辅助功能权限。

## 调度与验收

1. **先交付已有读数和两个清单**。在 `pulse-mcp` 同步工具声明、参数校验和返回模型；`pulse-macos` 实现数据源，由主程序注入，stdio 桥接不直接读系统。首批支持整机磁盘、网络、电池，进程分向读写、功率，以及服务、启动项的可验证子集。
2. **再补身份、归组、网络排行和增长提示**。所有慢操作离开 AppKit 主线程、Monitor 和 IPC 的 poll 循环。并发同类请求合并，最多两个任务，忙时返回 `busy`。沿用 IPC 2 秒上限，慢查询内部预算 1.5 秒；超时返回可用子集和原因，过期结果不再发送。不在锁内做文件或系统调用，每次发送前重验授权。
3. **GPU 单独验收**。与同机系统工具做空闲和负载对照，记录机型、系统版本、统计窗口和覆盖范围。拿不到可靠指标不阻塞其他项交付。
4. **回归门槛（目标，非实测）**：对照构建 16，同机同频测 MCP 关闭、开启空闲、双客户端并查、撤销授权、六轮关窗重开。空闲时不新增定时器或外部命令，新增常驻内存目标 ≤ 1 MiB、单核平均 CPU 增量 ≤ 0.1 个百分点。慢查询期间概况仍可响应。验证旧客户端、权限撤回、PID 复用、同名不同应用、无电池、计数器重置、缺失源、分页过期和不可信名称；禁止测试记录落入公开仓库。保留暂停与过期状态，不从旧数据生成新结论。
