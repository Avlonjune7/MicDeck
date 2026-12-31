# Set up MicDeck

[English](INSTALL.md) · [简体中文](INSTALL.zh-CN.md) · [Overview](README.md)

## Requirements

| Machine | Required |
| --- | --- |
| Sender | Windows 10 or 11 x64, a microphone available to desktop apps and Windows OpenSSH for pairing |
| Receiver | Linux x86-64 or ARM64 (little endian), a running PipeWire session with a session manager such as WirePlumber, `pipewire-pulse`, `pw-cat`, `pactl` and `stdbuf` |
| Automatic installation | A non-root Linux desktop user with a running systemd user manager, standard home directories, `sh`, GNU coreutils, `cmp`, `grep`, `flock`, OpenSSL and either `hostname -I` or iproute2 |
| Network | SSH during setup and a direct LAN route to the receiver's IPv4 address on UDP 47831 during use |

The EXE contains two static Linux executables built with musl. MicDeck selects the binary using `uname -sm` and checks the ELF architecture again before installing. It detects whether the local `pw-cat` needs an explicit `--raw` flag. The audio tools still run on the Linux desktop. A kernel and ALSA alone do not provide the required virtual input.

## First connection

1. Sign in to the Linux desktop. Confirm that Windows OpenSSH can reach **the same user** non-interactively. Check a new host's fingerprint through a trusted channel. An existing SSH alias, key or agent works. MicDeck does not store SSH passwords.
2. Download [MicDeck.exe](https://github.com/Avlonjune7/MicDeck/releases/latest/download/MicDeck.exe) and [SHA256SUMS](https://github.com/Avlonjune7/MicDeck/releases/latest/download/SHA256SUMS) from the same [release](https://github.com/Avlonjune7/MicDeck/releases/latest). Keep the EXE in a permanent folder. The Windows executable is unsigned. [Verify its checksum](#verify-and-pair-from-the-command-line) before opening it.
3. Open the EXE. Choose the Windows microphone and enter the Linux IPv4 address or SSH alias. Leave the username empty if the alias already specifies it. Click **连接并配置** (Connect and set up).
4. Wait for **已连接 · 静音** (Connected, muted). Select **MicDeck** in your Linux app, then click **开启麦克风** (Unmute) on Windows. Use **立即静音** (Mute now) when finished.

Pairing installs the matching receiver and enables a user service. Each machine creates its own private key and exchanges only public certificates. The sender checks the authenticated audio connection before saving the pairing. Existing installations are never silently replaced.

## Everyday controls

Left-click the tray icon or open the EXE again for settings. Right-click for capture, input selection, refresh and exit. Mute before switching inputs. Refresh the device list after unplugging or reconnecting a device.

| Tray | State | Action |
| --- | --- | --- |
| 🟢 Green mic | Streaming | Mute or quit to stop sharing |
| 🔵 Blue slash | Connected and muted | Pick the microphone and unmute |
| 🔴 Red cross | Disconnected | Check the network and receiver, then retry |

- **登录时自启** starts the app at sign-in. **登录时静默启动** keeps the window hidden at sign-in. Both are on by default, as are automatic reconnection and closing to the tray.
- **启动后自动开麦** enables automatic capture only after explicit confirmation. The first connection on launch must succeed with a ready tray and the selected device present. Changing inputs clears consent. Reconnection and device failures leave capture muted.
- Closing a remote desktop or the settings window normally leaves audio running. Applications with recording permission on Linux can hear the stream. Other applications can save audio independently.
- MicDeck leaves default devices unchanged. Select MicDeck as the Linux default only if you want all apps that follow the system input to use it. While muted, the receiver supplies silence.
- Windows uses shared WASAPI capture. Games and calls can usually share the same input. Exclusive access, driver behavior and desktop microphone permissions can affect capture.

## Verify and pair from the command line

An agent can run the following in PowerShell from the download folder. Preserve existing pairings. Do not request private keys, accept an unknown SSH host automatically, or change firewall rules or default devices.

```powershell
$expected = (Get-Content -LiteralPath .\SHA256SUMS -Raw).Trim()
$actual = (Get-FileHash -LiteralPath .\MicDeck.exe -Algorithm SHA256).Hash.ToLowerInvariant()
if ($expected -cne "$actual  MicDeck.exe") { throw 'SHA-256 mismatch' }
.\MicDeck.exe --version | Out-Host
```

For a **new pairing only**, replace `laptop` with a trusted alias or `user@IPv4`. If SSH goes through a jump host or IPv6, append the receiver's directly reachable LAN IPv4 address. Append `--no-startup` to skip the Windows login shortcut.

```powershell
.\MicDeck.exe pair laptop | Out-Host
if ($LASTEXITCODE) { throw 'Pairing failed' }
```

Success starts the Windows tray muted. On a paired machine, open the existing EXE instead. Verify the receiver in the Linux user's session.

```sh
systemctl --user is-active micdeck-linux.service
systemctl --user is-enabled micdeck-linux.service
pactl list short sources
pactl get-source-mute MicDeck
pactl get-default-source
```

The Linux mute flag is separate from the Windows capture switch. A Linux input can be unmuted while Windows sends no audio.

`--settings` opens the window, `--startup` follows login preferences and `--silent` goes straight to the tray when paired. `licenses` prints bundled notices. `devices` lists input devices. `probe` briefly opens a microphone and prints frame counts and peak levels.

## Manual setup without systemd

Use this route for a desktop with the required audio tools but no systemd user manager. Run the receiver in that desktop session. The following steps assume neither computer has an existing pairing.

1. On Linux, run `uname -m`. On Windows, export the matching receiver to an unused directory. Use `x86_64` for Intel/AMD 64-bit or `aarch64` for ARM64. Omitting the architecture preserves the old x86-64 default.

```powershell
.\MicDeck.exe export-receiver .\receiver aarch64 | Out-Host
if ($LASTEXITCODE) { throw 'Export failed' }
$profileDir = Join-Path $env:LOCALAPPDATA 'MicDeck'
if (Test-Path -LiteralPath $profileDir) { throw 'Existing profile' }
.\MicDeck.exe init $profileDir | Out-Host
if ($LASTEXITCODE) { throw 'Identity creation failed' }
```

2. Copy only `receiver/micdeck-linux` to a new directory on Linux. In that directory, create the Linux identity.

```sh
umask 077
chmod 700 ./micdeck-linux
./micdeck-linux init ./identity
```

3. Exchange **only** the two public `cert.der` files over a trusted channel. Save the Windows certificate as `identity/peer.der` on Linux, and the Linux certificate as `%LOCALAPPDATA%\MicDeck\peer.der` on Windows. Keep each `key.der` local. In the Windows profile, create a plain UTF-8 file named `peer.txt` containing the Linux LAN address and port on one line, for example `192.168.1.20:47831`.
4. Launch the receiver from its directory. Open the Windows EXE and verify the muted connection. For subsequent logins, your session manager can launch the same receiver command with absolute paths.

```sh
./micdeck-linux serve ./identity 0.0.0.0:47831 10
```

The final argument sets the receiver's jitter buffer in milliseconds. The unit in this source tree uses `10`. Try `20` if packet arrival times vary considerably. This adds about one frame of waiting. The v0.3.0 unit still uses `20` until you replace it on Linux. Updating the Windows EXE alone leaves it unchanged.

## Troubleshooting

- **SSH cannot connect.** Test the same desktop account with Windows OpenSSH. MicDeck checks host keys strictly and requires non-interactive login. The client must be in System32 or Program Files under OpenSSH. Check that the remote shell does not print a login banner to stdout for `uname -sm`.
- **Pairing stopped halfway.** Retry with the same SSH target. An unchanged public certificate can recover the previous pairing. A conflicting identity or incomplete installation stops setup. Preserve the existing keys.
- **Disconnected.** Check the user service, UDP route and any other sender instance. If the receiver IP changes, quit MicDeck on Windows, update the address in `%LOCALAPPDATA%\MicDeck\peer.txt` without changing the port and reopen the app.
- **No sound.** Check the Windows capture switch, selected mic and app permissions. Try a physical input if a virtual device supplies silence. Check the Linux input selector, mute flag, recording permission and level. Inspect recent service messages.

```sh
journalctl --user -u micdeck-linux.service -n 20
```

Windows sends 480 samples every 10 ms as 48 kHz, 16-bit mono PCM over mutually authenticated QUIC. It converts the input first if the rate, channel count or bit depth differs. Linux plays samples on its own clock, making small rate adjustments for sustained clock drift. Late packets are discarded. The PipeWire virtual input uses `pw-cat` and does not route audio to speakers.

For dropouts, check the counters for the same stream. `missing` counts frames unavailable at playout, `skipped` counts frames skipped to clear a backlog and `pipe_resets` tracks output pipe resets. Total latency depends on the PipeWire block size and the recording application's buffers as well as the jitter buffer.

Heavy system load can cause dropouts even when all three counters are zero. Run `pw-top` while streaming and watch the `ERR` column for **MicDeck** and the recorder. If either count rises during a dropout, pause the intensive task and compare another run. In this source tree, `pipe_empty` counts how often the receiver found the pipe empty at refill time. That count alone cannot tell you whether there was a gap in the recording.

In this source tree, `tail` counts waits for another frame at the end of a stream. This alone does not establish packet loss. `recovered` counts late frames played using time already available in the pipe. `resampled` counts frames adjusted for clock drift. `last_wall_age_us` includes the difference between the two system clocks, so it cannot measure one-way latency on its own.

Neither end saves recordings. Other applications with recording permission can save audio. Version 0.3 reports counters when a stream ends. For per-second diagnostics, set `MICDECK_STATS=1` in the receiver's environment when launching it. The system journal controls log retention.

## Update or remove

Version 0.3 keeps the v0.1 and v0.2 pairing format and wire protocol. Back up both programs and the Linux unit before updating. Quit the Windows tray app. Preserve `%LOCALAPPDATA%\MicDeck` and `~/.config/micdeck` (or your manual directory). Replace the EXE in place. If you move it or have a legacy shortcut without `--startup`, toggle login startup off and on in settings.

To upgrade the installed Linux receiver, export it as above with the correct architecture. **Only run the export step** for an existing pairing. Transfer the binary and unit to a staging directory over a trusted connection. Stop the user service, replace `~/.local/bin/micdeck-linux` and `~/.config/systemd/user/micdeck-linux.service`, and give the owner execute permission on the binary. Reload the service, reopen the Windows app and check both connection and input. To roll back, restore the backed-up files and repeat the reload.

```sh
systemctl --user daemon-reload
systemctl --user start micdeck-linux.service
```

To remove MicDeck, turn off Windows login startup, quit from the tray and restore any default input you changed. Stop and disable the Linux unit before removing the executable and unit files. For a manual installation, stop the receiver and remove its session startup entry. Remove identity directories only if you want to forget the pairing.

```sh
systemctl --user disable --now micdeck-linux.service
```
