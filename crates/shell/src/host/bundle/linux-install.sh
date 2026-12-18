#!/bin/sh
# Installs @NAME@ for the current user. Written by `gpui-shell bundle`.
#
#   sh install.sh                   install from @ARCHIVE@ beside this script,
#                                   or download it; also updates an installed copy
#   sh install.sh <archive or URL>  install from that archive
#   sh install.sh --uninstall       remove it; its saved data and gpui-shell stay
#   curl -fsSL <url>/install.sh | sh
#
# No sudo: everything goes under ~/.local. The application runs on the
# gpui-shell in ~/.local/bin, which is installed when no suitable one exists.
# Whatever the source, the archive must match the checksum written here.
set -eu

id=@ID@
name=@NAME@
command_name=@COMMAND@
icon_size=@ICON_SIZE@
archive_name=@ARCHIVE@
archive_sha256=@ARCHIVE_SHA256@
download_url=@DOWNLOAD_URL@
stem=@STEM@

# Tilde resolves the current account; no environment overrides.
data_home=~/.local/share
bin_dir=~/.local/bin
bundle_home="$data_home/gpui-shell/bundles"
install_dir="$bundle_home/$id"
marker="$install_dir/.gpui-shell-owner"
owner="gpui-shell:$id:$command_name"
bin_link="$bin_dir/$command_name"
desktop_dir="$data_home/applications"
desktop_file="$desktop_dir/$id.desktop"

runtime_notice() { echo "$1"; }
runtime_fail() { echo "$1" >&2; exit 1; }

@RUNTIME_FUNCTIONS@

refresh_launcher() {
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$desktop_dir" 2>/dev/null || true
  fi
}
# State and files from an older, unmarked installer are never ours to remove.
owns_install() {
  [ ! -L "$install_dir" ] && [ -d "$install_dir" ] &&
    [ ! -L "$marker" ] && [ -f "$marker" ] && [ "$(cat "$marker")" = "$owner" ]
}

points_to() {
  [ -L "$1" ] && [ "$(readlink "$1")" = "$2" ]
}

remove_link() {
  if points_to "$1" "$2"; then rm -f "$1"; fi
}

usage() {
  echo "Usage: sh install.sh [<archive or URL>]"
  echo "       sh install.sh --uninstall"
  echo "Without an argument it installs $archive_name from beside this script,"
  if [ -n "$download_url" ]; then
    echo "or downloads it from $download_url."
  else
    echo 'so keep the two together, or name the archive.'
  fi
}

source_arg=''
case "${1:-}" in
  '') ;;
  --uninstall)
    [ "$#" -eq 1 ] || { echo 'Unexpected arguments' >&2; exit 2; }
    if ! owns_install; then
      runtime_fail "No matching installation to remove at $install_dir."
    fi
    remove_link "$bin_link" "$install_dir/$command_name"
    remove_link "$desktop_file" "$install_dir/launcher.desktop"
    rm -rf "$install_dir"
    refresh_launcher
    echo "$name is uninstalled. Its saved data and gpui-shell are kept."
    exit 0 ;;
  --help | -h) usage; exit 0 ;;
  -*) echo "Unknown option: $1" >&2; exit 2 ;;
  *) source_arg=$1 ;;
esac
[ "$#" -le 1 ] || { echo 'Unexpected arguments' >&2; exit 2; }

for utility in install ln mktemp mv readlink tar; do
  command -v "$utility" >/dev/null 2>&1 || { echo "Missing dependency: $utility" >&2; exit 1; }
done
if { [ -e "$install_dir" ] || [ -L "$install_dir" ]; } && ! owns_install; then
  runtime_fail "Refusing to replace an unrecognized installation at $install_dir."
fi

# Where the archive comes from: the argument, the file beside this script, or
# the release. Piped into `sh`, $0 is the shell, so there is no "beside".
source=''
case "$source_arg" in
  http://* | https://*) source=$source_arg ;;
  '')
    case "$0" in
      *.sh)
        if [ -f "$0" ] && [ -f "$(dirname "$0")/$archive_name" ]; then
          source="$(cd "$(dirname "$0")" && pwd -P)/$archive_name"
        fi ;;
    esac
    if [ -z "$source" ] && [ -n "$download_url" ]; then
      source="${download_url%/}/$archive_name"
    fi
    if [ -z "$source" ]; then
      echo "Cannot find $archive_name." >&2
      usage >&2
      exit 1
    fi ;;
  *)
    [ -f "$source_arg" ] || { echo "No such archive: $source_arg" >&2; exit 1; }
    source=$source_arg ;;
