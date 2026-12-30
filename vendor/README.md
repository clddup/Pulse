# cpui-render

本地补丁基于 crates.io 的 `cpui-render 0.4.0`（原始 .crate SHA-256：
`eda992b4da2267af9122f86652979506c04db09d23554ece58d6700149b06ea2`）。
保留原包的 Cargo.toml、src、README、LICENSE 和 NOTICE；不修改用户的 Cargo 缓存。

Pulse 只修改 `src/present/apple.rs`：窗口停止绘制 100 ms 后，备用
IOSurface 和其他闲置缓冲一起允许系统回收，不再等待 2 s。保留显示中与
合成器占用的缓冲、复用顺序和内容丢失后的完整重绘。上游提供等价策略后，
可移除根清单的 patch、exclude、本目录及打包脚本中的本地许可复制步骤。
