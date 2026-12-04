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

# Download the newest release into a temporary folder.
url="${JOEDIT_URL:-https://github.com/JosiahHands/joEdit/releases/latest/download/joEdit-$platform.zip}"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
echo "Downloading $url"
curl -fL --progress-bar -o "$tmp/joEdit.zip" "$url"

# Unpack it (unzip, or bsdtar, or Python when unzip is missing).
if command -v unzip > /dev/null; then
  unzip -q "$tmp/joEdit.zip" -d "$tmp"
elif command -v bsdtar > /dev/null; then
  bsdtar -xf "$tmp/joEdit.zip" -C "$tmp"
else
  python3 -m zipfile -e "$tmp/joEdit.zip" "$tmp"
fi

# Check the download before touching anything. (Python's unzip drops the "can run" mark, so set it first.)
new="$tmp/joEdit"
chmod +x "$new/joedit" "$new"/libs/ffmpeg/* 2> /dev/null || true
if [ ! -x "$new/joedit" ] || [ ! -d "$new/libs" ] || [ ! -f "$new/packs/joedit_pack.py" ]; then
  echo "The download is not a complete joEdit release: nothing was changed." >&2
  exit 1
fi

# Put it in place. The program's own parts are swapped whole (the old ones are kept until the new ones are in,
# and put back if anything fails), so no old files stay behind. Everything else in the folder (installed models,
# assets, packs, jobs) is left alone.
if [ -x "$dir/joedit" ]; then action=Updated; else action=Installed; fi
mkdir -p "$dir" "$tmp/old"
parts="joedit libs packs AGENTS.md LICENSE"
for lib in "$new"/*.so "$new"/*.dylib; do # libraries the program loads from its folder, if any
  if [ -e "$lib" ]; then parts="$parts $(basename "$lib")"; fi
done
restore() {
  for part in $parts; do
    if [ -e "$tmp/old/$part" ]; then rm -rf "${dir:?}/$part"; mv "$tmp/old/$part" "$dir/$part"; fi
  done
  echo "The update failed: the joEdit that was there is back." >&2
  exit 1
}
for part in $parts; do
  if [ -e "$dir/$part" ]; then mv "$dir/$part" "$tmp/old/$part" || restore; fi
  if [ -e "$new/$part" ]; then cp -R "$new/$part" "$dir/$part" || restore; fi
done
chmod +x "$dir/joedit" "$dir"/libs/ffmpeg/* 2> /dev/null || true

echo "$action joEdit in $dir"
echo "Next: tell your AI agent to read $dir/AGENTS.md, then run \`$dir/joedit doctor\`."
