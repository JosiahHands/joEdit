#!/usr/bin/env bash
# Install or update joEdit on macOS or Linux:
#   curl -fsSL https://raw.githubusercontent.com/JosiahHands/joEdit/main/install.sh | bash
# It installs into ./joEdit (or the folder in $JOEDIT_DIR). Run it again to update: the program
# is replaced and your installed models, assets and packs (.models, .assets, .packs) are kept.
set -euo pipefail

dir="${JOEDIT_DIR:-$PWD/joEdit}"

# Which build fits this computer.
case "$(uname -s)-$(uname -m)" in
  Darwin-arm64) platform=macos-arm64 ;;
  Darwin-x86_64) echo "joEdit needs a Mac with Apple Silicon (its AI engine has no Intel Mac build)." >&2; exit 1 ;;
  Linux-x86_64) platform=linux-x64 ;;
  Linux-aarch64 | Linux-arm64) platform=linux-arm64 ;;
  *) echo "joEdit has no build for $(uname -s) $(uname -m)." >&2; exit 1 ;;
esac

if [ -f "$dir/Cargo.toml" ]; then
  echo "$dir is a source checkout: update it with \`git pull\` and \`cargo build --release\`." >&2
  exit 1
fi

# The new release is unpacked next to the installation (stage) and the parts that were there are kept aside (keep)
# until the end. Whatever stops the installer before it is done (an error, Ctrl+C, a closed terminal, an agent
# cancelling it) puts the old parts back, so joEdit is never left half installed.
mkdir -p "$dir"
tmp=$(mktemp -d)
stage="$dir/.joedit-new-$$"
keep="$dir/.joedit-old-$$"
parts="joedit libs packs AGENTS.md LICENSE"
done_installing=0
finish() {
  code=$?
  trap - EXIT INT TERM HUP
  kept_safe=1
  if [ "$done_installing" != 1 ]; then
    for part in $parts; do
      if [ -e "$keep/$part" ]; then
        rm -rf "${dir:?}/$part"
        mv "$keep/$part" "$dir/$part" || kept_safe=0
      fi
    done
    if [ "$kept_safe" = 1 ]; then
      echo "joEdit was not changed (the installer stopped before it was done)." >&2
    else
      echo "Could not put every old part back: they are in $keep" >&2
    fi
  fi
  rm -rf "$stage" "$tmp"
  if [ "$kept_safe" = 1 ]; then rm -rf "$keep"; fi
  if [ "$code" = 0 ] && [ "$done_installing" != 1 ]; then code=1; fi
  exit "$code"
}
trap finish EXIT
trap 'exit 130' INT TERM HUP

# Download the newest release.
url="${JOEDIT_URL:-https://github.com/JosiahHands/joEdit/releases/latest/download/joEdit-$platform.zip}"
echo "Downloading $url"
curl -fL --progress-bar -o "$tmp/joEdit.zip" "$url"

# Unpack it (unzip, or bsdtar, or Python when unzip is missing).
mkdir -p "$stage"
if command -v unzip > /dev/null; then
  unzip -q "$tmp/joEdit.zip" -d "$stage"
elif command -v bsdtar > /dev/null; then
  bsdtar -xf "$tmp/joEdit.zip" -C "$stage"
else
  python3 -m zipfile -e "$tmp/joEdit.zip" "$stage"
fi

# Check the download before touching anything. (Python's unzip drops the "can run" mark, so set it first.)
new="$stage/joEdit"
chmod +x "$new/joedit" "$new"/libs/ffmpeg/* 2> /dev/null || true
if [ ! -x "$new/joedit" ] || [ ! -d "$new/libs" ] || [ ! -f "$new/packs/joedit_pack.py" ]; then
  echo "The download is not a complete joEdit release: nothing was changed." >&2
  exit 1
fi

# Put it in place: each part of the program is swapped whole (renamed, so no old files stay behind). Everything
# else in the folder (installed models, assets, packs, jobs) is left alone.
if [ -x "$dir/joedit" ]; then action=Updated; else action=Installed; fi
for lib in "$new"/*.so "$new"/*.dylib; do # libraries the program loads from its folder, if any
  if [ -e "$lib" ]; then parts="$parts $(basename "$lib")"; fi
done
mkdir -p "$keep"
for part in $parts; do
  if [ ! -e "$new/$part" ]; then continue; fi
  if [ -e "$dir/$part" ]; then mv "$dir/$part" "$keep/$part"; fi
  mv "$new/$part" "$dir/$part"
done
chmod +x "$dir/joedit" "$dir"/libs/ffmpeg/* 2> /dev/null || true
done_installing=1

echo "$action joEdit in $dir"
echo "Next: tell your AI agent to read $dir/AGENTS.md, then run \`$dir/joedit doctor\`."
