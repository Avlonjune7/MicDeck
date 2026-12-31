# MicDeck Linux 托盘 / Linux status icon

Linux 桌面可单独安装这个只读图标。悬停可查看状态，点击会请求一条桌面通知。开麦、静音仍由 Windows 托盘控制。关闭 Linux 图标不影响接收服务。

This optional, read-only icon shows the state of the Linux receiver. Hover for status or click for a desktop notification. The Windows tray controls the microphone. Stopping the Linux icon leaves the receiver running.

| 图标 / Icon | 中文状态 | Meaning |
| --- | --- | --- |
| 绿色麦克风 / Green mic | 已连接 · 正在传音 | The sender started a stream. |
| 蓝色斜杠麦克风 / Blue crossed mic | 已连接 · 静音 | Connected and muted. |
| 红叉 / Red cross | 未连接 | The peer disconnected or the receiver stopped. |
| 灰色问号 / Gray question mark | 状态暂不可用 | Waiting for the current service state or journal access. |

图标跟随 `micdeck-linux.service` 本次启动的连接及控制日志。绿色表示处于传音模式。图标不读取音频，无法判断音量、丢包或应用是否正在录音。日志投递可能带来短暂延迟。

The indicator follows connection and control events from the current systemd invocation of `micdeck-linux.service`. Green indicates streaming mode. The indicator never reads audio and cannot measure volume, packet loss or recording activity. Journal delivery can briefly delay updates.

## 安装 / Install

在已安装接收服务的桌面用户下，从仓库根目录运行。需要支持 StatusNotifierItem 的面板、systemd 用户日志、Python 3、PyGObject、GdkPixbuf 和 SVG 加载器。Debian 13 XFCE 上对应的 Python 及图像组件为 `python3-gi`、`gir1.2-gdkpixbuf-2.0` 和 `librsvg2-common`。无需重新配对。

Run from the repository root as the desktop user who installed the receiver. Requires a StatusNotifierItem panel, access to the systemd user journal, Python 3, PyGObject and GdkPixbuf with SVG support. Debian 13 XFCE uses `python3-gi`, `gir1.2-gdkpixbuf-2.0` and `librsvg2-common`. Pairing stays unchanged.

```sh
install -Dm600 linux/tray/micdeck_tray.py "$HOME/.local/share/micdeck-tray/micdeck_tray.py"
install -Dm600 linux/tray/micdeck-tray.service "$HOME/.config/systemd/user/micdeck-tray.service"
systemctl --user daemon-reload
systemctl --user enable --now micdeck-tray.service
```

更新代码后可单独重启图标。 / Restart just the icon after updating its files.

```sh
systemctl --user restart micdeck-tray.service
```

只关闭图标和它的登录自启。 / Stop the icon and disable its login startup.

```sh
systemctl --user disable --now micdeck-tray.service
```

## 隔离测试 / Isolated test

使用私有 D-Bus 和模拟事件，无需打开麦克风或启动接收端。 / The test uses a private D-Bus and simulated events, without a microphone or a running receiver.

```sh
/usr/bin/python3 -IB linux/tests/tray.py
```
