# Rove for Windows, in one line:
#
#   irm https://rove.wtf/install.ps1 | iex
#
# Downloads the newest Rove release from GitHub (github.com/alexkkork/rove),
# checks it against the release's SHA256SUMS.txt, installs it for this Windows
# user (no administrator needed) and opens it. A file PowerShell downloads isn't
# marked as coming from the internet, so Windows doesn't show "Windows protected
# your PC" for it; Windows Defender still scans it as usual.
#
# Runs in Windows PowerShell 5.1 (built into Windows 10 and 11) and PowerShell 7.
# Set ROVE_TAG to install one particular release, for example rove-2026.12.22.
# Never `exit`: through `irm | iex` that would close the user's window.

& {
    $ErrorActionPreference = 'Stop'
    # Invoke-WebRequest downloads many times faster without its progress bar.
    $ProgressPreference = 'SilentlyContinue'
    $repo = 'alexkkork/rove'
    $setupName = 'Rove-Windows-x64-setup.exe'
    $manual = "https://github.com/$repo/releases/latest"

    function Say([string]$text) { Write-Host "  $text" }
    function Fail([string]$text) {
        Write-Host ''
        Write-Host "  Rove wasn't installed: $text" -ForegroundColor Red
        Write-Host "  You can download it yourself: $manual"
        Write-Host ''
    }

    Write-Host ''
    Write-Host '  Rove installer' -ForegroundColor Cyan
    Write-Host ''

    if (-not [Environment]::Is64BitOperatingSystem) {
        Fail 'Rove needs 64-bit Windows.'
        return
    }
    # An update can't replace files that are in use.
    # The app runs as rove-desktop.exe; its clients as rove-session-worker.exe.
    if (Get-Process -Name 'rove-desktop', 'rove-session-worker' -ErrorAction SilentlyContinue) {
        Fail 'Rove or one of its clients is running. Close Rove, then run this line again.'
        return
    }

    # Windows PowerShell 5.1 on older Windows 10 may not offer TLS 1.2 by default.
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    } catch { }

    $dir = Join-Path ([IO.Path]::GetTempPath()) ('rove-install-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
    try {
        $headers = @{ 'User-Agent' = 'rove-install'; 'Accept' = 'application/vnd.github+json' }
        $api = "https://api.github.com/repos/$repo/releases/latest"
        if ($env:ROVE_TAG) { $api = "https://api.github.com/repos/$repo/releases/tags/$($env:ROVE_TAG)" }
        Say 'Finding the newest version...'
        $release = $null
        try { $release = Invoke-RestMethod -Uri $api -Headers $headers -UseBasicParsing } catch { }
        if ($release) {
            $name = "Rove $($release.tag_name)"
            $setup = $release.assets | Where-Object { $_.name -eq $setupName } | Select-Object -First 1
            $sums = $release.assets | Where-Object { $_.name -eq 'SHA256SUMS.txt' } | Select-Object -First 1
            if (-not $setup -or -not $sums) {
                Fail "$name has no Windows installer."
                return
            }
            $setupUrl = $setup.browser_download_url
            $sumsUrl = $sums.browser_download_url
            $size = " ($([Math]::Round($setup.size / 1MB)) MB)"
        } else {
            # GitHub's API answers 60 requests an hour per address (a school or an
            # office shares one); the release's download links work without it.
            $name = 'Rove'
            $base = "https://github.com/$repo/releases/latest/download"
            if ($env:ROVE_TAG) { $base = "https://github.com/$repo/releases/download/$($env:ROVE_TAG)"; $name = "Rove $($env:ROVE_TAG)" }
            $setupUrl = "$base/$setupName"
            $sumsUrl = "$base/SHA256SUMS.txt"
            $size = ''
        }

        New-Item -ItemType Directory -Path $dir -Force | Out-Null
        $exe = Join-Path $dir $setupName
        $sumsFile = Join-Path $dir 'SHA256SUMS.txt'
        Say "Downloading $name$size..."
        try {
            Invoke-WebRequest -Uri $setupUrl -OutFile $exe -UseBasicParsing -Headers @{ 'User-Agent' = 'rove-install' }
            Invoke-WebRequest -Uri $sumsUrl -OutFile $sumsFile -UseBasicParsing -Headers @{ 'User-Agent' = 'rove-install' }
        } catch {
            Fail "the download from GitHub failed ($($_.Exception.Message.TrimEnd('.'))). Check your internet connection and try again."
            return
        }

        # SHA256SUMS.txt lines read "<sha256>  <file name>".
        $expected = $null
        foreach ($line in Get-Content -Path $sumsFile) {
            $parts = $line.Trim() -split '\s+', 2
            if ($parts.Count -eq 2 -and $parts[1].TrimStart('*') -eq $setupName) { $expected = $parts[0].ToLowerInvariant() }
        }
        $actual = (Get-FileHash -Path $exe -Algorithm SHA256).Hash.ToLowerInvariant()
        if (-not $expected -or $actual -ne $expected) {
            Fail "the download doesn't match the release's checksum, so it wasn't opened. Try again in a minute."
            return
        }
        Say 'Download checked.'

        Say 'Installing...'
        $installer = Start-Process -FilePath $exe -ArgumentList '/S' -Wait -PassThru
        if ($installer.ExitCode -ne 0) {
            Fail "the installer stopped with code $($installer.ExitCode)."
            return
        }

        $app = Get-ChildItem -Path "$env:LOCALAPPDATA\Rove", "$env:LOCALAPPDATA\Programs\Rove", "$env:ProgramFiles\Rove" -Filter '*.exe' -Recurse -ErrorAction SilentlyContinue |
            Where-Object { $_.Name -notmatch 'session-worker|uninstall' } | Select-Object -First 1
        if (-not $app) {
            Fail "the installer finished but Rove wasn't found. Look for Rove in the Start menu."
            return
        }

        Write-Host ''
        Write-Host "  $name is installed. Opening it now." -ForegroundColor Green
        Write-Host '  Next time, open Rove from the Start menu.'
        Write-Host ''
        Start-Process -FilePath $app.FullName
    } catch {
        Fail $_.Exception.Message
    } finally {
        Remove-Item -Path $dir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
