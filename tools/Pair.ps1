#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9_][A-Za-z0-9_.@-]*$')][string]$SshHost,
    [Parameter(Mandatory)][ipaddress]$Address,
    [switch]$Trial
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
if ($Address.AddressFamily -ne 'InterNetwork') { throw '请输入 Debian 局域网 IPv4 地址' }
$exe = Join-Path $PSScriptRoot 'micdeck.exe'
$receiver = Join-Path $PSScriptRoot 'micdeck-linux'
$service = Join-Path $PSScriptRoot 'micdeck-linux.service'
foreach ($path in $exe,$receiver,$service) {
    if (!(Test-Path -LiteralPath $path -PathType Leaf)) { throw "缺少 $path，请先解压完整交付包" }
}
function Invoke-MicDeckRemote([string]$Command) {
    ssh -- $SshHost $Command
    if ($LASTEXITCODE) { throw "Debian 端命令失败，退出码 $LASTEXITCODE" }
}
function Copy-MicDeckFile([string]$From,[string]$To) {
    scp -q -- $From $To
    if ($LASTEXITCODE) { throw "传输失败，退出码 $LASTEXITCODE" }
}
$tag = "micdeck-trial-$([guid]::NewGuid().ToString('N'))"
$local = if ($Trial) { Join-Path ([IO.Path]::GetTempPath()) $tag } else { Join-Path $env:LOCALAPPDATA 'MicDeck' }
$remote = if ($Trial) { $tag } else { '.config/micdeck' }
if (Test-Path -LiteralPath $local) { throw "已有 $local，已停止以保留现有配对" }
$created = $false
$started = $false
try {
    Invoke-MicDeckRemote "set -eu; hostname -I | tr ' ' '\n' | grep -Fxq '$Address' || { echo '目标主机 IP 不匹配' >&2; exit 2; }; for tool in pw-cat stdbuf pactl systemctl; do command -v `"`$tool`" >/dev/null; done; pactl info >/dev/null; test ! -e $remote || { echo '已有配对目录，已停止' >&2; exit 3; }"
    if (!$Trial) {
        Invoke-MicDeckRemote 'set -eu; test ! -e .local/bin/micdeck-linux; test ! -e .config/systemd/user/micdeck-linux.service; mkdir -p .config/systemd/user .local/bin'
    }
    Invoke-MicDeckRemote "umask 077; mkdir $remote"
    $created = $true
    & $exe init $local
    if ($LASTEXITCODE) { throw 'Windows 身份创建失败' }
    Copy-MicDeckFile $receiver "${SshHost}:$remote/micdeck-linux"
    Copy-MicDeckFile $service "${SshHost}:$remote/micdeck-linux.service"
    Invoke-MicDeckRemote "set -eu; cd $remote; chmod 700 micdeck-linux; ./micdeck-linux init ."
    Copy-MicDeckFile (Join-Path $local 'cert.der') "${SshHost}:$remote/peer.der"
    Copy-MicDeckFile "${SshHost}:$remote/cert.der" (Join-Path $local 'peer.der')
    $port = if ($Trial) { 47832 } else { 47831 }
    $peer = "${Address}:$port"
    Set-Content -LiteralPath (Join-Path $local 'peer.txt') -Value $peer -Encoding ascii
    if ($Trial) {
        Invoke-MicDeckRemote "systemd-run --user --collect --unit=$tag --property=RuntimeMaxSec=45 `"`$HOME/$remote/micdeck-linux`" serve `"`$HOME/$remote`" $peer 20"
        $started = $true
        Invoke-MicDeckRemote "set -eu; sleep 1; systemctl --user is-active $tag; pactl list short sources | grep -w MicDeck"
        & $exe tone $local $peer 3 47832
        if ($LASTEXITCODE) { throw '测试音发送失败' }
    } else {
        Invoke-MicDeckRemote 'set -eu; mv -n .config/micdeck/micdeck-linux .local/bin/; mv -n .config/micdeck/micdeck-linux.service .config/systemd/user/; systemctl --user daemon-reload; systemctl --user enable --now micdeck-linux.service; sleep 1; systemctl --user is-active micdeck-linux.service; pactl list short sources | grep -w MicDeck'
        Start-Process -FilePath $exe -WindowStyle Hidden
        Write-Output '配对完成，MicDeck 已在托盘启动，默认静音。'
    }
} finally {
    if ($Trial -and $created) {
        if ($started) { Invoke-MicDeckRemote "systemctl --user stop $tag" }
        Invoke-MicDeckRemote "set -eu; cd $tag; rm -f cert.der peer.der key.der micdeck-linux micdeck-linux.service; cd ..; rmdir $tag"
        foreach ($file in 'cert.der','peer.der','key.der','peer.txt') {
            $item = Join-Path $local $file
            if (Test-Path -LiteralPath $item) { Remove-Item -LiteralPath $item }
        }
        if (Test-Path -LiteralPath $local) { [IO.Directory]::Delete($local) }
    }
}
