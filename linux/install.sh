#!/bin/sh
# shellcheck shell=dash
# sh -c SCRIPT micdeck ELF_BYTES UNIT_BYTES CERT_BYTES auto|IPv4
# stdin: ELF, unit and Windows public DER, then EOF. Only the public reply uses stdout.
set -efu
umask 077
export PATH=/usr/bin:/bin:/usr/sbin:/sbin LC_ALL=C
exec 3>&1 4>&2 >/dev/null 2>/dev/null
error=ARGS
stage=
started=
reload=
committed=
created=
name=micdeck-linux.service

fail() { error=$1; exit 1; }
ctl() { timeout -k 1 8 systemctl --user "$@"; }
property() { ctl show --value -p "$1" "$name"; }
cleanup() {
    status=$?
    trap - EXIT
    trap "" HUP INT TERM
    set +e
    if [ -n "$stage" ]; then
        if [ -z "$committed" ]; then
            if [ -n "$started" ] && [ "$unit" -ef "$stage/unit" ]; then
                ctl stop "$name" || error=ROLLBACK
            fi
            if [ "$unit" -ef "$stage/unit" ]; then
                if [ -n "$reload" ] && [ "$(readlink "$link")" = "$unit" ]; then
                    rm -- "$link" || error=ROLLBACK
                fi
                rm -- "$unit" || error=ROLLBACK
            fi
            if [ "$bin" -ef "$stage/bin" ]; then rm -- "$bin" || error=ROLLBACK; fi
            if [ "$identity/cert.der" -ef "$stage/owner" ]; then
                rm -- "$identity/cert.der" "$identity/key.der" "$identity/peer.der" &&
                    rmdir -- "$identity" || error=ROLLBACK
            fi
            if [ -n "$reload" ]; then ctl daemon-reload || error=ROLLBACK; fi
            for d in $created; do rmdir -- "$HOME/$d"; done
        fi
        rm -r -- "$stage" || { error=ROLLBACK; status=1; }
    fi
    if [ "$status" != 0 ]; then printf "MICDECK_ERROR %s\n" "$error" >&4; exit 1; fi
}
trap cleanup EXIT
trap "fail INTERRUPTED" HUP INT TERM

size() {
    case "$1" in ""|0*|*[!0-9]*) return 1 ;; esac
    [ "${#1}" -le 8 ] && [ "$1" -le "$2" ]
}
[ "$#" = 4 ] || fail ARGS
size "$1" 67108864 || fail ARGS
size "$2" 16384 || fail ARGS
size "$3" 16384 || fail ARGS
for tool in uname id mktemp flock timeout head stat od tr sha256sum cmp openssl \
            chmod ln rm readlink rmdir mkdir grep base64 systemctl pactl pw-cat stdbuf sleep; do
    command -v "$tool" || fail DEPENDENCY
done
uid=$(id -u)
[ "$uid" != 0 ] || fail PLATFORM
[ "$(uname -s)" = Linux ] || fail PLATFORM
# ELF e_machine as two little-endian bytes.
case "$(uname -m)" in
    x86_64) machine=3e00 ;;
    aarch64|arm64) machine=b700 ;;
    *) fail PLATFORM ;;
esac
ip=$4
if [ "$ip" = auto ]; then
    # SSH_CONNECTION is client-address client-port local-address local-port.
    read -r client cport ip port extra <<END
${SSH_CONNECTION-}
END
    [ -n "$client" ] || fail ADDRESS
    [ -n "$cport" ] || fail ADDRESS
    [ -n "$port" ] || fail ADDRESS
    [ -z "$extra" ] || fail ADDRESS
fi
case "$ip" in ""|*[!0-9.]*) fail ADDRESS ;; esac
IFS=. read -r a b c d <<END
$ip
END
[ "$a.$b.$c.$d" = "$ip" ] || fail ADDRESS
for n in "$a" "$b" "$c" "$d"; do
    case "$n" in ""|0?*|*[!0-9]*) fail ADDRESS ;; esac
    [ "$n" -le 255 ] || fail ADDRESS
