#!/usr/bin/env bash
# Install or update joEdit on macOS or Linux:
#   curl -fsSL https://raw.githubusercontent.com/Wardcode-frame/joEdit/main/install.sh | bash
# It installs into ./joEdit (or the folder in $JOEDIT_DIR), then runs `joedit setup` (the ffmpeg add-on, and
# installed add-ons and packs brought up to this version). Run it again to update: the program is replaced and
# your add-ons, models, assets and packs (libs, .models, .assets, .packs) are kept.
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
# until the end. The parts are the program, AGENTS.md, LICENSE and the pack runtime: libs/ (add-ons) and the pack
# recipes are left alone (setup brings them up to date). Whatever stops the installer before it is done (an error, Ctrl+C, a closed terminal, an agent
# cancelling it) puts the old parts back, so joEdit is never left half installed.
mkdir -p "$dir"
tmp=""
stage="$dir/.joedit-new-$$"
keep="$dir/.joedit-old-$$"
parts="joedit packs/joedit_pack.py AGENTS.md LICENSE"
done_installing=0
locked=0
finish() {
  code=$?
  trap - EXIT INT TERM HUP
  kept_safe=1
  if [ "$locked" != 1 ]; then exit "$code"; fi # another installer has the folder: it was not touched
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
  rm -rf "$stage" ${tmp:+"$tmp"}
  if [ "$kept_safe" = 1 ]; then rm -rf "$keep"; fi
  rm -rf "$lock"
  if [ "$code" = 0 ] && [ "$done_installing" != 1 ]; then code=1; fi
  exit "$code"
}
trap finish EXIT
trap 'exit 130' INT TERM HUP

# One install or update of this folder at a time (install.ps1 and `joedit update` take the same lock): a folder made
# in one step, holding this installer's process id. Without it, two installers swapping parts at once could mix two
# installs, or one's undo could throw away the other's update. A lock whose program is gone is taken over.
lock="$dir/.joedit-installing"
for attempt in 1 2 3; do
  if mkdir "$lock" 2> /dev/null; then
    echo $$ > "$lock/pid"
    locked=1
    break
  fi
  holder=$(cat "$lock/pid" 2> /dev/null || true)
  if [ -n "$holder" ] && ! kill -0 "$holder" 2> /dev/null; then
    stale="$dir/.joedit-installing-stale-$$"
    if mv "$lock" "$stale" 2> /dev/null; then rm -rf "$stale"; fi
    continue
  fi
  if [ -z "$holder" ] && [ -n "$(find "$lock" -maxdepth 0 -mmin +1 2> /dev/null)" ]; then
    rm -rf "$lock" # made over a minute ago by an installer that never wrote its id
    continue
  fi
  echo "Another joEdit install or update is running in $dir${holder:+ (process $holder)}. Try again when it has finished; nothing was changed." >&2
  exit 1
done
if [ "$locked" != 1 ]; then
  echo "Could not take the install lock $lock." >&2
  exit 1
fi
tmp=$(mktemp -d)

# Download the newest release.
url="${JOEDIT_URL:-https://github.com/Wardcode-frame/joEdit/releases/latest/download/joEdit-$platform.zip}"
echo "Downloading $url"
curl -fL --progress-bar -o "$tmp/joEdit.zip" "$url"

# Check it against the release's list of checksums. 3.1 and older have none (the answer is 404), nor has your own
# $JOEDIT_URL. Any other failure stops here: the download would go unchecked.
found=404
if [ -z "${JOEDIT_URL:-}" ]; then
  found=$(curl -sSL -w '%{http_code}' -o "$tmp/SHA256SUMS" "${url%/*}/SHA256SUMS") || found="no answer"
fi
if [ "$found" != 200 ] && [ "$found" != 404 ]; then
  echo "Could not get the release's list of checksums ($found): nothing was changed. Try again." >&2
  exit 1
fi
if [ "$found" = 200 ]; then
  if command -v sha256sum > /dev/null; then sum=$(sha256sum "$tmp/joEdit.zip"); else sum=$(shasum -a 256 "$tmp/joEdit.zip"); fi
  if ! grep -q "^${sum%% *}  joEdit-$platform.zip\$" "$tmp/SHA256SUMS"; then
    echo "The download is not the released file (its checksum differs): nothing was changed. Try again." >&2
    exit 1
  fi
fi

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
chmod +x "$new/joedit" 2> /dev/null || true
if [ ! -x "$new/joedit" ] || [ ! -f "$new/packs/joedit_pack.py" ]; then
  echo "The download is not a complete joEdit release: nothing was changed." >&2
  exit 1
fi

# Put it in place: each part of the program is swapped whole (renamed, so no old files stay behind). Everything
# else in the folder (add-ons, installed models, assets, packs, jobs) is left alone.
if [ -x "$dir/joedit" ]; then action=Updated; else action=Installed; fi
mkdir -p "$keep/packs" "$dir/packs" "$dir/libs"
for part in $parts; do
  if [ ! -e "$new/$part" ]; then continue; fi
  if [ -e "$dir/$part" ]; then mv "$dir/$part" "$keep/$part"; fi
  mv "$new/$part" "$dir/$part"
done
chmod +x "$dir/joedit" 2> /dev/null || true
done_installing=1

# Let go of the lock before setup: it takes the same lock for each add-on it installs.
rm -rf "$stage" "$tmp" "$keep" "$lock"
locked=0
echo "$action joEdit in $dir"

# What every install needs (the ffmpeg add-on), and installed add-ons and packs brought up to this version.
if ! "$dir/joedit" setup; then
  echo "joEdit is in place, but its setup did not finish: run \`$dir/joedit setup\` again." >&2
  exit 1
fi
echo "Next: tell your AI agent to read $dir/AGENTS.md, then run \`$dir/joedit doctor\`."