esac

# Now rather than at the first launch, where a download has no terminal.
# Before any file changes, so a failed download leaves an installation as it was.
ensure_runtime
echo "Using $("$runtime" --version) at $runtime"

mkdir -p "$bundle_home" "$bin_dir" "$desktop_dir"
stage=$(mktemp -d "$bundle_home/.$id.XXXXXX")
added_bin=false
added_desktop=false
cleanup() {
  # The staged tree still exists if the final rename never happened.
  if [ -d "$stage/new" ]; then
    if "$added_bin"; then remove_link "$bin_link" "$install_dir/$command_name"; fi
    if "$added_desktop"; then remove_link "$desktop_file" "$install_dir/launcher.desktop"; fi
    if [ -d "$stage/previous" ]; then
      if [ -e "$install_dir" ] || [ -L "$install_dir" ] || ! mv -T "$stage/previous" "$install_dir"; then
        echo "Previous installation preserved at $stage/previous" >&2
        return 1
      fi
    fi
  fi
  rm -rf "$stage"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

case "$source" in
  http://* | https://*)
    command -v curl >/dev/null 2>&1 || { echo 'Missing dependency: curl' >&2; exit 1; }
    echo "Downloading $source"
    curl --fail --silent --show-error --location --retry 3 "$source" -o "$stage/$archive_name" ;;
  *) cp "$source" "$stage/$archive_name" ;;
esac

if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "$stage/$archive_name" | awk '{ print $1 }')
elif command -v shasum >/dev/null 2>&1; then
  actual=$(shasum -a 256 "$stage/$archive_name" | awk '{ print $1 }')
else
  echo 'Missing a SHA-256 verifier (sha256sum or shasum).' >&2
  exit 1
fi
if [ "$actual" != "$archive_sha256" ]; then
  echo "$source does not match the $archive_name this script was written for." >&2
  exit 1
fi

mkdir "$stage/unpacked"
tar -xzf "$stage/$archive_name" -C "$stage/unpacked"
here="$stage/unpacked/$stem"
if [ ! -f "$here/$command_name" ] || [ ! -f "$here/app/gpui-shell.json" ]; then
  echo "$archive_name does not hold $stem/$command_name and its app." >&2
  exit 1
fi

# Copy first, then swap: a failed copy leaves the installed version untouched.
mkdir "$stage/new"
install -m 755 "$here/$command_name" "$stage/new/$command_name"
cp -R "$here/app" "$stage/new/app"
printf '%s\n' "$owner" > "$stage/new/.gpui-shell-owner"
icon=application-x-executable
if [ -n "$icon_size" ] && [ -f "$here/$command_name.png" ]; then
  install -m 644 "$here/$command_name.png" "$stage/new/icon.png"
  icon=$(printf '%s' "$install_dir/icon.png" | sed 's/\\/\\\\/g')
fi

# Desktop Exec quoting has its own grammar; escape the account path literally.
desktop_exec=$(printf '%s' "$install_dir/$command_name" | sed 's/\\/\\\\/g; s/"/\\"/g; s/`/\\`/g; s/\$/\\$/g; s/%/%%/g')
cat > "$stage/new/launcher.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=$name
Exec="$desktop_exec"
Icon=$icon
Terminal=false
Categories=Utility;
StartupWMClass=$id
StartupNotify=true
DESKTOP
# Every payload file is in the staged tree. No launcher is overwritten.
if ! points_to "$bin_link" "$install_dir/$command_name"; then
  ln -sT "$install_dir/$command_name" "$bin_link"
  added_bin=true
fi
if ! points_to "$desktop_file" "$install_dir/launcher.desktop"; then
  ln -sT "$install_dir/launcher.desktop" "$desktop_file"
  added_desktop=true
fi
if [ -e "$install_dir" ]; then
  owns_install || runtime_fail "The existing installation changed during staging."
  mv -T "$install_dir" "$stage/previous"
fi
mv -T "$stage/new" "$install_dir"
refresh_launcher

echo "$name is installed in $install_dir."
echo 'Open it from your application launcher, or run:'
echo "  $bin_link"
case ":${PATH:-}:" in
  *":$bin_dir:"*) ;;
  *) echo "Add $bin_dir to PATH to run it as \`$command_name\`." ;;
esac
