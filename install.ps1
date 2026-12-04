# Install or update joEdit on Windows.
#   PowerShell:      irm https://raw.githubusercontent.com/JosiahHands/joEdit/main/install.ps1 | iex
#   Command Prompt:  powershell -NoProfile -ExecutionPolicy Bypass -Command "irm https://raw.githubusercontent.com/JosiahHands/joEdit/main/install.ps1 | iex"
# It installs into .\joEdit (or the folder in $env:JOEDIT_DIR). Run it again to update: the program
# is replaced and your installed models, assets and packs (.models, .assets, .packs) are kept.
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue" # Invoke-WebRequest is much faster without its progress bar

$dir = if ($env:JOEDIT_DIR) { $env:JOEDIT_DIR } else { Join-Path (Get-Location) "joEdit" }

# One build for x64 (Windows on ARM runs it too).
if (-not [Environment]::Is64BitOperatingSystem) { throw "joEdit needs 64-bit Windows." }
if (Test-Path (Join-Path $dir "Cargo.toml")) {
  throw "$dir is a source checkout: update it with ``git pull`` and ``cargo build --release``."
}

# Download the newest release into a temporary folder.
$url = if ($env:JOEDIT_URL) { $env:JOEDIT_URL } else { "https://github.com/JosiahHands/joEdit/releases/latest/download/joEdit.zip" }
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("joEdit-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
  Write-Host "Downloading $url"
  Invoke-WebRequest -Uri $url -OutFile (Join-Path $tmp "joEdit.zip") -UseBasicParsing
  # The Windows zip holds the files themselves (so Explorer's "Extract All" makes a joEdit folder).
  $new = Join-Path $tmp "joEdit"
  Expand-Archive -Path (Join-Path $tmp "joEdit.zip") -DestinationPath $new

  # Check the download before touching anything.
  foreach ($part in "joedit.exe", "libs", "packs\joedit_pack.py") {
    if (-not (Test-Path (Join-Path $new $part))) { throw "The download is not a complete joEdit release: nothing was changed." }
  }

  # Put it in place. The program's own parts are swapped whole (the old ones are kept until the new ones are in,
  # and put back if anything fails), so no old files stay behind. Everything else in the folder (installed models,
  # assets, packs, jobs) is left alone.
  $action = if (Test-Path (Join-Path $dir "joedit.exe")) { "Updated" } else { "Installed" }
  $old = Join-Path $tmp "old"
  New-Item -ItemType Directory -Force -Path $dir, $old | Out-Null
  # The program's parts, including the libraries it loads from its folder (DirectML.dll).
  $parts = @("joedit.exe", "libs", "packs", "AGENTS.md", "LICENSE") + @(Get-ChildItem -Path $new -Filter *.dll | ForEach-Object { $_.Name })
  try {
    foreach ($part in $parts) {
      if (Test-Path (Join-Path $dir $part)) { Move-Item (Join-Path $dir $part) (Join-Path $old $part) }
      if (Test-Path (Join-Path $new $part)) { Copy-Item (Join-Path $new $part) (Join-Path $dir $part) -Recurse }
    }
  } catch {
    foreach ($part in $parts) {
      if (Test-Path (Join-Path $old $part)) {
        Remove-Item -Recurse -Force (Join-Path $dir $part) -ErrorAction SilentlyContinue
        Move-Item (Join-Path $old $part) (Join-Path $dir $part)
      }
    }
    throw "The update failed (is joEdit still running?): the joEdit that was there is back. $_"
  }

  Write-Host "$action joEdit in $dir"
  Write-Host "Next: tell your AI agent to read $dir\AGENTS.md, then run ``$dir\joedit.exe doctor``."
} finally {
  Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
