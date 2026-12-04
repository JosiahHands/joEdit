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
$url = "https://github.com/JosiahHands/joEdit/releases/latest/download/joEdit-windows-x64.zip"
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("joEdit-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
  Write-Host "Downloading $url"
  Invoke-WebRequest -Uri $url -OutFile (Join-Path $tmp "joEdit.zip") -UseBasicParsing
  Expand-Archive -Path (Join-Path $tmp "joEdit.zip") -DestinationPath $tmp

  # Put it in place. The program's own folders are replaced whole, so no old files stay behind;
  # everything else in the folder (installed models, assets, packs, jobs) is left alone.
  $action = if (Test-Path (Join-Path $dir "joedit.exe")) { "Updated" } else { "Installed" }
  New-Item -ItemType Directory -Force -Path $dir | Out-Null
  foreach ($folder in "libs", "packs") {
    $old = Join-Path $dir $folder
    if (Test-Path $old) { Remove-Item -Recurse -Force $old }
  }
  Copy-Item -Path (Join-Path $tmp "joEdit\*") -Destination $dir -Recurse -Force

  Write-Host "$action joEdit in $dir"
  Write-Host "Next: tell your AI agent to read $dir\AGENTS.md, then run ``$dir\joedit.exe doctor``."
} finally {
  Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
