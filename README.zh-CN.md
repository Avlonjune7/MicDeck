# MicDeck

[English](README.md) · **简体中文**

让 Linux 应用通过局域网使用 Windows 电脑的麦克风。在 Linux 的浏览器、会议软件或听写工具里选择 **MicDeck**，就能从 Windows 托盘控制开麦和静音。关闭远程桌面后，传音仍会继续。

[下载 MicDeck.exe](https://github.com/Avlonjune7/MicDeck/releases/latest/download/MicDeck.exe) · [下载校验文件](https://github.com/Avlonjune7/MicDeck/releases/latest/download/SHA256SUMS) · [安装与排障](INSTALL.zh-CN.md)

## 用 AI Agent 快速开始

把下面这段话复制给能操作 Windows 并通过 SSH 连接 Linux 桌面的 AI Agent。

```text
请帮我配置 MicDeck，让 Linux 应用使用我的 Windows 麦克风。
从 https://github.com/Avlonjune7/MicDeck/releases/latest 下载同一版本的
MicDeck.exe 和 SHA256SUMS，核对摘要后按该版本的 INSTALL.zh-CN.md 安装。
优先使用已有且已信任的 SSH 连接，登录 Linux 桌面用户。目标不明确就问我。
保留已有配对和系统默认音频设备，不要索取或复制私钥。
确认两端已连接，且 Linux 能看到 MicDeck 输入。保持静音，告诉我怎么开麦。
```

也可以自己装。校验后双击 EXE，选择麦克风，填入 Linux 的 SSH 别名或 IPv4 地址，点击 **连接并配置**。在 Linux 应用中选择 **MicDeck** 输入，再回到 Windows 点击 **开启麦克风**。

| Windows 托盘 | 当前状态 |
| --- | --- |
| 🟢 正在传音 | Linux 上有录音权限的应用可以收到声音。点击 **立即静音** 停止采集。 |
| 🔵 已连接，静音 | Linux 的虚拟麦克风仍然可用，输出静音。 |
| 🔴 未连接 | 检查接收端和网络。重新连接后保持静音。 |

## 运行条件

- **Windows x64** 需要麦克风权限。一个 EXE 内含两个 Linux 接收程序，配对时通过 SSH 自动选择。使用普通用户权限，界面为简体中文。
- **Linux x86-64 或 ARM64** 需要 PipeWire、其 PulseAudio 兼容服务和[音频工具](INSTALL.zh-CN.md#运行条件)。接收程序静态链接，按处理器架构选择，不限制发行版名称。不提供 32 位版。
- **局域网直连** 需要能访问 Linux 的 UDP 47831 端口。自动配置需要 Windows OpenSSH 和 Linux 的 systemd 用户服务。其他会话管理器可按[手动配置](INSTALL.zh-CN.md#不使用-systemd-的手动配置)运行。

## 资源占用与延迟

同一局域网、同一对电脑，窗口收进托盘。每种状态连续测 60 秒，每秒采样一次。表中是各端平均值。

| 版本和设备 | 静音内存 | 开麦内存 | 静音 CPU | 开麦 CPU |
| --- | ---: | ---: | ---: | ---: |
| v0.3 · Windows | 31.42 MiB | 32.54 MiB | 0.008% | 0.041% |
| v0.3 · Linux | 12.46 MiB | 12.50 MiB | 0.107% | 0.204% |
| v0.2 · Windows | 31.40 MiB | 32.54 MiB | 0.007% | 0.042% |
| v0.2 · Linux | 12.44 MiB | 12.50 MiB | 0.115% | 0.179% |

- **延迟**　v0.3 两轮各 3 分钟的跨机测试合计读到 35,874 / 36,000 个标记（99.65%）。延迟中位数为 **59 毫秒**，95% 在 **69 毫秒**内。
- **日志**　同样开麦约 63 秒，v0.2 接收端输出 63 行统计，v0.3 只在停麦时汇总 1 行。连接和错误日志仍然保留。

<details>
<summary>测试环境和数据口径</summary>

Windows 11 x64（Ryzen 7 9800X3D，有线）发送到 Debian 13 x86-64（Ryzen 7 7840H，Wi-Fi）。两台机器各有 16 个逻辑处理器。CPU 按各自整机的计算能力折算，内存取 Windows 工作集或 Linux 接收程序与 `pw-cat` 的 RSS 之和，共享页可能重复计算。未计入独立的麦克风处理软件和系统公共音频服务。采样时间较短，细微差异可能来自正常调度波动。

[计时测试](tools/measure.py) 用合成标记替换真实麦克风样本，从 Windows 采集时间戳计到 Linux 的 `parec` 读出，接收缓冲为 20 毫秒，不含语音识别。两轮校时误差估计分别为 ±1.93 和 ±2.13 毫秒，采集到提交发送的中位耗时为 16 毫秒。最长连续缺失 25 帧（250 毫秒）。另一次同步编译期间的测试因出现重复标记未通过，未计入延迟数据。无线网络波动或主机负载可能造成短暂断音。

同一份 x86-64 接收程序还通过了 Ubuntu 24.04 和 Alpine 3.22 容器内的 PipeWire 音频测试。ARM64 程序通过 QEMU 运行，使用宿主机音频工具，尚未在实体 ARM64 设备上验证。

</details>

## 音频去了哪里

Windows 使用 WASAPI 共享采集，通常可以同时用微信通话或游戏语音。MicDeck 每 10 毫秒发送一帧，通过双向认证的 QUIC 直达配对电脑。两端都不保存录音。开麦时，48 kHz、16 位单声道的音频数据量为 **96 kB/s**，网络流量还包含协议开销。

登录自启、静默启动和自动开麦是独立选项。首次使用默认静音，关闭设置窗口通常只会收进托盘。**要停止传音，请点静音或退出。**

[历史版本](https://github.com/Avlonjune7/MicDeck/releases) · [构建与测试](AGENTS.md) · [MIT 许可证](LICENSE)
