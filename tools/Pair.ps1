#Requires -Version 7.0
# Optional compatibility entry. Normal installation uses MicDeck.exe directly.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9_][A-Za-z0-9_.@-]*$')][string]$SshHost,
    [Parameter(Mandatory)][ipaddress]$Address,
    [switch]$Trial,
    [string]$ExePath = (Join-Path $PSScriptRoot 'MicDeck.exe')
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
if ($Address.AddressFamily -ne 'InterNetwork') { throw '请输入 Linux 局域网 IPv4 地址' }
$exe = (Resolve-Path -LiteralPath $ExePath).Path
if (!$Trial) {
    & $exe pair $SshHost $Address.ToString() | Out-Host
    if ($LASTEXITCODE) { throw "配对失败，退出码 $LASTEXITCODE" }
    return
}

# Developer-only trial. No installed service or real microphone is used.
function Invoke-MicDeckRemote([string]$Command) {
    ssh -T -o BatchMode=yes -o StrictHostKeyChecking=yes -- $SshHost $Command
    if ($LASTEXITCODE) { throw "Linux 端命令失败，退出码 $LASTEXITCODE" }
}
function Copy-MicDeckFile([string]$From,[string]$To) {
    scp -B -o StrictHostKeyChecking=yes -q -- $From $To
    if ($LASTEXITCODE) { throw "传输失败，退出码 $LASTEXITCODE" }
}
$tag = "micdeck-trial-$([guid]::NewGuid().ToString('N'))"
$folder = Join-Path ([IO.Path]::GetTempPath()) $tag
$endpoint = "${Address}:47832"
$created=$false
$started=$false
if (Test-Path -LiteralPath $folder) { throw '试用目录已存在' }
try {
    Invoke-MicDeckRemote "set -eu; hostname -I | tr ' ' '\n' | grep -Fxq '$Address'; test ! -e .config/micdeck; sources=`$(pactl list short sources); if echo `"`$sources`" | grep -w MicDeck; then exit 2; fi; umask 077; mkdir $tag"
    $created=$true
    $architecture = Invoke-MicDeckRemote 'uname -m'
    if ($architecture -cnotin 'x86_64','aarch64','arm64') { throw '仅支持 Linux x86-64 和 ARM64' }
    & $exe export-receiver $folder $architecture | Out-Host
    if ($LASTEXITCODE) { throw '导出接收端失败' }
    & $exe init $folder | Out-Host
    if ($LASTEXITCODE) { throw 'Windows 身份创建失败' }
    Copy-MicDeckFile (Join-Path $folder 'micdeck-linux') "${SshHost}:$tag/micdeck-linux"
    Invoke-MicDeckRemote "set -eu; cd $tag; chmod 700 micdeck-linux; ./micdeck-linux init ."
    Copy-MicDeckFile (Join-Path $folder 'cert.der') "${SshHost}:$tag/peer.der"
    Copy-MicDeckFile "${SshHost}:$tag/cert.der" (Join-Path $folder 'peer.der')
    Invoke-MicDeckRemote "systemd-run --user --collect --unit=$tag --property=RuntimeMaxSec=45 `"`$HOME/$tag/micdeck-linux`" serve `"`$HOME/$tag`" $endpoint 10"
    $started=$true
    Invoke-MicDeckRemote "set -eu; sleep 1; systemctl --user is-active $tag; pactl list short sources | grep -w MicDeck"
    & $exe tone $folder $endpoint 3 47832 | Out-Host
    if ($LASTEXITCODE) { throw '测试音发送失败' }
} finally {
    try {
        if ($started) { Invoke-MicDeckRemote "systemctl --user stop $tag" }
    } finally {
        try {
            if ($created) { Invoke-MicDeckRemote "set -eu; cd $tag; rm -f cert.der peer.der key.der micdeck-linux; cd ..; rmdir $tag" }
        } finally {
            if (Test-Path -LiteralPath $folder) {
                foreach ($file in 'cert.der','peer.der','key.der','micdeck-linux','micdeck-linux.service') {
                    $item = Join-Path $folder $file
                    if (Test-Path -LiteralPath $item) { Remove-Item -LiteralPath $item }
                }
                [IO.Directory]::Delete($folder)
            }
        }
    }
}
