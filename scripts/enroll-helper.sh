#!/bin/sh
# Fixed remote stdin installer; called over authenticated SSH, not a root setup.
set -eu
# -- directory check: the same lines in enroll-helper.sh and enroll-tmux.sh --
# cx shows the "cx: " lines to the user: every refusal names what and which path.
refuse() { printf 'cx: %s\n' "$*" >&2; exit 1; }
writable() { [ "$((0$(stat -c %a "$1") & 0022))" != 0 ]; }
check_dir() {
    path=$1
    while [ "$path" != / ]; do
        if [ -L "$path" ]; then
            case "$path" in
                "$HOME"/*) refuse "$path is a symbolic link, and cx installs only into real directories. Fix: rm $path && mkdir $path (what it points to stays)";;
                *) refuse "the home directory $HOME is reached through a symbolic link ($path), and cx installs only into real directories. Use an account whose home is a real path";;
            esac
        fi
        if [ -e "$path" ]; then
            [ -d "$path" ] || refuse "$path is not a directory. Move it out of the way: mv $path $path.old"
            owner=$(stat -c %u "$path") || refuse "$path cannot be read"
            [ "$owner" = "$(id -u)" ] || [ "$owner" = 0 ] || refuse "$path belongs to another user (uid $owner). Fix: sudo chown $(id -u) $path"
            if writable "$path"; then
                # Your own directories below home are repaired by tighten; nothing else is.
                [ "$((0$(stat -c %a "$path") & 01000))" = 0 ] || refuse "$path is a directory all users of this device share, so nothing below it is safe to install into. Use an account whose home is elsewhere"
                [ "$owner" = "$(id -u)" ] || refuse "$path is root's and other users can change it. Fix: sudo chmod go-w $path"
                case "$path" in
                    "$HOME"/*) ;;
                    *) refuse "$path can be changed by other users of this device. Fix: chmod go-w $path";;
                esac
            fi
        elif [ "$path" = "$HOME" ]; then
            refuse "the home directory $path does not exist"
        fi
        path=${path%/*}; [ -n "$path" ] || path=/
    done
}
tighten() {
    tightened=
    for path in "$HOME/.local" "$HOME/.local/bin" "$HOME/.local/state" "$HOME/.local/state/cx"; do
        if [ -d "$path" ] && writable "$path"; then
            chmod go-w "$path" || refuse "$path can be changed by other users, and cx could not take that away. Fix: chmod go-w $path"
            tightened="$tightened ~${path#"$HOME"}"
        fi
    done
    [ -z "$tightened" ] || printf 'cx: note: removed write permission for other users (group and others) from%s\n' "$tightened" >&2
}
case "$HOME" in /*) HOME=${HOME%/};; *) refuse "HOME is not an absolute path: $HOME";; esac
# -- end of the directory check --
[ "$(id -u)" -ne 0 ] || refuse 'this is the root account; add an ordinary account of this device instead (user@host)'
# Honor existing user-owned launchers (including tmux wrappers) on SSH's minimal PATH.
PATH="$HOME/.local/bin:$PATH"
export PATH
missing=
tools='curl openssl ssh tmux pdftoppm pdfinfo ip ping infocmp flock tar gzip stat timeout install mktemp head sed grep'
if [ "${CX_ENROLL_MINIMAL:-0}" = 1 ]; then
    # The signed helper is downloaded/verified by the viewer, never by the robot.
    # Missing optional runtimes remain unavailable; no packages/profile changes.
    tools='id mkdir ssh ip flock stat timeout mktemp cat chmod mv rm'
fi
for tool in $tools; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        if [ "$tool" != ip ] || { [ ! -x /usr/sbin/ip ] && [ ! -x /sbin/ip ]; }; then
            missing="$missing $tool"
        fi
    fi
done
if [ -n "$missing" ]; then
    refuse "this device lacks tools cx needs:$missing. Install them there with its package manager, then add it again"
fi
umask 077
check_dir "$HOME/.local/bin"
check_dir "$HOME/.local/state/cx"
tighten
mkdir -p "$HOME/.local/bin" "$HOME/.local/state/cx" || refuse "cannot create $HOME/.local/bin and $HOME/.local/state/cx"
lock="$HOME/.local/state/cx/maintenance.lock"
for path in "$lock" "$HOME/.local/bin/cx"; do
    [ ! -L "$path" ] || refuse "$path is a symbolic link; cx does not replace links. Remove it: rm $path"
    if [ -e "$path" ]; then
        if [ ! -f "$path" ] || [ "$(stat -c %u "$path")" != "$(id -u)" ] || [ "$(stat -c %h "$path")" != 1 ]; then
            refuse "$path is not a plain file of this account (another owner, a second hard link, or not a file). Move it away: mv $path $path.old"
        fi
    fi
done
( : >>"$lock" ) 2>/dev/null || refuse "cannot write $lock"
exec 9>>"$lock"
flock -n 9 || { echo "cx: another cx install or update holds $lock on this device; try again in a minute" >&2; exit 75; }
if [ -n "${CX_ENROLL_UPDATE_VERSION:-}" ]; then
    # Viewer already verified the signed artifact. Recheck monotonicity while locked,
    # including concurrent direct updaters; never replace an equal/newer disk CLI.
    command -v sort >/dev/null 2>&1 || refuse 'this device lacks a tool cx needs: sort'
    case "$CX_ENROLL_UPDATE_VERSION" in *[!0-9.]*|'') refuse 'invalid update version';; esac
    current=$(timeout 10 "$HOME/.local/bin/cx" --version) || refuse "$HOME/.local/bin/cx does not run; add the device again to replace it"
    current=${current#cx }
    case "$current" in *[!0-9.]*|'') refuse "$HOME/.local/bin/cx gives no version number; add the device again to replace it";; esac
    newest=$(printf '%s\n%s\n' "$current" "$CX_ENROLL_UPDATE_VERSION" | sort -V | tail -n 1)
    if [ "$newest" != "$CX_ENROLL_UPDATE_VERSION" ] || [ "$current" = "$newest" ]; then
        echo "cx: $HOME/.local/bin/cx is already version $current" >&2
        exit 76
    fi
fi
tmp=$(mktemp "$HOME/.local/bin/.cx-install.XXXXXX") || refuse "cannot write in $HOME/.local/bin"
trap 'rm -f "$tmp"' EXIT
trap 'exit 130' INT
trap 'exit 143' HUP TERM
cat > "$tmp" || refuse "cannot write in $HOME/.local/bin (is its disk full?)"
chmod 700 "$tmp"
probe=$(timeout 10 "$tmp" --version) || refuse "the cx binary does not run from $HOME/.local/bin on this device (a disk mounted noexec, or an incomplete transfer)"
if [ -n "${CX_ENROLL_UPDATE_VERSION:-}" ]; then
    [ "$probe" = "cx $CX_ENROLL_UPDATE_VERSION" ] || refuse 'the transferred cx binary is not the expected version'
fi
mv "$tmp" "$HOME/.local/bin/cx" || refuse "cannot replace $HOME/.local/bin/cx"
