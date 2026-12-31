# Builds rove_lwrtc.lib for Windows x64: Google's libwebrtc M154 (refs/branch-heads/8037, the
# milestone the real Roblox 0.751 client ships) plus shim/rove_lwrtc.cc as ONE complete static
# library, compiled with the checkout's clang-cl, the MSVC STL and the static CRT against
# OpenSSL 3.5 (rtc_build_ssl=false), the Windows twin of build-libwebrtc.sh.
#
# usage (Windows PowerShell, VS 2022 with the C++ workload + Windows SDK 10.0.26100 and its
#        Debugging Tools installed):
#   build-libwebrtc-win.ps1 -Work C:\rove-voice\work -Out C:\rove-voice\out -OpenSsl C:\rove-build\openssl-3.5.0
# Footprint: ~16 GB checkout + ~4 GB build; delete -Work afterwards, keep -Out.
# Native tools run through cmd: Windows PowerShell 5.1 turns their stderr into terminating errors.
param(
  [Parameter(Mandatory)] [string]$Work,
  [Parameter(Mandatory)] [string]$Out,
  [Parameter(Mandatory)] [string]$OpenSsl,
  [int]$Jobs = 6,
  # M154's build/ pins Windows SDK 10.0.28000.0 (its VS 2026 toolchain package). Any installed
  # 10.0.2xxxx SDK compiles libwebrtc; the SDK only supplies headers and import libs here.
  [string]$WinSdk = '10.0.26100.0',
  [string]$Log = "$Work\build.log"
)
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
New-Item -ItemType Directory -Force $Work, $Out | Out-Null
function Step($m) { "== $(Get-Date -Format HH:mm:ss) $m" | Out-File -Append -Encoding utf8 $Log }
function Run($what, $cmdline) {
  Step $what
  cmd /c "$cmdline >> `"$Log`" 2>&1"
  if ($LASTEXITCODE -ne 0) { throw "$what failed ($LASTEXITCODE)" }
}
try {
  $vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
  # Use the installed VS, not Google's internal toolchain package.
  $env:DEPOT_TOOLS_WIN_TOOLCHAIN = '0'
  $env:vs2022_install = $vs
  $env:DEPOT_TOOLS_UPDATE = '0'
  $env:DEPOT_TOOLS_METRICS = '0'
  $env:PATH = "$Work\depot_tools;$env:PATH"
  Set-Location $Work
  if (-not (Test-Path "$Work\depot_tools")) {
    Run 'depot_tools' 'git clone -q --depth=1 https://chromium.googlesource.com/chromium/tools/depot_tools.git'
  }
  New-Item -ItemType Directory -Force "$Work\webrtc" | Out-Null
  Set-Location "$Work\webrtc"
  @'
solutions = [{
  "name": "src",
  "url": "https://webrtc.googlesource.com/src.git@refs/branch-heads/8037",
  "deps_file": "DEPS",
  "managed": False,
  "custom_deps": {},
  "custom_vars": {"checkout_android": False, "checkout_ios": False, "checkout_fuchsia": False},
}]
target_os = ["win"]
'@ | Set-Content -Encoding ascii .gclient
  # A re-run: undo this script's own edits (patches, BUILD.gn, the //rove copy) so sync is clean.
  if (Test-Path "$Work\webrtc\src\.git") {
    Run 'reset tree' "git -C src checkout -- . && git -C src clean -fdq rove && git -C src\build checkout -- ."
  }
  Run 'gclient sync' 'gclient sync --no-history --shallow --nohooks -j 8 -r src@refs/branch-heads/8037'
  Run 'gclient runhooks' 'gclient runhooks'
  Set-Location "$Work\webrtc\src"
  if (-not (Select-String -Quiet 'WebRTC source stamp 2026-08-31T04:07:47' call\version.cc)) { throw 'not the 8037 source stamp' }
  # Rove's shim is built as //rove inside the tree (a copy: Windows symlinks need privileges).
  Remove-Item -Recurse -Force rove -ErrorAction SilentlyContinue
  Copy-Item -Recurse "$here\shim" rove
  $bg = Get-Content -Raw BUILD.gn
  if ($bg -notmatch '//rove:rove_lwrtc') {
    $bg = $bg.Replace('deps = [ ":webrtc" ]', 'deps = [ ":webrtc", "//rove:rove_lwrtc" ]')
    [IO.File]::WriteAllText("$PWD\BUILD.gn", $bg)
  }
  # Source patches only: build-*.patch (no CREL) is an ELF linker matter.
  foreach ($p in Get-ChildItem "$here\patches\0*.patch") {
    cmd /c "git apply --check `"$($p.FullName)`" >nul 2>&1"
    if ($LASTEXITCODE -eq 0) { Run "patch $($p.Name)" "git apply `"$($p.FullName)`"" } else { Step "patch $($p.Name) already applied or not applicable" }
  }
  if ($WinSdk -ne '10.0.28000.0') {
    foreach ($f in 'build\vs_toolchain.py', 'build\toolchain\win\setup_toolchain.py') {
      $t = [IO.File]::ReadAllText("$PWD\$f")
      [IO.File]::WriteAllText("$PWD\$f", $t.Replace("SDK_VERSION = '10.0.28000.0'", "SDK_VERSION = '$WinSdk'"))
    }
    # ...and targets NTDDI_WIN11_BR, which only that SDK defines (older ones then read it as 0
    # and hide most of the API). NTDDI_WIN11_GE is the newest the 10.0.26100 SDK knows.
    $f = 'build\config\win\BUILD.gn'
    $t = [IO.File]::ReadAllText("$PWD\$f")
    [IO.File]::WriteAllText("$PWD\$f", $t.Replace('"NTDDI_VERSION=NTDDI_WIN11_BR"', '"NTDDI_VERSION=NTDDI_WIN11_GE"'))
    Step "Windows SDK pinned to $WinSdk (NTDDI_WIN11_GE)"
  }
  New-Item -ItemType Directory -Force out\rove | Out-Null
  $inc = ("$OpenSsl\include" -replace '\\', '/')
  (Get-Content -Raw "$here\args-win-x64.gn").Replace('@OPENSSL_INCLUDE@', $inc) | Set-Content -Encoding ascii out\rove\args.gn
  Run 'gn gen' 'gn gen out\rove'
  Run 'ninja' "ninja -C out\rove -j $Jobs rove:rove_lwrtc"
  Copy-Item out\rove\obj\rove\rove_lwrtc.lib $Out -Force
  Copy-Item "$here\shim\rove_lwrtc.h" $Out -Force
  $h = (Get-FileHash "$Out\rove_lwrtc.lib" -Algorithm SHA256).Hash.ToLower()
  "$h  rove_lwrtc.lib" | Set-Content -Encoding ascii "$Out\rove_lwrtc.lib.sha256"
  Step "BUILD DONE $Out\rove_lwrtc.lib $h"
} catch {
  Step "BUILD FAILED: $($_.Exception.Message)"
  exit 1
}
