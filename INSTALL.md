# MicDeck 安装与使用

把一台 Windows 电脑的麦克风通过局域网送到一台 Debian 13 电脑。Linux 应用在录音设备里选择 **MicDeck** 即可。RustDesk 继续独立运行，MicDeck 不接触远控画面、键盘和剪贴板。

**关闭 RustDesk 窗口不会停麦。** 请看 Windows 托盘。灰色斜线表示未连接，蓝色斜线表示已连接并停麦，红色麦克风表示正在传音。启动和重连都默认静音。所有能使用 Linux 录音源的本地应用都可能收到声音。

## 首次配对

使用 Windows x64、PowerShell 7 和已能登录 Debian 桌面用户的 OpenSSH。Debian x86-64 的用户会话需有 PipeWire、pipewire-pulse、pw-cat、stdbuf、pactl 和 systemd 用户管理器。两台机器需能直连，正式服务使用 UDP 47831。请仅在可信局域网内开放。

从 [GitHub Releases](https://github.com/Avlonjune7/MicDeck/releases/latest) 下载包含两个可执行文件的 MicDeck 压缩包和同版 `SHA256SUMS`。在 PowerShell 7 用以下命令检查摘要，与校验文件中的值一致后再解压到长期保留的目录。

```powershell
Get-FileHash .\MicDeck-*.zip -Algorithm SHA256
Get-Content .\SHA256SUMS
```

在解压后的目录打开 PowerShell 7。示例中的 `debian` 替换成已核对主机身份的 SSH 别名，地址替换为这台 Debian 的局域网 IPv4。配对会在两端分别生成身份，通过 SSH 交换公开证书。不要复制或分享 `key.der`。脚本发现已有身份时会停止。

```powershell
./Pair.ps1 -SshHost debian -Address 192.168.1.20
```

脚本为当前 Debian 用户安装并启用 `micdeck-linux.service`，随后启动 Windows 托盘程序。以后双击解压目录里的 `micdeck.exe` 即可。Windows 配对信息存放在 `%LOCALAPPDATA%\MicDeck`，Linux 配对信息存放在 `~/.config/micdeck`。地址改变时退出托盘，更新 Windows 配对目录里的 `peer.txt`，保留端口后再启动。

如需 Windows 登录自启，按 Win + R 打开 `shell:startup`，把 `micdeck.exe` 的快捷方式放进去，使用普通用户权限即可。Debian 用户服务默认随用户管理器启动。

首次安装前也可先试跑。下列命令使用临时身份、临时用户服务和 UDP 47832，发送 3 秒合成音后停止并清理。它不采集真实麦克风。请勿在已有 MicDeck 服务运行时试跑。

```powershell
./Pair.ps1 -SshHost debian -Address 192.168.1.20 -Trial
```

## 日常使用

1. 点击 Windows 托盘图标，确认勾选的输入设备。启动时选择默认麦克风。需要切换时先静音，拔插后可刷新列表。
2. 在 Linux 录音应用选择 MicDeck。只支持默认输入的应用可在桌面音频设置里单独指定录音路由。不要修改扬声器。
3. 点击“开启麦克风”。应用间切换时保持开麦。结束后选择“立即静音”或“退出 MicDeck”。设备异常时检查连接和麦克风权限，刷新并手动重新开麦。
4. 接收服务运行期间，即使 Windows 已退出，录音设备仍提供静音。要移除设备并取消下次自动启动，在 Debian 执行以下命令。重新启用可将 `disable` 换成 `enable`。

```sh
systemctl --user disable --now micdeck-linux.service
```

## 已验证范围

Windows 发往 Debian 13 的双机测试中，实体麦克风开麦有信号，静音后连续两秒全零。Windows 走有线，Debian 走 Wi-Fi。在默认缓冲下，两次 3 分钟测量各发 18000 个合成标记，录音器分别匹配 17984 和 17994 个。第二次最长连续缺 5 个，约 50 毫秒。无线网络下可能出现短暂断音。

计时从真实 WASAPI 采集时间戳算到 Linux 录音器读取，用合成标记替换声音。两轮 P95 约为 69 和 71 毫秒，校时不确定度约 2.2 和 2.3 毫秒。这些数字不代表实际听写延迟，也不保证其他网络的结果。听写可以正常使用。物理拔插、连续语音的首尾完整性和高负载远控仍需在实际环境验证。

## 排查与更新

在 Windows 查看可选设备和默认麦克风的本地采集统计。星号标识默认设备。第二条命令采集约一秒，只输出帧数和峰值。若默认虚拟麦克风长期为零，请在托盘里改选实体麦克风，或在 probe 后追加带引号的设备全名进行对照。

```powershell
./micdeck.exe devices
./micdeck.exe probe
```

若听写提示“麦克风未就绪”，先检查应用是否选择了 MicDeck，以及 Debian 音量面板中的 MicDeck 是否被静音。只有在希望所有使用默认输入的应用都从 Windows 收音时，才将它设为系统默认输入。Windows 停麦时，这些应用也只会收到静音。

在 Debian 检查设备和服务。若 Windows 一直显示重连，检查地址、UDP、防火墙、配对证书及是否已有另一发送实例。程序不自动变更网络或音频设置。

```sh
pactl list short sources
pactl get-default-source
pactl get-source-mute MicDeck
systemctl --user status micdeck-linux.service
journalctl --user -u micdeck-linux.service -n 20
```

升级时退出托盘，停止用户服务。若配置了 Windows 登录自启，请同步检查快捷方式的目标路径。保留两端配对目录，替换 Windows 程序、Debian 的 `~/.local/bin/micdeck-linux` 和 `~/.config/systemd/user/micdeck-linux.service`，再执行下列命令。回退时同样替换回上一对程序和服务单元。卸载时先停用服务，恢复之前手动调整的默认输入，再移除这两个文件、Windows 自启快捷方式和解压目录。确认无需恢复配对后，才删除两端的 MicDeck 配对目录。

```sh
systemctl --user daemon-reload
systemctl --user start micdeck-linux.service
```

## 音频路径

CPAL 通过 WASAPI 读取选中的麦克风，混音并转换为 48 kHz 单声道 16 位 PCM。每 10 毫秒通过双向证书认证的 QUIC 发送 960 字节音频，控制指令走可靠流。接收缓冲默认 20 毫秒，迟到包丢弃，缺口补静音。发包间隔不代表端到端延迟。

Debian 使用系统 `pw-cat` 创建 PipeWire 虚拟输入源，通过进程私有管道供音，禁用自动连接到播放设备。选用这条路径是因为在 PipeWire 1.4.2 上实测 `module-pipe-source` 会在重新录音时保留旧音。MicDeck 不修改系统默认输入输出，不提供系统声音回传、语音识别或远控功能。
