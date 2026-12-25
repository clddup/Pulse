<p align="center">
  <img src="docs/icon.png" width="104" height="104" alt="">
</p>

<h1 align="center">Pulse</h1>

<p align="center">
  <strong>为 Apple Silicon Mac 设计的进程监视器</strong><br>
  找出占用资源的进程，看看是谁启动了它。
</p>

<p align="center">
  <a href="pulse/Cargo.toml"><img alt="Preview v0.2.0" src="https://img.shields.io/badge/preview-v0.2.0-5856D6?style=flat"></a>
  <a href="#快速开始"><img alt="macOS · Apple Silicon" src="https://img.shields.io/badge/macOS-Apple%20Silicon-24292F?logo=apple&amp;logoColor=white"></a>
  <a href="rust-toolchain.toml"><img alt="Rust 1.100.0" src="https://img.shields.io/badge/Rust-1.100.0-B54B27?logo=rust&amp;logoColor=white"></a>
  <a href="https://docs.rs/cpui/0.4.0/cpui/"><img alt="CPUI 0.4.0" src="https://img.shields.io/badge/CPUI-0.4.0-007AFF"></a>
  <a href="LICENSE"><img alt="License: AGPL-3.0-or-later" src="https://img.shields.io/badge/license-AGPL--3.0--or--later-A42E2B?logo=gnu&amp;logoColor=white"></a>
</p>

<p align="center">
  <a href="#快速开始">快速开始</a> ·
  <a href="#使用示例">使用示例</a> ·
  <a href="docs/development.md">开发文档</a> ·
  <a href="https://github.com/clddup/Pulse/issues">反馈问题</a>
</p>

<p align="center">
  <img src="docs/preview.png" width="900" alt="Pulse 深色模式：展开 Terminal 的子进程，对照每个进程的 CPU、内存和线程数，以及下方的整机负载曲线">
  <br>
  <sub>进程树与最近 60 秒的 CPU 负载 · 使用示例数据</sub>
</p>

## 为什么用 Pulse

- **进程溯源** · 按名称或 PID 搜索，进程树保留匹配项的父级路径。双击查看进程和父进程各自的启动命令。
- **五种资源视图** · 切换 CPU、内存、能耗、磁盘和网络时，搜索条件和选中进程保持不变。每页独立记住排序和列宽。
- **实时趋势** · 最快每 0.5 秒采样一次，切换频率不重置曲线。遇到短时峰值，可以暂停刷新，慢慢搜索和排序。
- **可选后台模式** · 关窗后默认只采集整机 CPU 和内存。重开窗口，最近一分钟的趋势还在。
- **[MCP 只读查询](docs/mcp.md)** · 让 AI 查上传排行、内存增长、应用总占用和后台服务。默认关闭，授权后可随时在设置中撤销。

## 快速开始

当前版本为 **v0.2.0 预览版**，从源码构建。需要 Apple Silicon Mac、Xcode 命令行工具和 [Rustup](https://rustup.rs/)。仓库已锁定 Rust 工具链版本。

```sh
git clone https://github.com/clddup/Pulse.git
cd Pulse
./packaging/build.sh
open target/Pulse.app
```

将 `target/Pulse.app` 拖入「应用程序」即可安装。构建脚本同时生成 `target/Pulse-arm64.zip`。应用使用本地签名，尚未经过 Apple 公证。

只想直接运行？在仓库根目录执行 `cargo run --locked --release -p pulse`。

## 使用示例

### 一排同名的 `node`，哪个是开发服务器？

1. 按 <kbd>⌘</kbd> + <kbd>F</kbd> 搜索 `node`，再按 <kbd>⌘</kbd> + <kbd>3</kbd> 切换到进程树。
2. 对照 CPU 列和父进程，区分从终端、编辑器或其他应用启动的任务。每行只统计该进程自身的用量。
3. 双击目标，查看启动时间和路径。若仍有疑问，在「启动命令」旁点「显示完整」，核对脚本名和参数。

如需结束任务，右键选择「退出进程…」。Pulse 会核实目标是否属于当前用户，只向选中的进程发送退出请求，不会自动强制退出，也不会向整棵进程树发送信号。

### 让 AI 找出最占内存的进程

在「设置 → AI 访问」中开启「允许 AI 客户端访问」，点击「复制指令」，发给能修改自身 MCP 配置的 AI 客户端。接入后直接问：「用 Pulse 查一下最占内存的 5 个进程，它们分别是谁启动的？」还可以追问：「第一名的内存主要用在哪？堆碎片有多少？」[配置说明与授权范围](docs/mcp.md)

### 调整采样频率

从菜单栏选择「Pulse → 设置…」，或按 <kbd>⌘</kbd> + <kbd>,</kbd>。外观、前后台采样频率、后台运行和 MCP 访问权限会自动保存。点工具栏左侧的「所有进程」或「我的进程」，可以切换进程范围、选择显示列。

| 模式 | 采样间隔（秒） | 默认 | 采集范围 |
| --- | --- | --- | --- |
| 窗口打开 | 0.5、1、2、5 | 1 秒 | 进程和整机指标，进程流量仅在网络页采集 |
| 关窗后继续运行 | 1、2、5、10、15、30 | 5 秒 | 默认仅整机 CPU 和内存；开启 MCP 后也采集进程 |

后台运行默认关闭。开启「关闭窗口后继续运行」并关闭最后一个窗口后，Pulse 只保留菜单栏入口。点击菜单栏的波形图标，选择「显示主窗口」恢复窗口和程序坞图标，或选择「退出 Pulse」完全退出。

<details>
<summary>查看键盘快捷键</summary>

| 快捷键 | 操作 |
| --- | --- |
| ⌘, | 打开设置 |
| ⌘F | 搜索名称或 PID |
| ⌘1 / ⌘2 | 查看全部进程 / 我的进程 |
| ⌘3 | 切换列表和进程树 |
| ← / → | 折叠或展开分支 |
| ⌘4 – ⌘8 | 依次切换 CPU、内存、能耗、磁盘和网络 |
| ⌘I | 查看选中进程的详情 |
| Esc | 清空搜索；搜索为空时取消选中 |

</details>

## 隐私

Pulse 不主动上传进程列表，历史曲线只保存在内存中。开启「允许 AI 客户端访问」后，同一用户下的本机程序可以只读查询整机概况、本用户的进程、应用签名与脱敏路径、服务及启动项。授权将在重启后保留。AI 客户端可能把结果发给外部模型。MCP 不提供启动参数或进程控制。

完整参数默认隐藏，可能包含令牌、密码或私人路径。复制命令或分享截图前，请先检查敏感信息。

## 参与开发

Pulse 使用 Rust、CPUI 和 AppKit 构建。[pulse-core](pulse-core) 负责采样与计算，[pulse-macos](pulse-macos) 封装系统接口，[pulse](pulse) 实现桌面界面。

- **报告问题**：在 [Issues](https://github.com/clddup/Pulse/issues/new) 附上 macOS 版本、芯片型号、复现步骤和预期结果。
- **提交改动**：先阅读[开发与验证指南](docs/development.md)，运行格式检查、Clippy 和工作区测试，再提交 Pull Request。修改界面时请使用示例数据截图。

## 许可证

Pulse 采用 [GNU Affero General Public License](LICENSE) 第 3 版或任何后续版本（`AGPL-3.0-or-later`）。第三方依赖遵循各自的许可证。
