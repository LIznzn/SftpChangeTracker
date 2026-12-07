param(
    [switch]$SkipTests
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

$target = "x86_64-pc-windows-msvc"
$projectRoot = Split-Path -Parent $PSScriptRoot
$distRoot = Join-Path $projectRoot "dist"
$packageRoot = Join-Path $distRoot "SftpChangeTracker-x64"
$exePath = Join-Path $projectRoot "target\$target\release\sftp-change-tracker.exe"
$zipPath = Join-Path $distRoot "SftpChangeTracker-x64.zip"
$checksumPath = "$zipPath.sha256"

function Find-DumpBin {
    $command = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
    if ($command) {
        return $command.Source
    }

    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) {
        $installationPath = & $vswhere -latest -products * `
            -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
            -property installationPath
        if ($installationPath) {
            $candidate = Get-ChildItem `
                (Join-Path $installationPath "VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe") `
                -ErrorAction SilentlyContinue |
                Sort-Object FullName -Descending |
                Select-Object -First 1
            if ($candidate) {
                return $candidate.FullName
            }
        }
    }

    throw "dumpbin.exe was not found; static-runtime verification cannot be performed."
}

Push-Location $projectRoot
try {
    if (-not $SkipTests) {
        cargo test --locked --lib
        if ($LASTEXITCODE -ne 0) {
            throw "Tests failed."
        }
    }

    cargo build --locked --release --target $target
    if ($LASTEXITCODE -ne 0) {
        throw "Release build failed."
    }
    if (-not (Test-Path $exePath)) {
        throw "Release executable was not produced: $exePath"
    }

    $dumpbin = Find-DumpBin
    Write-Host "Executable dependencies:"
    $dependencies = (& $dumpbin /dependents $exePath | Out-String)
    if ($LASTEXITCODE -ne 0) {
        throw "dumpbin.exe failed while inspecting the executable."
    }
    Write-Host $dependencies

    $dynamicCrtPattern = '(?im)^\s*(?:vcruntime[^\s]*|msvcp[^\s]*|ucrtbase|api-ms-win-crt-[^\s]*)\.dll\s*$'
    if ($dependencies -match $dynamicCrtPattern) {
        throw "The executable depends on a dynamic Visual C++/UCRT runtime; static CRT packaging failed."
    }
    Write-Host "Static CRT verification passed."

    if (Test-Path $packageRoot) {
        Remove-Item -Recurse -Force $packageRoot
    }
    New-Item -ItemType Directory -Force $packageRoot | Out-Null
    New-Item -ItemType Directory -Force (Join-Path $packageRoot "data") | Out-Null
    Copy-Item $exePath (Join-Path $packageRoot "SftpChangeTracker.exe")
    Copy-Item (Join-Path $projectRoot "README.md") $packageRoot
    Copy-Item (Join-Path $projectRoot "LICENSE") $packageRoot

    if (Test-Path $zipPath) {
        Remove-Item -Force $zipPath
    }
    if (Test-Path $checksumPath) {
        Remove-Item -Force $checksumPath
    }
    Compress-Archive -Path (Join-Path $packageRoot "*") -DestinationPath $zipPath
    $hash = (Get-FileHash $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -Path $checksumPath -Value "$hash  SftpChangeTracker-x64.zip" -Encoding ascii
    Write-Host "Created $zipPath"
    Write-Host "Created $checksumPath"
}
finally {
    Pop-Location
}

