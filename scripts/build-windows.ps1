$ErrorActionPreference = 'Stop'

function Invoke-BuildTool {
    param([string]$Tool, [string[]]$Arguments)

    & $Tool @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Tool exited with code $LASTEXITCODE."
    }
}

function Find-CMake {
    $Command = Get-Command cmake.exe -CommandType Application -ErrorAction SilentlyContinue
    if ($Command) {
        return $Command.Source
    }

    $VsWhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (Test-Path -LiteralPath $VsWhere -PathType Leaf) {
        $Candidates = @(& $VsWhere -products '*' -sort -find 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe')
        if ($LASTEXITCODE -eq 0 -and $Candidates.Count -gt 0) {
            return $Candidates[0]
        }
    }
    throw 'CMake not found. Install CMake or the C++ CMake tools for Windows component in Visual Studio Installer.'
}

Push-Location -LiteralPath (Join-Path $PSScriptRoot '..')
try {
    $CMake = Find-CMake
    Write-Host '[1/3] Preparing OCCT and compiling the native bridge...'
    Invoke-BuildTool -Tool (Join-Path $PSHOME 'powershell.exe') -Arguments @(
        '-NoProfile', '-File', (Join-Path $PSScriptRoot 'fetch-occt-prebuilt.ps1')
    )
    $BridgeBuild = 'build/occt-bridge-windows-x64'
    Invoke-BuildTool -Tool $CMake -Arguments @(
        '-S', 'cpp/occt-bridge', '-B', $BridgeBuild, '-A', 'x64',
        '-DOCCT_BRIDGE_WITH_OCCT=ON', '-DOCCT_BRIDGE_SYNC_RUNTIME=OFF', '-DBUILD_TESTING=OFF'
    )
    Invoke-BuildTool -Tool $CMake -Arguments @('--build', $BridgeBuild, '--config', 'Release')
    $env:OCCT_BRIDGE_LIB_DIR = (Resolve-Path -LiteralPath "$BridgeBuild/Release").Path

    Write-Host '[2/3] Installing locked frontend dependencies...'
    Invoke-BuildTool -Tool pnpm -Arguments @('install', '--frozen-lockfile')

    Write-Host '[3/3] Building and packaging the OCCT desktop app and CLI...'
    & (Join-Path $PSScriptRoot 'package-release.ps1') -WithOcct -OutDir 'dist/build'
} finally {
    Pop-Location
}
