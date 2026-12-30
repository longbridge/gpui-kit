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
bin_link="$bin_dir/$command_name"
desktop_dir="$data_home/applications"
desktop_file="$desktop_dir/$id.desktop"
# Where installers up to gpui-shell 1.2.0 put the application. Other software
# with the same id may keep its own files there.
legacy_dir="$data_home/$id"
legacy_icon="$data_home/icons/hicolor/${icon_size}x${icon_size}/apps/$id.png"

runtime_notice() { echo "$1"; }
runtime_fail() { echo "$1" >&2; exit 1; }

@RUNTIME_FUNCTIONS@

refresh_launcher() {
  if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$desktop_dir" 2>/dev/null || true
  fi
}

# Prints the launcher an older installer left in $legacy_dir, or nothing. The
# launcher says what wrote it; its name follows the application's, which may
# have changed since.
find_legacy_launcher() {
  if [ -L "$legacy_dir" ] || [ ! -f "$legacy_dir/app/gpui-shell.json" ]; then return 0; fi
  for file in "$legacy_dir"/*; do
    if [ -f "$file" ] && [ ! -L "$file" ] &&
      head -n 2 "$file" 2>/dev/null | grep -qF 'Written by `gpui-shell bundle`'; then
      printf '%s' "$file"
      return 0
    fi
  done
}
legacy_launcher=$(find_legacy_launcher)
# The old launcher may be gone while the link and desktop entry that name it
# stay. An existing file there that find_legacy_launcher does not recognize is
# another program's.
legacy_gone=''
if [ ! -e "$legacy_dir/$command_name" ]; then legacy_gone="$legacy_dir/$command_name"; fi

# Desktop Exec quoting has its own grammar; escape the account path literally.
desktop_quote() {
  printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g; s/`/\\`/g; s/\$/\\$/g; s/%/%%/g'
}

# Only what this application installed is removed or replaced: a link to its
# launcher, and a desktop entry that starts it.
points_to() {
  [ -n "$2" ] && [ -L "$1" ] && [ "$(readlink "$1")" = "$2" ]
}
owns_link() {
  points_to "$bin_link" "$install_dir/$command_name" ||
    points_to "$bin_link" "$legacy_launcher" || points_to "$bin_link" "$legacy_gone"
}
desktop_starts() {
  [ -n "$1" ] && [ -f "$desktop_file" ] &&
    grep '^Exec=' "$desktop_file" | grep -qF "$(desktop_quote "$1")"
}
owns_legacy_desktop() {
  desktop_starts "$legacy_launcher" || desktop_starts "$legacy_gone"
}
owns_desktop() {
  desktop_starts "$install_dir/" || owns_legacy_desktop
}

# Removes an older installation, and leaves the files it did not write.
remove_legacy() {
  [ -n "$legacy_launcher" ] || return 0
  legacy_link="$bin_dir/$(basename "$legacy_launcher")"
  if points_to "$legacy_link" "$legacy_launcher"; then rm -f "$legacy_link"; fi
  rm -rf "$legacy_dir/app"
  rm -f "$legacy_launcher"
  rmdir "$legacy_dir" 2>/dev/null || true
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
    if [ -L "$install_dir" ]; then
      echo "Refusing to remove the linked application: $install_dir" >&2
      exit 1
    fi
    if owns_link; then rm -f "$bin_link"; fi
    if owns_legacy_desktop; then rm -f "$legacy_icon"; fi
    if owns_desktop; then rm -f "$desktop_file"; fi
    rm -rf "$install_dir"
    remove_legacy
    refresh_launcher
    echo "$name is uninstalled. Its saved data and gpui-shell are kept."
    exit 0 ;;
  --help | -h) usage; exit 0 ;;
  -*) echo "Unknown option: $1" >&2; exit 2 ;;
  *) source_arg=$1 ;;
esac
[ "$#" -le 1 ] || { echo 'Unexpected arguments' >&2; exit 2; }

for utility in install mktemp readlink tar; do
  command -v "$utility" >/dev/null 2>&1 || { echo "Missing dependency: $utility" >&2; exit 1; }
done
if [ -L "$install_dir" ]; then
  echo "Refusing to replace the linked application: $install_dir" >&2
  exit 1
fi
if { [ -e "$bin_link" ] || [ -L "$bin_link" ]; } && ! owns_link; then
  echo "Refusing to replace $bin_link, which this application did not install." >&2
  exit 1
fi
if { [ -e "$desktop_file" ] || [ -L "$desktop_file" ]; } && ! owns_desktop; then
  echo "Refusing to replace $desktop_file, which this application did not install." >&2
  exit 1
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
trap 'rm -rf "$stage"' EXIT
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
icon=application-x-executable
if [ -n "$icon_size" ] && [ -f "$here/$command_name.png" ]; then
  install -m 644 "$here/$command_name.png" "$stage/new/icon.png"
  icon=$(printf '%s' "$install_dir/icon.png" | sed 's/\\/\\\\/g')
fi
if [ -e "$install_dir" ]; then mv "$install_dir" "$stage/previous"; fi
if ! mv "$stage/new" "$install_dir"; then
  [ ! -e "$stage/previous" ] || mv "$stage/previous" "$install_dir"
  exit 1
fi

ln -sfn "$install_dir/$command_name" "$bin_link"
desktop_exec=$(desktop_quote "$install_dir/$command_name")
cat > "$stage/$id.desktop" <<DESKTOP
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
if owns_legacy_desktop; then rm -f "$legacy_icon"; fi
install -m 644 "$stage/$id.desktop" "$desktop_file"
remove_legacy
refresh_launcher

echo "$name is installed in $install_dir."
echo 'Open it from your application launcher, or run:'
echo "  $bin_link"
case ":${PATH:-}:" in
  *":$bin_dir:"*) ;;
  *) echo "Add $bin_dir to PATH to run it as \`$command_name\`." ;;
esac
