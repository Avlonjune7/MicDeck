# MicDeck 开发与验收

Windows 和 Linux 共用一个 Cargo 工作区和锁文件。双机协作时只使用两条开发会话。Windows 主会话负责 `core/`、`windows/`、`tools/`、集成与本地提交，Debian 专用会话负责 `linux/` 和本机 PipeWire 实测。两机各自构建，按目录同步源码，勿拷贝配对文件和构建缓存。确认目标目录和本轮回执后再联调。

- 产品边界与使用入口见 [英文 README](README.md) 和 [中文 README](README.zh-CN.md)。同步维护两种语言的安装说明、提示词和实测口径。不改变桌面、默认音频路由、RustDesk 或剪贴板。
- 协议以 [core/src/lib.rs](core/src/lib.rs) 为准。证书在各自用户目录本地生成，只通过已信任的渠道互换公开证书。重连、设备错误和过期命令不得自动开麦。
- [Windows 采集](windows/src/capture.rs) 只接受麦克风类输入。回调不得阻塞。开关状态由 [worker](windows/src/worker.rs) 确认，采集队列随开麦周期释放。[Linux 接收](linux/src/app.rs) 的控制读取跨数据报保留进度，输出始终按本地时钟推进。不要重引入大缓冲或修改全局 PipeWire 配置。
- 每端运行下列检查。仅在有 Clippy 的工具链上运行最后一项。非目标系统对应二进制只有不支持提示，不能据此确认另一端可用。

```text
cargo fmt --all --check
cargo test --workspace --locked
cargo build --release --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
```

## 构建单文件版本

Windows x64 使用 Rust MSVC 和 Windows 10/11 SDK（含 rc.exe）。Linux 构建机使用同一源码、锁文件和版本，准备两个 musl 目标及对应的 C 编译器、归档器和 Rust 链接器。分别构建静态接收程序，核对 ELF64 小端架构、无动态解释器和外部动态库。通过可信渠道复制到 Windows 的 `.tmp/`，以架构区分文件名并核对两端 SHA-256。发布构建在两端用 Rust 的 `--remap-path-prefix` 映射编译目录和用户目录。许可声明需覆盖两种 Linux 目标、musl 和 Windows 依赖。

```sh
cargo build --release --locked -p micdeck-linux --target x86_64-unknown-linux-musl
cargo build --release --locked -p micdeck-linux --target aarch64-unknown-linux-musl
```

Windows 构建脚本会压缩接收端和第三方声明，资源编译器写入图标、窗口、DPI 清单及版本信息。按三个目标的 Cargo 依赖和实际 Rust 工具链准备 UTF-8 许可声明。未提供接收端时仅供开发和测试，不能用于首次配对或发布。

```powershell
$env:MICDECK_RECEIVER = (Resolve-Path .tmp/micdeck-linux-x86_64).Path
$env:MICDECK_RECEIVER_ARM64 = (Resolve-Path .tmp/micdeck-linux-aarch64).Path
$env:MICDECK_NOTICES = (Resolve-Path .tmp/THIRD-PARTY-NOTICES.txt).Path
cargo test --workspace --release --locked
cargo build --release --locked -p micdeck
python -B tools/test_gui.py target/release/micdeck.exe
```

[GUI 测试](tools/test_gui.py) 使用临时配置和不可见的独立 Windows 桌面。可追加截图目录，只截取测试窗口。另测登录快捷方式的创建、更新和撤销，避免改动当前用户的真实启动项。用 [配对入口](windows/src/pair.rs) 经 OpenSSH 发送 ELF、[单元](linux/systemd/micdeck-linux.service) 和发送端公证书，保留 [安装脚本](linux/install.sh) 的字节数、单元摘要与冲突检查。更新单元时同步摘要并重验。默认不开麦，只有明确确认且已保存设备时允许启动首次连接开麦。窗口与托盘通过 [桌面状态](windows/src/desktop.rs) 共用一个连接和一套控制动作。

Linux 用下列命令运行隔离安装测试。需要 Python 3、Bubblewrap、DBus、PipeWire 和相应桌面工具。测试私有网络、用户目录与音频图，使用真实 ELF、录音器和单元校验，用户管理器启停使用替身。另用真实用户管理器验证部署。Windows 的 `pair::tests::isolated_install` 仅可接收已隔离的测试包装器，设置 `MD_INSTALL_FIXTURE`、`MD_TEST_SSH`、仓库 `.tmp` 下的新 `MD_DIR` 和专用端口的 `MD_ADDR`（x86-64 用 47832，ARM64 用 47834）。包装器需支持 `uname -sm` 和安装命令，将安装环境与已部署服务完全隔开。分别验证两种架构，使用模拟器时标出模拟范围。

```sh
python3 -B linux/tests/install.py target/release/micdeck-linux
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
python tools/measure.py laptop $env:MD_DIR $env:MD_ADDR 2001 60
cargo test --locked --release -p micdeck -- --ignored --exact tray::paired_tray --nocapture
```

双机验证时用不同会话编号，结合接收端计数区分网络、队列、设备和测量损失。默认每段结束时汇总统计，诊断时在测试接收端设置 `MICDECK_STATS=1`。在支持与不支持 `pw-cat --raw` 的隔离音频图中分别验收。RustDesk 联测需已连接的隔离桌面，测试中文和多行代码双向复制、滚动、组合键、缩放、分别退出及 2K 60/120 Hz 对照。不能从音频数据推断视频帧率。

交付入口见 [安装说明](INSTALL.zh-CN.md)。[PowerShell 兼容脚本](tools/Pair.ps1) 供旧调用方与隔离试跑使用。正式发版只附 `MicDeck.exe` 和 `SHA256SUMS`。验证 Windows GUI 子系统、版本、内嵌许可、两种架构导出文件和单元的原始字节，排除机器名、用户目录、身份材料和测试数据。发布后匿名下载复验。
