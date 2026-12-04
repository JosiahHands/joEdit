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
  Darwin-x86_64) platform=macos-x64 ;;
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

# Put it in place. The program's own folders are replaced whole, so no old files stay behind;
# everything else in the folder (installed models, assets, packs, jobs) is left alone.
if [ -x "$dir/joedit" ]; then action=Updated; else action=Installed; fi
mkdir -p "$dir"
rm -rf "$dir/libs" "$dir/packs"
cp -R "$tmp/joEdit/." "$dir/"
chmod +x "$dir/joedit" "$dir"/libs/ffmpeg/* 2> /dev/null || true

echo "$action joEdit in $dir"
echo "Next: tell your AI agent to read $dir/AGENTS.md, then run \`$dir/joedit doctor\`."