done
[ "$a" != 127 ] || fail ADDRESS
local_address() {
    if addresses=$(hostname -I) && [ -n "$addresses" ]; then
        for local_ip in $addresses; do
            if [ "$ip" = "$local_ip" ]; then return 0; fi
        done
    else
        # Some distributions ship iproute2 but no hostname -I.
        addresses=$(ip -o -4 addr show) || fail DEPENDENCY
        while read -r _ _ family cidr _; do
            if [ "$family" = inet ] && [ "${cidr%/*}" = "$ip" ]; then return 0; fi
        done <<END
$addresses
END
    fi
    return 1
}
local_address || fail ADDRESS

error=INSTALL
case "${HOME-}" in /*) ;; *) fail INSTALL ;; esac
[ "${XDG_CONFIG_HOME:-$HOME/.config}" = "$HOME/.config" ] || fail CONFLICT
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$uid}"
bin=$HOME/.local/bin/micdeck-linux
unit=$HOME/.config/systemd/user/$name
link=$HOME/.config/systemd/user/default.target.wants/$name
identity=$HOME/.config/micdeck
stage=$(mktemp -d "$HOME/.micdeck-install.XXXXXXXX")
receive() {
    timeout 45 head -c "$1" > "$2" || fail INPUT
    [ "$(stat -c %s "$2")" = "$1" ] || fail INPUT
}
receive "$1" "$stage/bin"
receive "$2" "$stage/unit"
receive "$3" "$stage/peer"
timeout 3 head -c 1 > "$stage/extra" || fail INPUT
[ ! -s "$stage/extra" ] || fail INPUT
exec </dev/null
elf() {
    case "$(od -An -tx1 -N20 "$1" | tr -d " \n")" in
        7f454c46020101??????????????????0[23]00"$machine") return 0 ;;
        *) return 1 ;;
    esac
}
verify() {
    # OpenSSL 1.1 has no CAstore. Disable it when the option exists.
    if openssl verify -help 2>&1 | grep -q -- "-no-CAstore"; then set -- -no-CAstore; fi
    openssl verify -no-CApath -no-CAfile "$@" -trusted "$stage/public.pem" \
        -check_ss_sig -verify_hostname micdeck.local "$stage/public.pem"
}
cert() {
    openssl x509 -inform DER -in "$1" -out "$stage/public.pem" &&
    openssl x509 -in "$stage/public.pem" -outform DER -out "$stage/public.der" &&
    cmp -s "$1" "$stage/public.der" &&
    verify
}
elf "$stage/bin" || fail BINARY
# Pin the LF bytes of linux/systemd/micdeck-linux.service, including ExecStart and WantedBy.
digest=$(sha256sum < "$stage/unit")
[ "${digest%% *}" = 73d798250b185db81ef720b161618724bdf7511bb13fefda8b47f17ae6bd2b3e ] || fail UNIT
cert "$stage/peer" || fail CERTIFICATE
exec 9<"$HOME"
flock -n 9 || fail BUSY

dirs=".local .local/bin .config .config/systemd .config/systemd/user .config/systemd/user/default.target.wants"
for d in $dirs; do
    [ ! -L "$HOME/$d" ] || fail CONFLICT
    [ ! -e "$HOME/$d" ] || [ -d "$HOME/$d" ] || fail CONFLICT
done
for p in "$bin" "$identity" "$unit"; do [ ! -L "$p" ] || fail CONFLICT; done
sources() { timeout 3 pactl list short sources; }
has_source() { printf "%s\n" "$1" | grep -Eq "^[0-9]+[[:space:]]+MicDeck[[:space:]]"; }
state=$(property LoadState) || [ "$state" = not-found ] || fail SESSION
if [ -e "$identity" ] || [ -e "$bin" ] || [ -e "$unit" ] || [ -L "$link" ] || [ -e "$link" ]; then
    # A retry is read-only, even if the Windows package is newer.
    [ "$state" = loaded ] || fail CONFLICT
    [ -d "$identity" ] || fail CONFLICT
    [ "$(stat -c %u:%a "$identity")" = "$uid:700" ] || fail CONFLICT
    for p in "$bin" "$unit" "$identity/cert.der" "$identity/key.der" "$identity/peer.der"; do
        [ ! -L "$p" ] || fail CONFLICT
        [ -f "$p" ] || fail CONFLICT
        [ "$(stat -c %u "$p")" = "$uid" ] || fail CONFLICT
    done
    cmp -s "$stage/peer" "$identity/peer.der" || fail PAIRED
    error=CONFLICT
    [ "$(stat -c %a "$identity/key.der")" = 600 ]
    [ -x "$bin" ]
    elf "$bin"
    # A read-only retry may find the previously shipped 20 ms unit.
    # Never accept a custom unit or replace an existing installation.
    if ! cmp -s "$unit" "$stage/unit"; then
        installed=$(sha256sum < "$unit")
        [ "${installed%% *}" = 73aec2b08514dd4cd108f9271798036519187b735be726053c009a4f74c27fc3 ]
    fi
    [ "$link" -ef "$unit" ]
    cert "$identity/cert.der"
    openssl x509 -in "$stage/public.pem" -pubkey -noout > "$stage/pub"
    openssl pkey -inform DER -in "$identity/key.der" -passin pass: -pubout -out "$stage/check"
    cmp -s "$stage/pub" "$stage/check"
else
    [ "$state" = not-found ] || fail CONFLICT
    list=$(sources) || fail AUDIO
    if has_source "$list"; then fail CONFLICT; fi
    chmod 700 "$stage/bin"
    timeout 8 "$stage/bin" init "$stage/id" || fail BINARY
    cert "$stage/id/cert.der" || fail BINARY
    ln -T "$stage/peer" "$stage/id/peer.der"
    ln -T "$stage/id/cert.der" "$stage/owner"
    for d in $dirs; do
        if [ ! -d "$HOME/$d" ]; then mkdir -- "$HOME/$d"; created="$d $created"; fi
    done
    # Atomic no-replace operations. Cross-device installs fail instead of copying.
    ln -T "$stage/bin" "$bin"
    timeout 8 "$stage/bin" install-identity "$stage/id" "$identity"
    ln -T "$stage/unit" "$unit"
    ln -sT "$unit" "$link"
    reload=yes
    error=SERVICE
    ctl daemon-reload
fi
error=CONFLICT
[ "$(property FragmentPath)" = "$unit" ]
overrides=$(property DropInPaths)
[ -z "$overrides" ]
[ "$(ctl is-enabled "$name")" = enabled ]
if [ -n "$reload" ]; then
    started=yes
    ctl start "$name" || fail SERVICE
fi
# A started systemd unit may still be registering its source.
error=SERVICE
n=0
while :; do
    list=$(sources) || fail AUDIO
    if has_source "$list" && ctl is-active --quiet "$name"; then break; fi
    [ "$n" -lt 30 ] || fail SERVICE
    n=$((n+1))
    sleep .2
done
pid=$(property MainPID)
case "$pid" in ""|0|*[!0-9]*) fail SERVICE ;; esac
[ "/proc/$pid/exe" -ef "$bin" ] || fail CONFLICT
# Do not expose the reply until cleanup is complete. A vanished SSH reader
# can kill the shell with SIGPIPE before its EXIT trap runs.
reply=$(base64 -w0 "$stage/public.der")
committed=yes
error=ROLLBACK
rm -r -- "$stage"
stage=
error=REPLY
printf "MICDECK/1 %s %s\n" "$ip" "$reply" >&3
