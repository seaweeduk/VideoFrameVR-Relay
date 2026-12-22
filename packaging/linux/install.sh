#!/usr/bin/env bash
# The downloaded desktop entry runs this with "install". The menu action
# runs the installed copy with no arguments and needs no download.
set -euo pipefail
name='@NAME@'
id='@ID@'
version='@VERSION@'
digest='@SHA256@'
app=videoframevr-relay
data=${XDG_DATA_HOME:-}
[[ $data == /* ]] || data=$HOME/.local/share
bin=$HOME/.local/bin/$app
icon=icons/hicolor/scalable/apps/$id.svg
entry=applications/$id.desktop
helper=doc/$app/uninstall.sh
receipt=$data/doc/$app/installed.sha256
# Receipt order is stable. No path is ever read from a receipt.
files=("$bin" "$data/$icon" "$data/licenses/$app/LICENSE" "$data/doc/$app/README.md"
       "$data/$helper" "$data/$entry")

if command -v zenity >/dev/null; then
    ui=zenity
    icon_option=--icon
    [[ $(zenity --version) != 3.* ]] || icon_option=--icon-name
elif command -v kdialog >/dev/null; then
    ui=kdialog
else
    message="This installer needs Zenity or KDialog. You can use the Linux archive instead."
    echo "$message" >&2
    notify-send "$name" "$message" || :
    exit 1
fi

work=$(mktemp -d)
art=$data/$icon
dialog() {
    local text=$1 ok=${2:-} cancel=${3:-Cancel} more=${4:-} answer status=0
    local -a args
    if [[ $ui == zenity ]]; then
        args=(--title="$name" --width=400 --no-markup --text="$text" "$icon_option=$id")
        if [[ $ok ]]; then
            args+=(--question --ok-label="$ok" --cancel-label="$cancel")
            [[ $ok != Uninstall ]] || args+=(--default-cancel)
            [[ ! $more ]] || args+=(--extra-button="$more")
        else
            args+=(--info)
        fi
        answer=$(XDG_DATA_DIRS="$work/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}" \
            zenity "${args[@]}") || status=$?
        if [[ $more && $answer == "$more" ]]; then return 2; fi
    else
        args=(--title "$name" --icon "$art")
        if [[ $more ]]; then
            args+=(--yesnocancel "$text" --yes-label "$ok" --no-label "$more")
        elif [[ $ok ]]; then
            args+=(--yesno "$text" --yes-label "$ok" --no-label "$cancel")
        else
            args+=(--msgbox "$text")
        fi
        kdialog "${args[@]}" || status=$?
        if [[ $more && $status == 1 ]]; then return 2; fi
    fi
    [[ $status == 0 ]]
}

fail() {
    echo "$1" >&2
    dialog "$1" || :
    exit 1
}

write_error=
staged=()
changed=0
cleanup() {
    local status=$? i dir
    trap - EXIT ERR
    set +e
    # Staging and the old hard links are beside each destination, even
    # when the binary and XDG data live on different filesystems.
    for i in "${!staged[@]}"; do
        dir=${staged[i]}
        if (( i < changed )); then
            if [[ -f $dir/old ]]; then
                mv -fT -- "$dir/old" "${files[i]}" || continue
            else
                rm -f -- "${files[i]}"
            fi
        fi
        rm -f -- "$dir/old" "$dir/new"
        rmdir -- "$dir"
    done
    if [[ $write_error ]]; then
        dialog "Relay could not finish. Check your free space and folder permissions, then try again." || :
    fi
    rm -rf -- "$work"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

hash() {
    local sum
    sum=$(sha256sum < "$1") || return 1
    printf '%s' "${sum%% *}"
}

unpack() {
    local damaged="This installer is incomplete or damaged. Download it again and retry."
    [[ $(uname -m) == x86_64 ]] || fail "This installer is for x86-64 PCs."
    sed -n 's/^#://p' -- "$0" | base64 -d > "$work/package" || fail "$damaged"
    [[ $(hash "$work/package") == "$digest" ]] || fail "$damaged"
    tar -xzf "$work/package" -C "$work" || fail "Check your free space and try again."
    art=$work/share/$icon
}

check_paths() {
    local file path
    for file in "${files[@]}" "$receipt"; do
        path=$file
        while [[ $path ]]; do
            [[ ! -L $path ]] || fail "Relay can't change a link. Move it aside first: $path"
            path=${path%/*}
        done
        [[ ! -e $file || -f $file ]] || fail "Move this item aside and try again: $file"
    done
}

check_stopped() {
    local proc
    [[ -f $bin ]] || return 0
    for proc in /proc/[0-9]*/exe; do
        if [[ $proc -ef $bin ]]; then
            fail "Close Relay and try again. If you see its icon in the tray, open its menu and choose Quit."
        fi
    done
}

exec_path() {
    printf '"%s"' "$(printf '%s' "$1" | sed 's/["`$\\]/\\&/g; s/\\/\\\\/g; s/%/%%/g')"
}

prepare() {
    local launcher=$work/share/$entry file
    printf '%s\n' "$BASH_EXECUTION_STRING" > "$work/share/$helper"
    {
        sed '/^Exec=/d' "$launcher"
        # Some launchers check the executable before turning %% back into %.
        printf 'Exec=sh -c %s %s\nActions=Uninstall;\n\n' \
            "$(exec_path 'exec "$0"')" "$(exec_path "$bin")"
        printf '[Desktop Action Uninstall]\nName=Uninstall %s\nExec=bash %s\n' \
            "$name" "$(exec_path "$data/$helper")"
    } > "$work/menu"
    sources=()
    for file in "${files[@]}"; do
        case $file in
            "$bin") sources+=("$work/bin/$app") ;;
            "$data/$entry") sources+=("$work/menu") ;;
            *) sources+=("$work/share/${file#"$data/"}") ;;
        esac
    done
    {
        printf '%s\n' "$id"
        for file in "${sources[@]}"; do
            hash "$file"
            printf '\n'
        done
    } > "$work/receipt"
    sources+=("$work/receipt")
}

check_ownership() {
    local i file expected
    local -a saved=()
    if [[ -f $receipt ]]; then
        mapfile -t saved < "$receipt"
        [[ ${#saved[@]} == $((${#files[@]} + 1)) && ${saved[0]} == "$id" ]] ||
            fail "Relay couldn't read its list of installed files. Check $receipt."
    fi
    for i in "${!files[@]}"; do
        file=${files[i]}
        [[ -f $file ]] || continue
        if [[ -f $receipt ]]; then
            expected=${saved[i+1]}
        elif [[ $file == "$data/$entry" ]]; then
            # Also accept a matching manual installation of this archive.
            expected=$(hash "$work/share/$entry")
        else
            expected=$(hash "${sources[i]}")
        fi
        [[ $(hash "$file") == "$expected" ]] ||
            fail "Relay doesn't recognize this file. Move it aside and try again: $file"
    done
}

apply() {
    local i file parent dir mode
    files+=("$receipt")
    for i in "${!files[@]}"; do
        file=${files[i]}
        parent=${file%/*}
        mkdir -p -- "$parent"
        dir=$(mktemp -d "$parent/.relay.XXXXXXXX")
        staged+=("$dir")
        if [[ -f $file ]]; then ln -- "$file" "$dir/old"; fi
        if [[ $action == install ]]; then
            mode=644
            [[ $file != "$bin" ]] || mode=755
            install -m "$mode" -- "${sources[i]}" "$dir/new"
        fi
    done
    check_stopped
    for i in "${!files[@]}"; do
        if [[ $action == install ]]; then
            mv -fT -- "${staged[i]}/new" "${files[i]}"
        else
            rm -f -- "${files[i]}"
        fi
        changed=$((i + 1))
    done
    changed=0
}

# Replacing a file in scalable/apps leaves the theme directory's timestamp
# unchanged. GTK can then keep using a cache that predates the installation.
refresh_icons() {
    local theme=$data/icons/hicolor tool
    if [[ -f $theme/icon-theme.cache ]]; then
        for tool in gtk-update-icon-cache gtk4-update-icon-cache; do
            if command -v "$tool" >/dev/null && "$tool" -q -f -t "$theme"; then
                return 0
            fi
        done
    fi
    touch -- "$theme"
}

action=${1:-uninstall}
[[ $HOME == /* && $HOME != *$'\n'* && $data != *$'\n'* ]] || fail "Check your home and data folder paths."
if [[ $action == install ]]; then unpack; fi
check_paths
check_stopped
if [[ $action == install ]]; then
    if [[ -f $receipt || -f $bin ]]; then
        dialog "Update Relay to $version? You'll keep your paired headsets and settings." \
            Update Cancel Uninstall || {
            [[ $? == 2 ]] || exit 0
            action=uninstall
        }
    else
        dialog "Install Relay $version for your account? You'll find it in your applications menu." \
            Install || exit 0
    fi
fi
if [[ $action == uninstall ]]; then
    [[ -f $receipt ]] || fail "This copy wasn't installed here by the Relay installer. Use the removal steps for the Linux archive."
    dialog "Uninstall Relay? You'll keep your paired headsets, settings, sign-ins and video tools." \
        Uninstall || exit 0
fi

trap 'write_error=1; exit 1' ERR
set -E
check_paths
exec 9< "$HOME"
flock -n 9 || fail "Another installation is in progress. Try again when it finishes."
if [[ $action == install ]]; then prepare; fi
check_ownership
if [[ $action == uninstall && -f $data/$icon ]]; then
    art=$work/share/$icon
    install -D -m644 -- "$data/$icon" "$art"
fi
apply
trap - ERR
refresh_icons || echo "Could not refresh the desktop icon theme." >&2
exec 9<&-

if [[ $action == uninstall ]]; then
    config=${XDG_CONFIG_HOME:-}
    [[ $config == /* ]] || config=$HOME/.config
    login=$config/autostart/$id.desktop
    if [[ -f $login && ! -L $login ]] && grep -Fxq "X-Rune-AppId=$id" "$login"; then
        rm -- "$login" || fail "Relay was uninstalled. Remove its startup entry from $login."
    fi
    dialog "Relay was uninstalled." || :
elif dialog "Relay is ready. Open it now or later from your applications menu." \
        "Open Relay" Done; then
    "$bin" </dev/null >/dev/null 2>&1 &
fi
