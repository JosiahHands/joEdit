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

# The new release is unpacked next to the installation ($stage) and the parts that were there are kept aside ($old)
# until the end. Whatever stops the installer before it is done (an error, Ctrl+C, a closed window) puts the old
# parts back in the finally block, so joEdit is never left half installed.
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("joEdit-" + [Guid]::NewGuid())
$stage = Join-Path $dir (".joedit-new-" + $PID)
$old = Join-Path $dir (".joedit-old-" + $PID)
$parts = @("joedit.exe", "libs", "packs", "AGENTS.md", "LICENSE")
$installed = $false
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
  $url = if ($env:JOEDIT_URL) { $env:JOEDIT_URL } else { "https://github.com/JosiahHands/joEdit/releases/latest/download/joEdit.zip" }
  Write-Host "Downloading $url"
  Invoke-WebRequest -Uri $url -OutFile (Join-Path $tmp "joEdit.zip") -UseBasicParsing
  # The Windows zip holds the files themselves (so Explorer's "Extract All" makes a joEdit folder).
  Expand-Archive -Path (Join-Path $tmp "joEdit.zip") -DestinationPath $stage

  # Check the download before touching anything.
  foreach ($part in "joedit.exe", "libs", "packs\joedit_pack.py") {
    if (-not (Test-Path (Join-Path $stage $part))) { throw "The download is not a complete joEdit release: nothing was changed." }
  }

  # Put it in place: each part of the program is swapped whole (renamed, so no old files stay behind). Everything
  # else in the folder (installed models, assets, packs, jobs) is left alone.
  $action = if (Test-Path (Join-Path $dir "joedit.exe")) { "Updated" } else { "Installed" }
  # The program's parts, including the libraries it loads from its folder (DirectML.dll).
  $parts += @(Get-ChildItem -Path $stage -Filter *.dll | ForEach-Object { $_.Name })
  New-Item -ItemType Directory -Force -Path $old | Out-Null
  foreach ($part in $parts) {
    if (-not (Test-Path (Join-Path $stage $part))) { continue }
    if (Test-Path (Join-Path $dir $part)) { Move-Item (Join-Path $dir $part) (Join-Path $old $part) }
    Move-Item (Join-Path $stage $part) (Join-Path $dir $part)
  }
  $installed = $true
  Write-Host "$action joEdit in $dir"
  Write-Host "Next: tell your AI agent to read $dir\AGENTS.md, then run ``$dir\joedit.exe doctor``."
} catch {
  Write-Host "The install failed (is joEdit still running?): $_"
  throw
} finally {
  $safe = $true
  if (-not $installed) {
    foreach ($part in $parts) {
      if (Test-Path (Join-Path $old $part)) {
        Remove-Item -Recurse -Force (Join-Path $dir $part) -ErrorAction SilentlyContinue
        try { Move-Item (Join-Path $old $part) (Join-Path $dir $part) } catch { $safe = $false }
      }
    }
    if ($safe) { Write-Host "joEdit was not changed." } else { Write-Host "Could not put every old part back: they are in $old" }
  }
  Remove-Item -Recurse -Force $stage, $tmp -ErrorAction SilentlyContinue
  if ($safe) { Remove-Item -Recurse -Force $old -ErrorAction SilentlyContinue }
}
