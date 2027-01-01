# Pulse Native：CPUI 的 macOS 显示后端

基于 crates.io 的 `cpui-render 0.5.0`，原始 .crate SHA-256：
`5891e64ef429becf48aef97e26aa7ba28f3aff24f43b7123f6e5f7e08a13b0bd`。
根清单的 patch 仅影响此工作树。上游的 LICENSE 和 NOTICE 随包分发。

- `Cargo.toml` 和 `build.rs`：仅在 macOS 编译 Objective-C 图层桥。可选的
  `verify-layers` 重新绘制整个窗口并按 RGB 核对实际组合结果，不能用于性能测试。
- `src/renderer.rs`：保留 CPUI 的布局、事件、字形及绘制命令。不透明且没有壁纸的窗口
  直接绘制到物理像素带；透明和壁纸窗口仍使用原来的 IOSurface。离屏渲染保持不变。
- `src/present/apple.rs` 与 `apple/resize.rs`：连续两次改变尺寸相隔小于 11 ms 时，
  距离上次绘制新尺寸不足 16 ms 的中间请求沿用 CPUI 的未绘制重试路径。
- `apple/layers.rs`、`apple/patches.rs` 和 `apple/layers.m`：每个窗口保留一个
  分带场景。各行用单像素宽的背景和差异矩形精确重建。图层持有独立像素，
  不借用下一帧将覆盖的 Rust 暂存区。滚动、缩放和切换后端时不复用旧损伤区。
  图层本身、图像副本及系统合成都占用内存，这不是内存硬上限。

源码包需要包含本目录。升级 CPUI 时复查绘制回调可重复调用、裁剪坐标、损伤区域、
未绘制重试、窗口销毁与打包许可。用 `pulse/tests/{layers,resize}.rs` 和
[真机回放](../docs/development.md) 验收。
