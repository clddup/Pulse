<p align="center">
  <img src="docs/icon.png" width="88" height="88" alt="">
</p>

<h1 align="center">Pulse</h1>

<p align="center">
  <strong>macOS 进程监视器</strong><br>
  实时查看资源占用，沿进程树追溯启动命令，或通过 MCP 分析进程内存。
</p>

<p align="center">
  <a href="packaging/Info.plist"><img alt="Preview v0.2.0 · Build 47" src="https://img.shields.io/badge/preview-v0.2.0%20%C2%B7%20build%2047-5856D6?style=flat"></a>
  <a href="#快速开始"><img alt="macOS · Apple Silicon" src="https://img.shields.io/badge/macOS-Apple%20Silicon-24292F?logo=apple&amp;logoColor=white"></a>
  <a href="rust-toolchain.toml"><img alt="Rust 1.100.0" src="https://img.shields.io/badge/Rust-1.100.0-B54B27?logo=rust&amp;logoColor=white"></a>
  <a href="docs/mcp.md"><img alt="MCP · 7 read-only tools" src="https://img.shields.io/badge/MCP-7%20read--only%20tools-007AFF"></a>
  <a href="LICENSE"><img alt="License: AGPL-3.0-or-later" src="https://img.shields.io/badge/license-AGPL--3.0--or--later-A42E2B?logo=gnu&amp;logoColor=white"></a>
</p>

<p align="center">
  <a href="#快速开始">快速开始</a> ·
  <a href="#使用示例">使用示例</a> ·
  <a href="docs/mcp.md">MCP 接入</a> ·
  <a href="docs/roadmap.md">产品路线图</a> ·
  <a href="docs/development.md">开发文档</a> ·
  <a href="https://github.com/clddup/Pulse/issues">反馈问题</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/process-tree-dark.png">
    <img src="docs/process-tree-light.png" width="1000" alt="Pulse 的 CPU 视图：展开 Terminal 下的两组 node 进程，对比 CPU 和内存占用">
  </picture>
  <br>
  <sub>CPU 视图 · Terminal 下的两组 node 进程与最近 60 秒的整机负载（示例数据）</sub>
</p>

## 为什么用 Pulse

- **应用占用** · 把同一个应用的多个进程合并看总量，再展开找出最忙的渲染、扩展或 GPU 进程。
- **进程溯源** · 按名称、PID 或启动命令搜索，进程树保留匹配项的父级路径。双击查看进程和父进程各自的启动命令。
- **五种资源视图** · 切换 CPU、内存、能耗、磁盘和网络时，搜索条件和选中进程保持不变。每页独立记住排序和列宽。
- **连接与端口** · 查看进程正在监听的端口和已建立的连接，按地址、端口或进程筛选，双击打开进程详情。
- **实时趋势** · 最快每 0.5 秒采样一次，切换频率不重置曲线。遇到短时峰值，可以暂停刷新，慢慢搜索和排序。
- **菜单栏后台运行** · 开启后，关窗即可收起程序坞图标。前台和后台的采样间隔可以分别设置。
- **[MCP 只读查询](docs/mcp.md)** · 让 AI 查进程关系、连接与端口、网络流量、内存分布、系统服务和启动项。默认关闭，可随时撤销。

## 快速开始

