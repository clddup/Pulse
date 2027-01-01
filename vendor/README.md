# CPUI 窗口缩放补丁

`cpui-render/` 来自 crates.io 的 `cpui-render 0.5.0`，保留原包的
`Cargo.toml`、`src`、`README.md`、`LICENSE` 和 `NOTICE`。原始 .crate 的
SHA-256 为 `5891e64ef429becf48aef97e26aa7ba28f3aff24f43b7123f6e5f7e08a13b0bd`。

Pulse 只修改 `src/present/apple.rs` 并增加 `src/present/apple/resize.rs`。
macOS 窗口第一次显示后，按每个窗口独立记录上一次开始绘制新尺寸的时间。
只有相邻两次像素尺寸变化间隔小于 11 ms 且距上次新尺寸绘制不足 16 ms，
才暂缓申请新的 IOSurface，沿用 CPUI
在缓冲暂不可用时的重试路径。下一次绘制直接使用最新尺寸，未成功获取缓冲
不会重置计时。相同尺寸的绘制、初始显示、三缓冲上限与空闲回收策略不变。

根清单通过 `[patch.crates-io]` 指向本目录，源码包必须包含此副本。
升级时核对 CPUI 的 `!output.drawn` 是否仍请求下一帧，以及
`packaging/cpui/` 的许可证。若上游已有等效策略，可移除补丁、workspace
的 exclude、`.gitattributes` 对应规则、此副本和 `pulse/tests/resize.rs`，
重新生成锁文件并复测。
