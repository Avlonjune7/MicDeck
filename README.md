# MicDeck

**English** · [简体中文](README.zh-CN.md)

Use a Windows microphone in Linux apps over your LAN. Pick **MicDeck** in a browser, meeting app or dictation tool on Linux, and control the mic from the Windows tray. The link stays up when you close your remote desktop.

[Download MicDeck.exe](https://github.com/Avlonjune7/MicDeck/releases/latest/download/MicDeck.exe) · [SHA256SUMS](https://github.com/Avlonjune7/MicDeck/releases/latest/download/SHA256SUMS) · [Setup and troubleshooting](INSTALL.md)

## Quick start with an AI agent

Copy this prompt into an agent that can run commands on Windows and connect to your Linux desktop over SSH.

```text
Set up MicDeck so my Linux apps can use my Windows microphone. Follow the
matching INSTALL.md from https://github.com/Avlonjune7/MicDeck/releases/latest.
Download MicDeck.exe and SHA256SUMS from the same release and verify the file.
Use an existing trusted SSH connection to my Linux desktop user. Ask if the
target is unclear. Preserve existing pairings and default audio devices.
Never request or copy private keys. Verify that MicDeck connects and appears
as a Linux input. Leave capture muted and show me how to turn it on.
```

Prefer to set it up yourself? Verify the download, open the EXE, select your microphone and enter the Linux SSH alias or IPv4 address. Click **连接并配置** (Connect and set up). Select **MicDeck** as the input in your Linux app, then click **开启麦克风** (Unmute) on Windows.

| Windows tray | What it means |
| --- | --- |
| 🟢 Streaming | Linux apps with recording permission can hear the microphone. Click **立即静音** to stop capture. |
| 🔵 Connected and muted | The Linux input stays available and supplies silence. |
| 🔴 Disconnected | Check the receiver and network. Reconnecting leaves capture muted. |

## What you need

- **Windows x64** with microphone access. The single EXE includes both Linux receivers and selects one over SSH. It runs as your desktop user. The Windows interface is in Simplified Chinese.
- **Linux x86-64 or ARM64** with PipeWire, its PulseAudio compatibility service and the [audio tools](INSTALL.md#requirements). Both receivers are statically linked. Setup checks the CPU architecture without a distribution allowlist. No 32-bit builds.
- **A direct LAN path** to UDP 47831. Automatic setup needs Windows OpenSSH and a Linux user session with systemd. A [manual setup](INSTALL.md#manual-setup-without-systemd) is available for other session managers.

## Resource use and latency

The Windows app ran in the tray on a local network. Each state was sampled once a second for 60 seconds on the same two machines.

| Version and side | Muted RAM | Streaming RAM | Muted CPU | Streaming CPU |
| --- | ---: | ---: | ---: | ---: |
| v0.3 · Windows | 31.42 MiB | 32.54 MiB | 0.008% | 0.041% |
| v0.3 · Linux | 12.46 MiB | 12.50 MiB | 0.107% | 0.204% |
| v0.2 · Windows | 31.40 MiB | 32.54 MiB | 0.007% | 0.042% |
| v0.2 · Linux | 12.44 MiB | 12.50 MiB | 0.115% | 0.179% |

- **Latency.** Across two three-minute v0.3 runs, the median was **59 ms** and the 95th percentile was **69 ms**. The recorder matched 35,874 of 36,000 markers (99.65%).
- **Logging.** Over roughly 63 seconds of streaming, the receiver printed 63 statistics lines in v0.2 and one summary in v0.3. Connection and error messages remain available.

<details>
<summary>Test conditions and limits</summary>

Windows 11 x64 (Ryzen 7 9800X3D, Ethernet) sent to Debian 13 x86-64 (Ryzen 7 7840H, Wi-Fi). CPU is process time divided by elapsed time and 16 logical processors per host. RAM is Windows working set or Linux RSS summed across the receiver and `pw-cat`. Shared pages can count more than once. Separate microphone processing and system audio services are excluded. These are short samples, so small differences can reflect normal scheduling variation.

The [timing test](tools/measure.py) replaced microphone samples with synthetic markers. It timed the path from the Windows capture timestamp to a Linux `parec` read with a 20 ms jitter buffer. It excludes speech recognition. The two runs had an estimated clock uncertainty of ±1.93 ms and ±2.13 ms. Median capture-to-send time was 16 ms. The longest gap was 25 frames (250 ms). An earlier run during compilation failed the duplicate-marker check and is excluded from the latency figures. Wi-Fi or host load can cause brief dropouts.

The receiver also passed isolated PipeWire audio tests on Ubuntu 24.04 and Alpine 3.22 user spaces. The ARM64 executable ran under QEMU with host audio tools. Physical ARM64 hardware was not tested.

</details>

## What happens to the audio?

Windows shares the input through WASAPI, so a call or game can usually use it at the same time. MicDeck sends 10 ms frames directly to the paired computer over mutually authenticated QUIC. Neither end saves a recording. At 48 kHz, 16-bit mono, the audio payload is **96 kB/s** while streaming. Protocol overhead adds some network traffic.

Sign-in launch and quiet startup are independent of automatic capture. Capture starts muted by default. Closing the settings window normally leaves MicDeck in the tray. **Mute or quit to stop sharing.**

[Release history](https://github.com/Avlonjune7/MicDeck/releases) · [Build and test](AGENTS.md) · [MIT license](LICENSE)