在搭载 Apple Silicon 的 Mac 上从源码构建。需要 macOS 14 或更高版本、Xcode 命令行工具和 [Rustup](https://rustup.rs/)。仓库已锁定 Rust 工具链版本。

```sh
git clone https://github.com/clddup/Pulse.git
cd Pulse
./packaging/build.sh
open target/Pulse.app
```

将 `target/Pulse.app` 拖入「应用程序」即可安装。构建脚本同时生成 `target/Pulse-arm64.zip`。应用使用本地签名，尚未经过 Apple 公证。

只想直接运行？在仓库根目录执行 `cargo run --locked --release -p pulse`。

## 使用示例

### 谁占用了 8080 端口？

打开「连接」，按 **⌘F** 输入 `8080`。数字精确匹配本地端口、远程端口或 PID。点右上角暂停按钮左侧的过滤按钮只看 TCP 监听项，核对「本地端口」，双击该行查看进程详情。右键选择「转到进程」，可在原来的资源页定位该进程。也可以复制单个地址、端口、进程名或 PID，或临时置顶一条连接。切页、关窗或连接消失后取消置顶。

「退出进程」会请求**整个进程**退出，可能影响它的其他连接。确认前请核对进程名和 PID。

「网络」看流量，「连接」看当前可读的 TCP 和 UDP 套接字。UDP 没有 TCP 连接状态。看到「部分可读」时，悬停查看缺失范围；没有匹配项不代表端口一定空闲。离开该页或关窗后停止定时采集。MCP 可按需查一次，不写入连接历史。

### 同一个进程有很多条连接，怎么合并？

在「连接」页打开左上角的菜单，在「显示方式」中选择 **按进程分组（⌘3）** 或 **按应用分组（⌘9）**。选择「连接列表」恢复平铺。连接页单独记住分组方式，不改变 CPU、内存等页面的布局。

按进程时，同名但不同 PID 的进程分开显示。按应用时，只有同一用户、同一外层应用包的进程才会合并，无法确认应用的按进程显示。只有一条连接时直接显示明细。分组只统计符合当前筛选条件的连接，地址和端口相同时显示原值，不同时显示去重后的数量。

点击箭头或双击分组展开，查看每条连接的进程、PID 和端点。搜索时自动展开匹配项。在具体连接上右键或双击可操作对应进程，汇总行不会代替某个进程执行操作。

### Chrome 有几十个 Helper，一共占多少内存？

切到「内存」，按 **⌘9** 或选择「显示 → 按应用分组」。同一用户、同一最外层应用包的多个进程合并为一行，点击箭头展开。单个进程或归属不明的进程仍然单列。汇总行不能退出或复制 PID。

搜索时只展开匹配的成员，组名旁的数量和用量仍按整组计算。`≥` 表示仅合计有读数的成员，`—` 表示不可用。内存合计不等于关闭应用后能释放的内存。

Pulse 根据 Chromium、Electron 和 Firefox 的启动标记及部分 WebKit 服务名区分进程角色。无法识别时保留原名。角色不是具体网页标题或扩展名称，悬停可查看原进程名。

### 一排同名的 `node`，哪个是开发服务器？

1. 按 <kbd>⌘</kbd> + <kbd>F</kbd> 搜索 `node`，再按 <kbd>⌘</kbd> + <kbd>3</kbd> 切换到进程树。
2. 对照 CPU 列和父进程，区分从终端、编辑器或其他应用启动的任务。每行只统计该进程自身的用量。
3. 双击目标，查看启动时间和路径。若仍有疑问，在「启动命令」旁点「显示完整」，核对脚本名和参数。

点击搜索框左侧的放大镜，选择「启动命令」。也可以选「显示 → 搜索启动命令…」，或直接在搜索框输入 `cmd:worker.js`、`cmd:--port 3000`。按字面匹配，不执行命令。只搜索当前用户可读取的参数，不含环境变量；底栏显示可读范围。按 Esc 清空。不会根据 `npm run dev` 猜测实际的构建工具。

「用户」列显示运行进程的实际账户名。第三方软件也可以用 `root` 运行，不能仅凭用户名判断进程是否由 macOS 提供。查不到用户名时显示 `—`，双击进程可在详情里查看 UID。

如需结束任务，右键选择「退出进程…」。Pulse 会核实目标是否属于当前用户，只向选中的进程发送退出请求，不会自动强制退出，也不会向整棵进程树发送信号。

### 用 MCP 查询六个资源页

在「设置 → AI 访问」中开启「允许 AI 客户端访问」，点「复制指令」，粘贴给能修改自身 MCP 配置的 AI 客户端。保持 Pulse 运行，接入后可以直接问：

> 用 Pulse 列出我的进程中内存占用最高的 5 个。排第一的进程把内存用在了哪里？最近 10 分钟有没有持续增长？

Pulse 按需分析单个进程，列出堆、图形、线程栈等分类，以及内存峰值和堆碎片。历史不足时会提示仍在采样。碎片大小不等于可释放的内存，持续增长也不能单独证明泄漏。

> 用 Pulse 查主程序的平均功率、累计能量和闲置唤醒率，再看最近一分钟可读进程的功率合计。

CPU、内存、能耗、磁盘和网络可查进程指标与底部汇总曲线。曲线是汇总值，不保留每一秒的进程排行。进程和连接明细只限当前账户，汇总不受搜索框筛选影响。

> 用 Pulse 查我的进程里谁在监听 8080，是否只监听本机？再查 Chrome 有多少条已建立的 TCP 连接。

不用打开「连接」页。连接查询支持按应用或进程分组，默认返回完整的本地和远程 IP、端口和连接状态。新版增加了账户名和汇总曲线，原先开启 AI 访问的用户需重新确认授权，并让客户端重新加载 MCP 服务。

[查看 7 个只读工具、配置步骤和授权范围 →](docs/mcp.md)

### 调整采样频率

从菜单栏选择「Pulse → 设置…」，或按 <kbd>⌘</kbd> + <kbd>,</kbd>。外观、前后台采样频率、后台运行和 MCP 访问权限会自动保存。

左上角的「所有进程 · 列表」同时显示当前范围和显示方式。打开菜单后，两组各选一项，例如「我的进程 · 进程树」。右键点进程表头，或选「显示 → 显示列」调整列。

| 模式 | 采样间隔（秒） | 默认 | 采集范围 |
| --- | --- | --- | --- |
| 窗口打开 | 0.5、1、2、5 | 1 秒 | 进程和整机指标，网络页定时采集进程流量，连接页定时采集套接字；MCP 另可按需查询 |
| 关窗后继续运行 | 1、2、5、10、15、30 | 5 秒 | 默认仅整机 CPU 和内存；开启 MCP 后也采集进程 |

后台运行默认关闭。开启「关闭窗口后继续运行」并关闭最后一个窗口后，Pulse 只保留菜单栏入口。点击菜单栏的波形图标，选择「显示主窗口」恢复窗口和程序坞图标，或选择「退出 Pulse」完全退出。

<details>
<summary>查看键盘快捷键</summary>

| 快捷键 | 操作 |
| --- | --- |
| ⌘, | 打开设置 |
| ⌘F | 搜索名称或 PID |
| ⌘1 / ⌘2 | 查看全部进程 / 我的进程 |
| ⌘3 | 切换列表和进程树；在连接页切换按进程分组 |
| ⌘9 | 切换列表和应用分组，连接页单独记忆 |
| ← / → | 折叠或展开分支 |
| ⌘4 – ⌘8 | 依次切换 CPU、内存、能耗、磁盘和网络 |
| ⌘I | 查看选中进程的详情 |
| Esc | 清空搜索；搜索为空时取消选中 |

</details>

## 隐私

Pulse 不主动上传进程列表，历史曲线只保存在内存中。开启「允许 AI 客户端访问」后，同一用户下的本机程序可以只读查询整机概况、本用户的进程和连接、应用签名与脱敏路径、服务及启动项。连接查询默认包含完整的本地和远程 IP。授权将在重启后保留。AI 客户端可能把结果发给外部模型。MCP 不提供启动参数或进程控制。

完整参数默认隐藏，可能包含令牌、密码或私人路径。复制命令或分享截图前，请先检查敏感信息。

## 参与开发

Pulse 使用 Rust、[CPUI](https://docs.rs/cpui/0.4.0/cpui/) 和 AppKit 构建。[pulse-core](pulse-core) 负责采样与计算，[pulse-macos](pulse-macos) 封装系统接口，[pulse](pulse) 实现桌面界面，[pulse-mcp](pulse-mcp) 提供本机查询和 stdio 桥接。

- **报告问题**：在 [Issues](https://github.com/clddup/Pulse/issues/new) 附上 macOS 版本、芯片型号、复现步骤和预期结果。
- **提交改动**：先阅读[开发与验证指南](docs/development.md)，运行格式检查、Clippy 和工作区测试，再提交 Pull Request。修改界面时请使用示例数据截图。

## 许可证

Pulse 采用 [GNU Affero General Public License](LICENSE) 第 3 版或任何后续版本（`AGPL-3.0-or-later`）。第三方依赖遵循各自的许可证。
