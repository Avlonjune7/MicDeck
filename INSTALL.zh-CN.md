# MicDeck 安装与使用

[English](INSTALL.md) · [简体中文](INSTALL.zh-CN.md) · [项目首页](README.zh-CN.md)

## 运行条件

| 位置 | 依赖 |
| --- | --- |
| 发送端 | Windows 10 或 11 x64，桌面应用有麦克风权限，自动配对需要 Windows OpenSSH |
| 接收端 | Linux x86-64 或 ARM64 小端系统，当前用户已启动 PipeWire、WirePlumber 等会话管理器和 pipewire-pulse，且有 `pw-cat`、`pactl`、`stdbuf` |
| 自动安装 | 普通桌面用户、标准用户目录、systemd 用户服务、`sh`、GNU coreutils、`cmp`、`grep`、`flock`、OpenSSL，以及支持 `hostname -I` 的工具或 iproute2 |
| 网络 | 配置时使用 SSH，传音时需要能直连 Linux 的局域网 IPv4 地址和 UDP 47831 端口 |

EXE 内嵌两个使用 musl 静态链接的接收程序。安装时根据 `uname -sm` 选择对应版本，并在 Linux 上再次核对 ELF 架构。运行时会检测 `pw-cat` 是否支持 `--raw`。不检查发行版名称，不支持 32 位系统。只有 Linux 内核和 ALSA 的环境还需准备上述桌面音频服务。

## 第一次使用

