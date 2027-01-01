param(
    [switch]$Zip,
    [switch]$Installer,
    [switch]$Offline,
    [string]$Version = ""
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$Root = Split-Path -Parent $PSScriptRoot
$Cargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
if (-not (Test-Path $Cargo)) { $Cargo = "cargo" }

# Auto-detect MSVC & Windows SDK via vswhere or fallback paths if link.exe is not on PATH
if (-not (Get-Command link.exe -ErrorAction SilentlyContinue)) {
    $MsvcRoots = @()
    $VsWhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $VsWhere) {
        try {
            $FoundInst = & $VsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
            if ($FoundInst) { $MsvcRoots += (Join-Path $FoundInst "VC\Tools\MSVC") }
        } catch {}
    }
    $MsvcRoots += @(
        "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC",
        "C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Tools\MSVC",
        "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Tools\MSVC"
    )
    $Msvc = $MsvcRoots | Where-Object { Test-Path $_ } | ForEach-Object {
        Get-ChildItem $_ -Directory | Sort-Object Name -Descending
    } | Where-Object { Test-Path (Join-Path $_.FullName "bin\Hostx64\x64\link.exe") } | Select-Object -First 1 -ExpandProperty FullName

    $KitBase = "C:\Program Files (x86)\Windows Kits\10"
    $KitVer = if (Test-Path (Join-Path $KitBase "bin")) {
        Get-ChildItem (Join-Path $KitBase "bin") -Directory | Sort-Object Name -Descending |
            Where-Object { Test-Path (Join-Path $_.FullName "x64\rc.exe") } |
            Select-Object -First 1 -ExpandProperty Name
    }
    if ($Msvc -and $KitVer) {
        $env:PATH = "$env:USERPROFILE\.cargo\bin;$Msvc\bin\Hostx64\x64;$KitBase\bin\$KitVer\x64;$env:PATH"
        $env:LIB = "$Msvc\lib\x64;$KitBase\Lib\$KitVer\um\x64;$KitBase\Lib\$KitVer\ucrt\x64"
        $env:INCLUDE = "$Msvc\include;$KitBase\Include\$KitVer\ucrt;$KitBase\Include\$KitVer\um;$KitBase\Include\$KitVer\shared"
    }
}

Write-Host "[1/3] Building SimplePlayer (release)..."
$CargoArgs = @("build", "--release", "--manifest-path", (Join-Path $Root "Cargo.toml"))
if ($Offline) { $CargoArgs += "--offline" }
& $Cargo @CargoArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$PortableDir = Join-Path $Root "dist\portable"
New-Item -ItemType Directory -Force -Path $PortableDir | Out-Null

Copy-Item (Join-Path $Root "target\release\simpleplayer.exe") (Join-Path $PortableDir "simpleplayer.exe") -Force
$LibMpv = Join-Path $Root "vendor\mpv-dev\libmpv-2.dll"
if (-not (Test-Path $LibMpv)) {
    throw "libmpv-2.dll not found at $LibMpv"
}
Copy-Item $LibMpv (Join-Path $PortableDir "libmpv-2.dll") -Force
Copy-Item (Join-Path $Root "LICENSE") (Join-Path $PortableDir "LICENSE") -Force
Copy-Item (Join-Path $Root "THIRD_PARTY_LICENSES.txt") (Join-Path $PortableDir "THIRD_PARTY_LICENSES.txt") -Force
$LicensesSrc = Join-Path $Root "licenses"
if (Test-Path $LicensesSrc) {
    $LicensesDst = Join-Path $PortableDir "licenses"
    New-Item -ItemType Directory -Force -Path $LicensesDst | Out-Null
    Copy-Item (Join-Path $LicensesSrc "*") $LicensesDst -Force
}
# Create explicit `portable` marker so Portable ZIP always stores config.json beside the executable.
$PortableMarker = Join-Path $PortableDir "portable"
if (-not (Test-Path $PortableMarker)) {
    New-Item -ItemType File -Path $PortableMarker -Force | Out-Null
}

Write-Host "[2/3] Portable build ready: $PortableDir"

if ($Zip) {
    $ZipPath = Join-Path $Root "dist\SimplePlayer-Portable-x64.zip"
    if (Test-Path $ZipPath) { Remove-Item $ZipPath -Force }
    $ZipItems = @(
        (Join-Path $PortableDir "simpleplayer.exe"),
        (Join-Path $PortableDir "libmpv-2.dll"),
        (Join-Path $PortableDir "portable"),
        (Join-Path $PortableDir "LICENSE"),
        (Join-Path $PortableDir "THIRD_PARTY_LICENSES.txt")
    )
    $LicDir = Join-Path $PortableDir "licenses"
    if (Test-Path $LicDir) { $ZipItems += $LicDir }
    Compress-Archive -Path $ZipItems -DestinationPath $ZipPath
    Write-Host "      Created portable archive: $ZipPath"
}

if ($Installer) {
    $Iscc = Get-Command iscc -ErrorAction SilentlyContinue
    if (-not $Iscc) {
        $Candidates = @(
            "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
            "${env:ProgramFiles}\Inno Setup 6\ISCC.exe"
        )
        $IsccPath = $Candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    } else {
        $IsccPath = $Iscc.Source
    }
    if (-not $IsccPath) {
        throw "Inno Setup (ISCC.exe) が見つかりませんでした。Inno Setup 6 をインストール後、installer\SimplePlayer.iss をコンパイルしてください。"
    }
    Write-Host "[3/3] Compiling Inno Setup installer..."
    $IsccArgs = @()
    if (-not [string]::IsNullOrWhiteSpace($Version)) {
        $IsccArgs += "/DMyAppVersion=$Version"
    }
    $IsccArgs += (Join-Path $Root "installer\SimplePlayer.iss")
    & $IsccPath @IsccArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    Write-Host "      Installer ready in dist\installer"
}
