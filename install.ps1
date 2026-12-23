# Install or update joEdit on Windows.
#   PowerShell:      irm https://raw.githubusercontent.com/Wardcode-frame/joEdit/main/install.ps1 | iex
#   Command Prompt:  powershell -NoProfile -ExecutionPolicy Bypass -Command "irm https://raw.githubusercontent.com/Wardcode-frame/joEdit/main/install.ps1 | iex"
# It installs into .\joEdit (or the folder in $env:JOEDIT_DIR), then runs `joedit setup` (the ffmpeg add-on, and
# installed add-ons and packs brought up to this version). Run it again to update: the program is replaced and
# your add-ons, models, assets and packs (libs, .models, .assets, .packs) are kept.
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
# parts back in the finally block, so joEdit is never left half installed. The parts are the program, AGENTS.md,
# LICENSE and the pack runtime: libs\ (add-ons) and the pack recipes are left alone (setup brings them up to date).
New-Item -ItemType Directory -Force -Path $dir | Out-Null

# One install or update of this folder at a time (install.sh and `joedit update` take the same lock): a folder made
# in one step, holding this installer's process id. Without it, two installers swapping parts at once could mix two
# installs, or one's undo could throw away the other's update. A lock whose program is gone is taken over.
$lock = Join-Path $dir ".joedit-installing"
$locked = $false
foreach ($attempt in 1..3) {
  try {
    New-Item -ItemType Directory -Path $lock -ErrorAction Stop | Out-Null
    Set-Content -Path (Join-Path $lock "pid") -Value $PID -NoNewline
    $locked = $true
    break
  } catch {
    if (-not (Test-Path $lock)) { throw }
  }
  $holder = Get-Content -Path (Join-Path $lock "pid") -ErrorAction SilentlyContinue | Select-Object -First 1
  $made = (Get-Item $lock -ErrorAction SilentlyContinue).LastWriteTime
  if ($holder -and -not (Get-Process -Id ([int]$holder) -ErrorAction SilentlyContinue)) {
    $stale = ".joedit-installing-stale-" + $PID
    try { Rename-Item -Path $lock -NewName $stale -ErrorAction Stop; Remove-Item -Recurse -Force (Join-Path $dir $stale) } catch {}
    continue
  }
  if (-not $holder -and $made -and ((Get-Date) - $made).TotalSeconds -gt 60) {
    Remove-Item -Recurse -Force $lock -ErrorAction SilentlyContinue # made over a minute ago by an installer that never wrote its id
    continue
  }
  $who = if ($holder) { " (process $holder)" } else { "" }
  throw "Another joEdit install or update is running in $dir$who. Try again when it has finished; nothing was changed."
}
if (-not $locked) { throw "Could not take the install lock $lock." }

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("joEdit-" + [Guid]::NewGuid())
$stage = Join-Path $dir (".joedit-new-" + $PID)
$old = Join-Path $dir (".joedit-old-" + $PID)
$parts = @("joedit.exe", "packs\joedit_pack.py", "AGENTS.md", "LICENSE")
$installed = $false
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
  $url = if ($env:JOEDIT_URL) { $env:JOEDIT_URL } else { "https://github.com/Wardcode-frame/joEdit/releases/latest/download/joEdit.zip" }
  Write-Host "Downloading $url"
  Invoke-WebRequest -Uri $url -OutFile (Join-Path $tmp "joEdit.zip") -UseBasicParsing
  # Check it against the release's list of checksums. 3.1 and older have none (the answer is 404), nor has your own
  # $env:JOEDIT_URL. Any other failure stops here: the download would go unchecked.
  $sums = Join-Path $tmp "SHA256SUMS"
  if (-not $env:JOEDIT_URL) {
    try { Invoke-WebRequest -Uri ($url -replace "joEdit.zip$", "SHA256SUMS") -OutFile $sums -UseBasicParsing } catch {
      if (-not $_.Exception.Response -or [int]$_.Exception.Response.StatusCode -ne 404) {
        throw "Could not get the release's list of checksums ($($_.Exception.Message)): nothing was changed. Try again."
      }
    }
  }
  if (Test-Path $sums) {
    $sum = (Get-FileHash -Algorithm SHA256 (Join-Path $tmp "joEdit.zip")).Hash.ToLower()
    if ((Get-Content $sums) -notcontains "$sum  joEdit.zip") {
      throw "The download is not the released file (its checksum differs): nothing was changed. Try again."
    }
  }
  # The Windows zip holds the files themselves (so Explorer's "Extract All" makes a joEdit folder).
  Expand-Archive -Path (Join-Path $tmp "joEdit.zip") -DestinationPath $stage

  # Check the download before touching anything.
  foreach ($part in "joedit.exe", "packs\joedit_pack.py") {
    if (-not (Test-Path (Join-Path $stage $part))) { throw "The download is not a complete joEdit release: nothing was changed." }
  }

  # Put it in place: each part of the program is swapped whole (renamed, so no old files stay behind). Everything
  # else in the folder (add-ons, installed models, assets, packs, jobs) is left alone.
  $action = if (Test-Path (Join-Path $dir "joedit.exe")) { "Updated" } else { "Installed" }
  foreach ($folder in (Join-Path $old "packs"), (Join-Path $dir "packs"), (Join-Path $dir "libs")) {
    New-Item -ItemType Directory -Force -Path $folder | Out-Null
  }
  foreach ($part in $parts) {
    if (-not (Test-Path (Join-Path $stage $part))) { continue }
    if (Test-Path (Join-Path $dir $part)) { Move-Item (Join-Path $dir $part) (Join-Path $old $part) }
    Move-Item (Join-Path $stage $part) (Join-Path $dir $part)
  }
  $installed = $true
  Write-Host "$action joEdit in $dir"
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
  Remove-Item -Recurse -Force $lock -ErrorAction SilentlyContinue
}

# After the lock is let go (setup takes it for each add-on it installs): what every install needs (the ffmpeg
# add-on), and installed add-ons and packs brought up to this version.
& (Join-Path $dir "joedit.exe") setup
if ($LASTEXITCODE -ne 0) { throw "joEdit is in place, but its setup did not finish: run ``$dir\joedit.exe setup`` again." }
Write-Host "Next: tell your AI agent to read $dir\AGENTS.md, then run ``$dir\joedit.exe doctor``."
