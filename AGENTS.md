# MicDeck 开发与验收

Windows 和 Debian 13 共用一个 Cargo 工作区和锁文件。双机协作时只使用两条开发会话。Windows 主会话负责 `core/`、`windows/`、`tools/`、集成与本地提交，Debian 专用会话负责 `linux/` 和本机 PipeWire 实测。两机各自构建，按目录同步源码，勿拷贝配对文件和构建缓存。确认目标目录和本轮回执后再联调。

- 产品边界与使用入口见 [README](README.md)。不改变桌面、默认音频路由、RustDesk 或剪贴板。
- 协议以 [core/src/lib.rs](core/src/lib.rs) 为准。证书在各自用户目录本地生成，只通过已信任的渠道互换公开证书。重连、设备错误和过期命令不得自动开麦。
- [Windows 采集](windows/src/capture.rs) 只接受麦克风类输入。回调不得阻塞。开关状态由 [worker](windows/src/worker.rs) 确认，采集队列随开麦周期释放。[Linux 接收](linux/src/app.rs) 的控制读取跨数据报保留进度，输出始终按本地时钟推进。不要重引入大缓冲或修改全局 PipeWire 配置。
- 每端运行下列检查。仅在有 Clippy 的工具链上运行最后一项。非目标系统对应二进制只有不支持提示，不能据此确认另一端可用。

```text
cargo fmt --all --check
cargo test --workspace --locked
cargo build --release --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

## 硬件验收

在没有其他 MicDeck 实例的 Debian 图形会话中运行。用真实录音入口检查两档缓冲、错误会话、静音、重连、设备释放和默认路由。保持原测试阈值。

```sh
cargo test --locked --release -p micdeck-linux --test live -- --ignored --nocapture
```

Windows 本机回环会短暂开启默认麦克风，只在本机传输。双机测试须等接收端就绪，使用隔离配对目录，确认仅本次测试录音器连接 MicDeck。下列命令中请替换地址和 SSH 别名。计时测试需要两端 Python 3，按真实采集时刻用合成标记替换样本，比较首尾窗口与匹配数，不落盘录音。托盘测试通过菜单事件路径实际传音约 2.2 秒。

```powershell
cargo test --locked -p micdeck -- --ignored --exact checks::lifecycle
$env:MD_DIR = (Resolve-Path .tmp/link).Path
$env:MD_ADDR = '192.168.1.20:47831'
python tools/measure.py debian $env:MD_DIR $env:MD_ADDR 2001 60
cargo test --locked --release -p micdeck -- --ignored --exact tray::paired_tray --nocapture
```

双机验证时用不同会话编号，结合接收端计数区分网络、队列、设备和测量损失。RustDesk 联测需已连接的隔离桌面，测试中文和多行代码双向复制、滚动、组合键、缩放、分别退出及 2K 60/120 Hz 对照。不能从音频数据推断视频帧率。交付包只含 [README](README.md)、[安装说明](INSTALL.md)、[配对脚本](tools/Pair.ps1)、两端 release 可执行文件、[用户单元](linux/systemd/micdeck-linux.service)、项目许可证和第三方许可声明。发布前重映射编译路径，排除机器名、用户目录、身份材料和测试数据。
