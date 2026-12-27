# MicDeck 安装与使用

## 第一次使用

1. 准备一台 Windows x64 和一台已登录桌面的 Debian 13 amd64。两台电脑要能通过局域网直连，Debian 端使用 UDP 47831。
2. 在 Windows 上确认 OpenSSH 能免交互登录目标桌面用户。首次连接请通过可信渠道核对主机指纹。可以使用已有 SSH 别名、密钥或 SSH 代理，MicDeck 不保存 SSH 密码。
3. 从 [最新版本](https://github.com/Avlonjune7/MicDeck/releases/latest) 下载 **MicDeck.exe** 到长期保留的文件夹。可在文件属性中查看版本。程序未做代码签名，建议用同版 `SHA256SUMS` 核对 SHA-256。
4. 双击程序，选择麦克风，输入 Debian 的局域网 IPv4 或 SSH 别名。别名已配置用户时可留空用户名。点击 **连接并配置**。程序通过 SSH 安装内嵌的接收端，启用当前用户的服务，并验证音频连接。
5. 看到 **已连接 · 静音** 后，在 Debian 应用中选择 **MicDeck**，再点 Windows 端的 **开启麦克风**。第一次配对完成时保持静音。

Windows 端只需一个 EXE，使用普通用户权限。Debian 需要 systemd 用户管理器、PipeWire、WirePlumber、pipewire-pulse、pw-cat、pactl、OpenSSL、flock 和 GNU coreutils。安装脚本会先核对地址、已安装的文件和服务，遇到不同配对或不完整安装就停止。

## 日常使用

左键点托盘图标或再次双击程序打开设置。右键菜单可开麦、停麦、刷新和切换麦克风或退出。切换设备前先停麦。拔插设备后刷新列表，确认选择再开麦。

| 托盘图标 | 状态 | 如何操作 |
| --- | --- | --- |
| 🟢 绿色麦克风 | 正在传音 | 点“立即静音”停止采集 |
| 🔵 蓝色斜线 | 已连接，静音 | 选好输入设备后点“开启麦克风” |
| 🔴 红色叉号 | 未连接 | 检查接收端和网络，可手动重连 |

**关闭设置窗口或远控窗口不会自动停麦。** 开麦时，Debian 上有录音权限的应用可能收到声音。需要结束传音时请明确静音或退出 MicDeck。

- 首次配对默认启用登录自启、登录时静默启动、断线自动重连和关闭到托盘。修改后立即保存。静默启动只影响登录时是否显示窗口。
- 自动开麦默认关闭，需要另行确认。开启后只在下次启动的首次连接成功、托盘就绪且指定麦克风可用时生效。切换麦克风会取消这个选项。重连、设备出错或麦克风缺失都不会自动开麦。
- 系统默认音频路由保持不变。若应用只能用默认输入，且你希望这些应用都从 Windows 收音，可在 Debian 音频设置里将 MicDeck 选为默认输入。Windows 停麦时，接收服务继续提供静音。
- Windows 端使用 WASAPI 共享采集。通常可以与通话和游戏同时使用同一麦克风。占用独占模式的应用、设备驱动或麦克风权限仍可能影响采集。

## AI Agent 与命令行

安装前核对用户指定的 SSH 目标。不要索取、上传或交换私钥，不自动信任未知主机，也不要改变全局防火墙或默认录音设备。可在 PowerShell 中核对摘要，读取输出时使用管道等待 GUI 程序结束。

```powershell
$expected = (Get-Content .\SHA256SUMS -Raw).Trim()
$actual = (Get-FileHash .\MicDeck.exe -Algorithm SHA256).Hash.ToLowerInvariant()
if ($expected -cne "$actual  MicDeck.exe") { throw 'SHA-256 不匹配，请停止安装' }
.\MicDeck.exe --version | Out-Host
```

首次配对使用已核对的 SSH 别名替换 `debian`，也可写成 `用户名@IPv4`。如 SSH 经过跳板或 IPv6，可在 SSH 目标后另加一个可直连的 Debian 局域网 IPv4。末尾加 `--no-startup` 可跳过创建 Windows 自启快捷方式。

```powershell
.\MicDeck.exe pair debian | Out-Host
if ($LASTEXITCODE) { throw '配对未完成，请检查错误提示' }
```

成功时已核对接收服务、虚拟输入和双向认证音频握手，并启动静音托盘。针对已配对的机器，直接运行现有 EXE 并查看连接状态。不要再次配对或删除身份。可用以下命令在 Debian 复核。

```sh
systemctl --user is-active micdeck-linux.service
systemctl --user is-enabled micdeck-linux.service
pactl list short sources
pactl get-source-mute MicDeck
pactl get-default-source
```

`--settings` 打开设置，`--startup` 按登录偏好启动，`--silent` 在已配对时直接进托盘。`licenses` 输出内嵌许可，`devices` 列出输入设备，`probe` 会短暂打开默认麦克风，只输出本机帧数和峰值。

## 排障

- **SSH 未获信任或登录失败**。先确认能从 Windows 用同样的目标登录该 Debian 桌面用户。系统 OpenSSH 应安装在 Windows 的 System32 或 Program Files 下。SSH 连接会使用批处理模式并严格检查主机密钥。
- **配对中断**。用相同 SSH 目标重试。Windows 会复用本次临时身份，Debian 只会为相同公证书返回已有安装信息。若提示已绑定另一台电脑，请先核实原配对。不要删除 `key.der` 来重试。
- **未连接**。确认 UDP 47831 可达、接收服务 active，且没有第二个发送实例。若 Debian 地址改变，退出 Windows 托盘，更新 `%LOCALAPPDATA%\MicDeck\peer.txt` 中的 IP，保留端口再启动。
- **麦克风未就绪或听不到声音**。确认 Windows 已开麦且选对设备。若默认虚拟麦克风长期无信号，改选实体麦克风。检查 Debian 音量面板中 MicDeck 是否静音，以及录音应用的设备与权限。需要时查看用户服务最近的日志。

```sh
journalctl --user -u micdeck-linux.service -n 20
```

## 更新与卸载

0.2 支持沿用 0.1 的配对和协议。更新前备份两端程序和用户单元，退出 Windows 托盘。保留 Windows 的 `%LOCALAPPDATA%\MicDeck` 和 Debian 的 `~/.config/micdeck`。将新版 EXE 放回固定位置。若旧版自启快捷方式没有 `--startup` 参数，或移动过 EXE，打开设置，把登录自启关掉再打开。

需要同步升级 Debian 时，可以从已校验的 EXE 导出接收程序和用户单元。导出目录必须尚不存在。

```powershell
.\MicDeck.exe export-receiver .\receiver | Out-Host
```

通过可信 SSH 通道把这两个文件放到 Debian 的暂存目录。停止 `micdeck-linux.service` 后，替换 `~/.local/bin/micdeck-linux` 和 `~/.config/systemd/user/micdeck-linux.service`，确保前者对当前用户可执行。用下列命令重新加载并启动，然后打开 Windows 程序复核。回退时换回备份文件，保留配对目录。

```sh
systemctl --user daemon-reload
systemctl --user start micdeck-linux.service
```

卸载时先关闭 Windows 登录自启并从托盘退出，恢复之前手动调整的默认输入。在 Debian 执行以下命令后移除程序和服务文件，最后删除 Windows EXE。仅在不再需要原配对时清理两端身份目录。

```sh
systemctl --user disable --now micdeck-linux.service
```

## 音频路径和实测范围

Windows 将麦克风音频转换为 48 kHz 单声道 16 位 PCM，每 10 毫秒通过双向证书认证的 QUIC 发送一帧。接收端以本机时钟输出，默认缓冲 20 毫秒，迟到包丢弃，缺口补静音。PipeWire 虚拟源由 `pw-cat` 提供，不连接扬声器。

在 Windows 有线、Debian 无线的局域网中，0.2 版实体麦克风通过窗口和托盘开关均有信号，停麦后恢复静音。合成音短测接收并播放 299/300 帧，另一次 30 秒测试为 3000/3000 帧。无线波动仍可能造成短暂断音。此前两轮 3 分钟合成标记测量的 P95 约 69 和 71 毫秒，包含校时误差，不代表听写延迟。物理拔插、长时间语音完整性和高负载远控需要按实际环境验证。
