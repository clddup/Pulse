<p align="center">
  <img src="docs/icon.png" width="88" height="88" alt="">
</p>

<h1 align="center">Pulse Native</h1>

> 独立渲染预览分支，非正式发布。进程监控、设置和 MCP 仍使用原有实现，CPUI 仍负责布局与输入；普通 macOS 窗口改用分块 Core Animation 图层。偏好与 MCP 地址和安装版隔离，首次使用需单独设置。详见[验证方法](docs/development.md)。

<p align="center">
  <strong>macOS 进程监视器</strong><br>
  查找占用端口的进程，打开它的工作目录，查看整个应用的资源占用。
</p>

<p align="center">
  <a href="packaging/Info.plist"><img alt="Preview v0.7.11 · Build 66" src="https://img.shields.io/badge/preview-v0.7.11%20%C2%B7%20build%2066-5856D6?style=flat"></a>
  <a href="#快速开始"><img alt="macOS · Apple Silicon" src="https://img.shields.io/badge/macOS-Apple%20Silicon-24292F?logo=apple&amp;logoColor=white"></a>
  <a href="rust-toolchain.toml"><img alt="Rust 1.100.0" src="https://img.shields.io/badge/Rust-1.100.0-B54B27?logo=rust&amp;logoColor=white"></a>
  <a href="docs/mcp.md"><img alt="MCP · 7 read-only tools" src="https://img.shields.io/badge/MCP-7%20read--only%20tools-007AFF"></a>
  <a href="LICENSE"><img alt="License: AGPL-3.0-or-later" src="https://img.shields.io/badge/license-AGPL--3.0--or--later-A42E2B?logo=gnu&amp;logoColor=white"></a>
</p>

<p align="center">
  <a href="#快速开始">快速开始</a> ·
  <a href="docs/guide.md">使用指南</a> ·
  <a href="docs/mcp.md">MCP 接入</a> ·
  <a href="docs/roadmap.md">版本记录</a> ·
  <a href="docs/development.md">开发文档</a> ·
  <a href="https://github.com/clddup/Pulse/issues">反馈问题</a>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/pulse-v0.7.1-dark.png">
    <img src="docs/pulse-v0.7.1-light.png" width="100%" alt="Pulse v0.7.1 主窗口：CPU 进程树展开 Terminal 下的两组 node 进程，顶部可切换到连接页，底部显示整机负载">
  </picture>
  <br>
  <sub>Pulse v0.7.1 · CPU 进程树与最近 60 秒的整机负载（示例数据）</sub>
</p>

## 快速开始

需要 Apple Silicon Mac、macOS 14 或更高版本、Xcode 命令行工具和 [Rustup](https://rustup.rs/)。在终端执行：

```sh
git clone https://github.com/clddup/Pulse.git
cd Pulse
./packaging/build.sh
open "target/Pulse Native.app"
```

直接打开 `target/Pulse Native.app`，不需要覆盖安装版。当前为本地签名的预览版，尚未经过 Apple 公证。

## 常用操作

| 想查什么 | 从这里开始 |
| --- | --- |
| 哪个进程占了 8080？ | 在「连接」搜索端口，[只看 TCP 监听项](docs/guide.md#连接与端口)。 |
| 多个同名的 node 分别在哪运行？ | 双击进程，[在 Finder 打开工作目录](docs/guide.md#定位进程)。 |
| 整个项目用了多少资源？ | 在进程页输入 [`cwd:/项目绝对路径`](docs/guide.md#项目筛选)，查看匹配项合计。 |
| Chrome 的多个进程合计占多少内存？ | 在「内存」页[按应用分组](docs/guide.md#应用分组与进程树)，展开查看成员。 |
| 单个进程的内存是否在增长？ | 打开进程详情，观察[自身内存变化](docs/guide.md#内存变化)。 |

Pulse 可独立使用，不主动上传进程列表。[MCP 只读查询](docs/mcp.md)默认关闭。开启后，同一账户的本机程序也能查询进程和连接信息，AI 客户端可能将结果发送给外部模型。