1. 登录 Linux 图形桌面。下面的自动安装会把接收程序安装到该用户的目录。
2. 在 Windows 上确认 OpenSSH 能免交互登录目标桌面用户。首次连接请通过可信渠道核对主机指纹。可以使用已有 SSH 别名、密钥或 SSH 代理，MicDeck 不保存 SSH 密码。
3. 从 [最新版本](https://github.com/Avlonjune7/MicDeck/releases/latest) 下载 **MicDeck.exe** 到长期保留的文件夹。可在文件属性中查看版本。程序未做代码签名，请下载同版 [SHA256SUMS](https://github.com/Avlonjune7/MicDeck/releases/latest/download/SHA256SUMS)，按下文核对 SHA-256。
4. 双击程序，选择麦克风，输入 Linux 的局域网 IPv4 或 SSH 别名。别名已配置用户时可留空用户名。点击 **连接并配置**。程序通过 SSH 安装内嵌的接收端，启用当前用户的服务，并验证音频连接。
5. 看到 **已连接 · 静音** 后，在 Linux 应用中选择 **MicDeck**，再点 Windows 端的 **开启麦克风**。第一次配对完成时保持静音。

Windows 只需一个 EXE，以普通用户权限运行。两端各自生成私钥，只交换公证书。安装脚本会先核对地址、已安装的文件和服务，遇到不同配对或不完整安装就停止。

## 日常使用

左键点托盘图标或再次双击程序打开设置。右键菜单可开麦、停麦、刷新和切换麦克风或退出。切换设备前先停麦。拔插设备后刷新列表，确认选择再开麦。

| 托盘图标 | 状态 | 如何操作 |
| --- | --- | --- |
| 🟢 绿色麦克风 | 正在传音 | 点“立即静音”停止采集 |
| 🔵 蓝色斜线 | 已连接，静音 | 选好输入设备后点“开启麦克风” |
| 🔴 红色叉号 | 未连接 | 检查接收端和网络，可手动重连 |

**关闭设置窗口或远控窗口不会自动停麦。** 开麦时，Linux 上有录音权限的应用可能收到声音。需要结束传音时请明确静音或退出 MicDeck。

- 首次配对默认启用登录自启、登录时静默启动、断线自动重连和关闭到托盘。修改后立即保存。静默启动只影响登录时是否显示窗口。
- 自动开麦默认关闭，需要另行确认。开启后只在下次启动的首次连接成功、托盘就绪且指定麦克风可用时生效。切换麦克风会取消这个选项。重连、设备出错或麦克风缺失都不会自动开麦。
- 系统默认音频路由保持不变。若应用只能用默认输入，且你希望这些应用都从 Windows 收音，可在 Linux 音频设置里将 MicDeck 选为默认输入。Windows 停麦时，接收服务继续提供静音。
- Windows 端使用 WASAPI 共享采集。通常可以与通话和游戏同时使用同一麦克风。占用独占模式的应用、设备驱动或麦克风权限仍可能影响采集。

## AI Agent 与命令行

安装前核对用户指定的 SSH 目标。不要索取、上传或交换私钥，不自动信任未知主机，也不要改变全局防火墙或默认录音设备。可在 PowerShell 中核对摘要，读取输出时使用管道等待 GUI 程序结束。

```powershell
$expected = (Get-Content .\SHA256SUMS -Raw).Trim()
$actual = (Get-FileHash .\MicDeck.exe -Algorithm SHA256).Hash.ToLowerInvariant()
if ($expected -cne "$actual  MicDeck.exe") { throw 'SHA-256 不匹配，请停止安装' }
.\MicDeck.exe --version | Out-Host
```

首次配对使用已核对的 SSH 别名替换 `laptop`，也可写成 `用户名@IPv4`。如 SSH 经过跳板或 IPv6，可在 SSH 目标后另加一个可直连的 Linux 局域网 IPv4。末尾加 `--no-startup` 可跳过创建 Windows 自启快捷方式。

```powershell
.\MicDeck.exe pair laptop | Out-Host
if ($LASTEXITCODE) { throw '配对未完成，请检查错误提示' }
```

成功时已核对接收服务、虚拟输入和双向认证音频握手，并启动静音托盘。针对已配对的机器，直接运行现有 EXE 并查看连接状态。不要再次配对或删除身份。可用以下命令在 Linux 复核。

```sh
systemctl --user is-active micdeck-linux.service
systemctl --user is-enabled micdeck-linux.service
pactl list short sources
pactl get-source-mute MicDeck
pactl get-default-source
```

Linux 输入的系统静音开关与 Windows 的采集开关是两回事。即使 Linux 显示未静音，Windows 停麦后也不会继续传送麦克风声音。

`--settings` 打开设置，`--startup` 按登录偏好启动，`--silent` 在已配对时直接进托盘。`licenses` 输出内嵌许可，`devices` 列出输入设备，`probe` 会短暂打开默认麦克风，只输出本机帧数和峰值。

## 不使用 systemd 的手动配置

如果 Linux 桌面已满足音频依赖，但没有 systemd 用户服务，可以在当前桌面会话直接运行接收程序。以下步骤只适用于两端都没有已有配对的情况。

1. 在 Linux 上运行 `uname -m`。在 Windows 上导出对应架构的程序。Intel 或 AMD 的 64 位系统用 `x86_64`，ARM64 用 `aarch64`。不填架构时沿用旧版默认值 `x86_64`。

```powershell
.\MicDeck.exe export-receiver .\receiver aarch64 | Out-Host
if ($LASTEXITCODE) { throw '导出失败' }
$profileDir = Join-Path $env:LOCALAPPDATA 'MicDeck'
if (Test-Path -LiteralPath $profileDir) { throw '已有配置，请保留原配对' }
.\MicDeck.exe init $profileDir | Out-Host
if ($LASTEXITCODE) { throw '生成身份失败' }
```

2. 只将 `receiver/micdeck-linux` 复制到 Linux 上的新目录，进入该目录后执行以下命令。

```sh
umask 077
chmod 700 ./micdeck-linux
./micdeck-linux init ./identity
```

3. 通过可信渠道交换两份 **公证书**。把 Windows 的 `%LOCALAPPDATA%\MicDeck\cert.der` 复制成 Linux 的 `identity/peer.der`，把 Linux 的 `identity/cert.der` 复制成 Windows 的 `%LOCALAPPDATA%\MicDeck\peer.der`。各自保留本机的 `key.der`。在 Windows 同一目录新建 UTF-8 纯文本文件 `peer.txt`，写一行 Linux 地址和端口，例如 `192.168.1.20:47831`。
4. 在 Linux 接收端目录运行下方命令，再双击 Windows EXE 确认静音连接。需要登录后启动时，可在桌面会话管理器中使用绝对路径运行同一命令。

```sh
./micdeck-linux serve ./identity 0.0.0.0:47831 10
```

最后一个参数是接收端的抖动缓冲，单位为毫秒。当前源码的用户单元使用 `10`。网络抖动较大时可试 `20`，会多等待约一帧。已安装的 v0.3.0 单元仍使用 `20`，只更换 Windows EXE 不会改变它。

## 排障

- **SSH 未获信任或登录失败**。先确认能从 Windows 用同样的目标登录该 Linux 桌面用户。系统 OpenSSH 应安装在 Windows 的 System32 或 Program Files 下。检查非交互式 SSH 执行 `uname -sm` 时是否夹杂额外登录信息。SSH 连接会使用批处理模式并严格检查主机密钥。
- **配对中断**。用相同 SSH 目标重试。Windows 会复用本次临时身份，Linux 只会为相同公证书返回已有安装信息。若提示已绑定另一台电脑，请先核实原配对。不要删除 `key.der` 来重试。
- **未连接**。确认 UDP 47831 可达、接收服务 active，且没有第二个发送实例。若 Linux 地址改变，退出 Windows 托盘，更新 `%LOCALAPPDATA%\MicDeck\peer.txt` 中的 IP，保留端口再启动。
- **麦克风未就绪或听不到声音**。确认 Windows 已开麦且选对设备。若默认虚拟麦克风长期无信号，改选实体麦克风。检查 Linux 音量面板中 MicDeck 是否静音，以及录音应用的设备与权限。需要时查看用户服务最近的日志。

```sh
journalctl --user -u micdeck-linux.service -n 20
```

## 更新与卸载

0.3 支持沿用 0.1 和 0.2 的配对和协议。更新前备份两端程序和用户单元，退出 Windows 托盘。保留 Windows 的 `%LOCALAPPDATA%\MicDeck` 和 Linux 的 `~/.config/micdeck`。将新版 EXE 放回固定位置。若旧版自启快捷方式没有 `--startup` 参数，或移动过 EXE，打开设置，把登录自启关掉再打开。

升级 Linux 时，从已校验的 EXE 导出接收程序和用户单元。下面以 x86-64 为例，ARM64 请将最后一个参数改为 `aarch64`。导出目录必须尚不存在。已有配对请勿重新运行 `init`。

```powershell
.\MicDeck.exe export-receiver .\receiver x86_64 | Out-Host
```

通过可信 SSH 通道把这两个文件放到 Linux 的暂存目录。停止 `micdeck-linux.service` 后，替换 `~/.local/bin/micdeck-linux` 和 `~/.config/systemd/user/micdeck-linux.service`，确保前者对当前用户可执行。用下列命令重新加载并启动，然后打开 Windows 程序复核。回退时换回备份文件，保留配对目录。

```sh
systemctl --user daemon-reload
systemctl --user start micdeck-linux.service
```

卸载时先关闭 Windows 登录自启并从托盘退出，恢复之前手动调整的默认输入。在 Linux 执行以下命令后移除程序和服务文件，最后删除 Windows EXE。仅在不再需要原配对时清理两端身份目录。

```sh
systemctl --user disable --now micdeck-linux.service
```

## 音频和日志

Windows 每 10 毫秒发送 480 个采样，格式为 48 kHz、单声道、16 位 PCM。双向认证的 QUIC 直接传输 PCM。输入的采样率、声道数或位深不同时，Windows 会先转换格式。Linux 按本机时钟输出，持续的时钟偏差会触发采样率微调。迟到的数据报会被丢弃。PipeWire 虚拟源由 `pw-cat` 提供，不连接扬声器。

听到断音时，先看同一段传音的统计。`missing` 表示播放时缺帧，`skipped` 表示跳过积压的帧，`pipe_resets` 记录输出管道重置。抖动缓冲只占总延迟的一部分，录音应用的缓冲和 PipeWire 每次处理的采样数也会影响延迟。

即使上述计数全为零，也可能因主机负载过高而断音。传音时运行 `pw-top`，观察 **MicDeck** 和录音应用的 `ERR` 是否在断音时增加。若有增加，暂停高负载任务再对照测试。当前源码的 `pipe_empty` 统计补充音频时发现管道为空的次数，单凭这个值无法判断录音中是否出现了空白。

当前源码把停麦前等待后续帧的次数单列为 `tail`。仅此项非零不能说明丢包。`recovered` 表示用已有的播放余量等到了迟到的帧，`resampled` 是为补偿时钟偏差而调整过的帧数。`last_wall_age_us` 包含两台电脑的时钟差，不能直接当作单向延迟。

两端都不保存录音，获得录音权限的其他应用可自行保存。0.3 默认仅在每段传音结束时汇总计数，另有启停、连接和错误信息。排障时可在启动接收程序的环境中设置 `MICDECK_STATS=1` 查看逐秒统计。服务日志由系统按自身策略保留。
