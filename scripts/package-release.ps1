[CmdletBinding()]
param(
    [string]$OutDir = "dist/release",
    [ValidateSet("release", "debug")][string]$Profile = "release",
    [switch]$SkipFrontend,
    [switch]$SkipBuild,
    [switch]$CliOnly,
    [switch]$WithOcct,
    [switch]$WithoutOcct,
    [switch]$WithPython,
    [switch]$WithoutPython,
    [string]$PythonRuntimeDir = "",
    [string]$PythonDepsDir = "",
    [string]$PythonWheelhouse = "",
    [switch]$SkipPythonDeps,
    [switch]$RequirePythonDeps,
    [switch]$NoZip,
    [switch]$DryRun,
    [switch]$WithPdfFonts,
    [switch]$WithoutPdfFonts,
    [string]$PdfFontsDir = ""
)

$ErrorActionPreference = "Stop"
$RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot "..")).Path
$Version = (Get-Content -Raw -LiteralPath (Join-Path $RepoRoot "package.json") | ConvertFrom-Json).version
if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+)*$') {
    throw "Invalid package version: $Version"
}
if ($WithOcct -and $WithoutOcct) {
    throw "Pass only one of -WithOcct or -WithoutOcct."
}
if ($WithPython -and $WithoutPython) {
    throw "Pass only one of -WithPython or -WithoutPython."
}
if ($WithPdfFonts -and $WithoutPdfFonts) {
    throw "Pass only one of -WithPdfFonts or -WithoutPdfFonts."
}
if ($SkipPythonDeps -and $RequirePythonDeps) {
    throw "Pass only one of -SkipPythonDeps or -RequirePythonDeps."
}
# Release bundles include the OCCT bridge and runtime DLLs unless -WithoutOcct is set.
if (-not $WithoutOcct) {
    $WithOcct = $true
}

function Invoke-BuildStep {
    param([string]$Tool, [string[]]$Arguments)

    Write-Host "[BUILD] $Tool $($Arguments -join ' ')"
    & $Tool @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Tool exited with code $LASTEXITCODE."
    }
}

# Windows PowerShell 5.1 can load the PowerShell 7 Utility module when PSModulePath
# lists it first (pnpm and Python do this). That module does not provide Get-FileHash.
function Get-PackageSha256 {
    param([string]$LiteralPath)

    $Algorithm = [System.Security.Cryptography.SHA256]::Create()
    $Stream = [System.IO.File]::Open(
        $LiteralPath,
        [System.IO.FileMode]::Open,
        [System.IO.FileAccess]::Read,
        [System.IO.FileShare]::Read
    )
    try {
        return ([System.BitConverter]::ToString($Algorithm.ComputeHash($Stream))).Replace("-", "").ToLowerInvariant()
    } finally {
        $Stream.Dispose()
        $Algorithm.Dispose()
    }
}

function Copy-FilteredTree {
    param(
        [string]$SourceDir,
        [string]$DestDir,
        [string[]]$ExcludeNames = @("__pycache__", ".DS_Store", "*.pyc", "*.pyo")
    )

    [System.IO.Directory]::CreateDirectory($DestDir) | Out-Null
    foreach ($Item in (Get-ChildItem -LiteralPath $SourceDir -Force)) {
        $Excluded = $false
        foreach ($Pattern in $ExcludeNames) {
            if ($Item.Name -like $Pattern) {
                $Excluded = $true
                break
            }
        }
        if ($Excluded) {
            continue
        }
        $TargetPath = Join-Path $DestDir $Item.Name
        if ($Item.PSIsContainer) {
            Copy-FilteredTree -SourceDir $Item.FullName -DestDir $TargetPath -ExcludeNames $ExcludeNames
        } else {
            Copy-Item -LiteralPath $Item.FullName -Destination $TargetPath -Force
        }
    }
}

function Resolve-CleanEnvPath {
    param([string]$RawPath, [string]$BaseRoot)

    $Cleaned = $RawPath.Trim()
    if ($Cleaned.StartsWith("\\?\UNC\")) {
        $Cleaned = "\\" + $Cleaned.Substring(8)
    } elseif ($Cleaned.StartsWith("\\?\")) {
        $Cleaned = $Cleaned.Substring(4)
    }
    if ([System.IO.Path]::IsPathRooted($Cleaned)) {
        return $Cleaned
    }
    return (Join-Path $BaseRoot $Cleaned)
}

function Resolve-CargoArtifactPath {
    param(
        [string]$BinaryName,
        [string]$DefaultRelative,
        [string]$ProfileName,
        [bool]$UseOcct,
        [string]$BaseRoot
    )

    $Candidates = @()
    if ($env:CARGO_TARGET_DIR -and $env:CARGO_TARGET_DIR.Trim()) {
        $TargetBase = Resolve-CleanEnvPath -RawPath $env:CARGO_TARGET_DIR -BaseRoot $BaseRoot
        if ($UseOcct) {
            $Candidates += (Join-Path (Join-Path (Join-Path $TargetBase "occt-ffi") $ProfileName) $BinaryName)
        }
        $Candidates += (Join-Path (Join-Path $TargetBase $ProfileName) $BinaryName)
    }
    $DefaultPath = Join-Path $BaseRoot $DefaultRelative
    if ($UseOcct) {
        $Candidates += (Join-Path (Join-Path (Join-Path (Join-Path $BaseRoot "target") "occt-ffi") $ProfileName) $BinaryName)
    }
    $Candidates += $DefaultPath
    foreach ($Candidate in $Candidates) {
        if (Test-Path -LiteralPath $Candidate -PathType Leaf) {
            return $Candidate
        }
    }
    return $Candidates[0]
}

function Test-HasPdfDeps {
    param([string]$SiteDir)

    $HasFitz = (Test-Path -LiteralPath (Join-Path $SiteDir "fitz") -PathType Container) -or
               (Test-Path -LiteralPath (Join-Path $SiteDir "fitz.py") -PathType Leaf)
    $HasPil = (Test-Path -LiteralPath (Join-Path $SiteDir "PIL") -PathType Container)
    return ($HasFitz -and $HasPil)
}

function Get-HostPythonCandidates {
    $Candidates = @()
    $Seen = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)

    if ($env:pythonLocation -and $env:pythonLocation.Trim()) {
        $SetupPy = Join-Path $env:pythonLocation.Trim() "python.exe"
        if ((Test-Path -LiteralPath $SetupPy -PathType Leaf) -and $Seen.Add($SetupPy)) {
            $Candidates += $SetupPy
        }
    }

    foreach ($Cmd in @("python", "python3")) {
        $Found = @(Get-Command $Cmd -CommandType Application -All -ErrorAction SilentlyContinue)
        foreach ($Item in $Found) {
            if ($Item.Source -and (Test-Path -LiteralPath $Item.Source -PathType Leaf) -and $Seen.Add($Item.Source)) {
                $Candidates += $Item.Source
            }
        }
    }
    return $Candidates
}

function Get-PdfRequirements {
    param([string]$BaseRoot)

    $Candidates = @(Get-HostPythonCandidates)
    if ($Candidates.Count -eq 0) {
        throw "Python 3.11+ is required to read the [pdf] packaging requirements."
    }
    $OriginalOutputEncoding = [Console]::OutputEncoding
    $StageScript = Join-Path $BaseRoot "scripts/stage-tauri-bundle.py"
    $LastErr = ""
    try {
        [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false
        foreach ($PyExe in $Candidates) {
            $PrevEap = $ErrorActionPreference
            $ErrorActionPreference = "Continue"
            try {
                $RawOut = @(& $PyExe -X utf8 $StageScript --print-pdf-requirements 2>&1)
                $ExitCode = $LASTEXITCODE
            } finally {
                $ErrorActionPreference = $PrevEap
            }
            $StdOut = @($RawOut | Where-Object { $_ -isnot [System.Management.Automation.ErrorRecord] } | ForEach-Object { $_.ToString() } | Where-Object { $_.Trim() -ne "" })
            $StdErr = @($RawOut | Where-Object { $_ -is [System.Management.Automation.ErrorRecord] } | ForEach-Object { $_.ToString() })
            if ($ExitCode -eq 0 -and $StdOut.Count -gt 0) {
                return $StdOut
            }
            $ErrText = ($StdErr -join "`n").Trim()
            if ($ErrText) {
                $LastErr = $ErrText
            }
        }
        if ($LastErr) {
            throw "Failed to read the [pdf] packaging requirements from stage-tauri-bundle.py.`n$LastErr"
        }
        throw "Failed to read the [pdf] packaging requirements from stage-tauri-bundle.py."
    } finally {
        [Console]::OutputEncoding = $OriginalOutputEncoding
    }
}

function Find-HostPipPython {
    foreach ($PyExe in @(Get-HostPythonCandidates)) {
        $PrevEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            $null = & $PyExe -m pip --version 2>&1
            $ExitCode = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $PrevEap
        }
        if ($ExitCode -eq 0) {
            return $PyExe
        }
    }
    throw "No Python interpreter with pip available to stage [pdf] dependencies."
}

$ResolvedPythonDir = $null
$DefaultPythonDir = Join-Path $RepoRoot "runtime/python-standalone/windows-x64"
if (-not $WithoutPython) {
    if ($PythonRuntimeDir) {
        $CandidatePythonDir = $PythonRuntimeDir
        if (-not [System.IO.Path]::IsPathRooted($CandidatePythonDir)) {
            $CandidatePythonDir = Join-Path $RepoRoot $CandidatePythonDir
        }
        if (-not $DryRun -and -not (Test-Path -LiteralPath (Join-Path $CandidatePythonDir "python.exe") -PathType Leaf)) {
            throw "Standalone Python runtime (python.exe) not found under $CandidatePythonDir."
        }
        $ResolvedPythonDir = $CandidatePythonDir
    } elseif (Test-Path -LiteralPath (Join-Path $DefaultPythonDir "python.exe") -PathType Leaf) {
        $ResolvedPythonDir = $DefaultPythonDir
    } elseif ($WithPython -and -not $DryRun) {
        throw "Standalone Python runtime not found under $DefaultPythonDir. Run scripts/fetch-python-standalone.py --platform windows-x64 or pass -PythonRuntimeDir."
    }
}

$ResolvedPdfFontsDir = $null
if (-not $WithoutPdfFonts) {
    $FontPath = if ($PdfFontsDir) {
        Resolve-CleanEnvPath -RawPath $PdfFontsDir -BaseRoot $RepoRoot
    } else {
        Join-Path $RepoRoot "runtime/pdf-fonts"
    }
    $HasFontFiles = (Test-Path -LiteralPath $FontPath -PathType Container) -and
        [bool](Get-ChildItem -LiteralPath $FontPath -Filter "*.ttf" -File | Select-Object -First 1)
    if ($HasFontFiles -or ($DryRun -and ($WithPdfFonts -or $PdfFontsDir))) {
        $ResolvedPdfFontsDir = $FontPath
    } elseif ($WithPdfFonts -or $PdfFontsDir) {
        throw "No valid .ttf PDF font pack found. Run scripts/fetch-pdf-fonts.py or pass -PdfFontsDir."
    }
}

$OutputRoot = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
$BundleName = "ai-native-cad-v$Version-windows-x64"
$BundlePath = Join-Path $OutputRoot $BundleName
$ArchivePath = $null
if (-not $NoZip) {
    $ArchivePath = Join-Path $OutputRoot "$BundleName.zip"
}

$FrontendIndex = "apps/studio-ui/dist/index.html"
$FrontendArgs = @("--filter", "@ai-native-cad/studio-ui", "build")
$CliArgs = @("build", "-p", "cad-cli")
$DesktopArgs = @("build", "--manifest-path", "apps/desktop/src-tauri/Cargo.toml", "--features", "custom-protocol")
if ($Profile -eq "release") {
    $CliArgs += "--release"
    $DesktopArgs += "--release"
}
if ($WithOcct) {
    $CliArgs += @("--features", "occt-ffi")
    $DesktopArgs += @("--features", "occt-ffi")
}

$BinarySources = @("target/$Profile/cad-cli.exe")
if (-not $CliOnly) {
    $BinarySources += "apps/desktop/src-tauri/target/$Profile/ai-native-cad-desktop.exe"
}

if ($DryRun) {
    $Steps = @()
    if (-not $SkipBuild) {
        if (-not $CliOnly -and -not $SkipFrontend) {
            $Steps += "pnpm $($FrontendArgs -join ' ')"
            $Steps += "Verify $FrontendIndex"
        }
        $Steps += "cargo $($CliArgs -join ' ')"
        if (-not $CliOnly) {
            $Steps += "cargo $($DesktopArgs -join ' ')"
        }
    }
    $Steps += "Stage $($BinarySources -join ', ') in $BundlePath"
    if ($WithOcct) {
        $Steps += "Stage available occt_bridge.dll, cpp/occt-prebuilt/Library/bin/*.dll, and cpp/occt-prebuilt/*.dll"
    }
    if ((Test-Path -LiteralPath (Join-Path $RepoRoot "docs/public") -PathType Container) -or (Test-Path -LiteralPath (Join-Path $RepoRoot "docs") -PathType Container)) {
        $Steps += "Stage docs/ into $BundlePath\docs"
    }
    $Steps += "Stage packages/python-sdk/src/aicad into $BundlePath\packages\python-sdk\src\aicad"
    $Steps += "Stage schemas/materials.json into $BundlePath\schemas\materials.json"
    $Steps += "Stage locales/ into $BundlePath\locales"
    if (Test-Path -LiteralPath (Join-Path $RepoRoot "skills/aicad-engineering") -PathType Container) {
        $Steps += "Stage skills/aicad-engineering/ into $BundlePath\skills\aicad-engineering"
    }
    if ((Test-Path -LiteralPath (Join-Path $RepoRoot "LICENSE") -PathType Leaf) -or
        (Test-Path -LiteralPath (Join-Path $RepoRoot "CHANGELOG.md") -PathType Leaf) -or
        (Test-Path -LiteralPath (Join-Path $RepoRoot "THIRD_PARTY_NOTICES.md") -PathType Leaf)) {
        $Steps += "Stage LICENSE, CHANGELOG.md, and THIRD_PARTY_NOTICES.md into $BundlePath"
    }
    if ((Test-Path -LiteralPath (Join-Path $RepoRoot "examples/aicad-projects/01_mounting_plate.aicad") -PathType Container) -or
        (Test-Path -LiteralPath (Join-Path $RepoRoot "examples/mvp-tier1-plates/01_mounting_plate.kcl") -PathType Leaf)) {
        $Steps += "Stage starter examples into $BundlePath\examples"
    }
    if (-not $WithoutPython -and ($WithPython -or $ResolvedPythonDir)) {
        $Steps += "Stage standalone Python runtime into $BundlePath\python"
    }
    if ($ResolvedPdfFontsDir) {
        $Steps += "Stage PDF fonts into $BundlePath\fonts"
    }
    $Steps += "Write start-web-workbench.cmd, README-PORTABLE.txt, BUILD-MANIFEST.json and SHA256SUMS.txt"
    if ($ArchivePath) {
        $Steps += "Compress-Archive -Force to $ArchivePath"
    }
    foreach ($Step in $Steps) {
        Write-Host "[DRY-RUN] $Step"
    }
    [ordered]@{
        version = $Version
        profile = $Profile
        dryRun = $true
        bundle = $BundlePath
        archive = $ArchivePath
        binaries = @($BinarySources | ForEach-Object { Split-Path -Leaf $_ })
        bundledPython = (-not $WithoutPython -and [bool]($WithPython -or $ResolvedPythonDir))
        bundledPdfFonts = [bool]$ResolvedPdfFontsDir
        bundledLocales = (Test-Path -LiteralPath (Join-Path $RepoRoot "locales/manifest.json") -PathType Leaf)
        steps = $Steps
    } | ConvertTo-Json -Depth 4
    return
}

Push-Location -LiteralPath $RepoRoot
try {
    if ($WithOcct -and -not $SkipBuild -and -not $env:OCCT_BRIDGE_LIB_DIR) {
        $BridgeLibCandidates = @(
            "build/occt-bridge/Release",
            "build/occt-bridge/RelWithDebInfo",
            "build/occt-bridge/MinSizeRel",
            "build/occt-bridge/Debug",
            "build/occt-bridge/$Profile",
            "build/occt-bridge",
            "cpp/occt-bridge/build/Release",
            "cpp/occt-bridge/build/RelWithDebInfo",
            "cpp/occt-bridge/build/MinSizeRel",
            "cpp/occt-bridge/build/Debug",
            "cpp/occt-bridge/build/$Profile",
            "cpp/occt-bridge/build"
        )
        foreach ($Directory in $BridgeLibCandidates) {
            if (Test-Path -LiteralPath (Join-Path $Directory "occt_bridge.lib") -PathType Leaf) {
                $env:OCCT_BRIDGE_LIB_DIR = (Resolve-Path -LiteralPath $Directory).Path
                Write-Host "[OCCT] OCCT_BRIDGE_LIB_DIR=$env:OCCT_BRIDGE_LIB_DIR"
                break
            }
        }
        if (-not $env:OCCT_BRIDGE_LIB_DIR) {
            throw "OCCT bridge library not found. Build cpp/occt-bridge or set OCCT_BRIDGE_LIB_DIR."
        }
    }

    if (-not $SkipBuild) {
        if (-not $CliOnly -and -not $SkipFrontend) {
            Invoke-BuildStep -Tool pnpm -Arguments $FrontendArgs
            if (-not (Test-Path -LiteralPath $FrontendIndex -PathType Leaf)) {
                throw "Frontend build did not produce $FrontendIndex."
            }
        }
        Invoke-BuildStep -Tool cargo -Arguments $CliArgs
        if (-not $CliOnly) {
            Invoke-BuildStep -Tool cargo -Arguments $DesktopArgs
        }
    }

    $ResolvedBinarySources = @()
    $ResolvedBinarySources += (Resolve-CargoArtifactPath -BinaryName "cad-cli.exe" -DefaultRelative "target/$Profile/cad-cli.exe" -ProfileName $Profile -UseOcct ([bool]$WithOcct) -BaseRoot $RepoRoot)
    if (-not $CliOnly) {
        $ResolvedBinarySources += (Resolve-CargoArtifactPath -BinaryName "ai-native-cad-desktop.exe" -DefaultRelative "apps/desktop/src-tauri/target/$Profile/ai-native-cad-desktop.exe" -ProfileName $Profile -UseOcct ([bool]$WithOcct) -BaseRoot $RepoRoot)
    }
    $BinarySources = $ResolvedBinarySources

    foreach ($Source in $BinarySources) {
        if (-not (Test-Path -LiteralPath $Source -PathType Leaf)) {
            throw "Missing binary: $Source. Build the selected profile before using -SkipBuild."
        }
    }

    if ($WithOcct) {
        $OcctRuntimeDirs = @()
        if ($env:OCCT_RUNTIME_BIN_DIR -and $env:OCCT_RUNTIME_BIN_DIR.Trim()) {
            $OcctRuntimeDirs += (Resolve-CleanEnvPath -RawPath $env:OCCT_RUNTIME_BIN_DIR -BaseRoot $RepoRoot)
        }
        if ($env:OCCT_ROOT -and $env:OCCT_ROOT.Trim()) {
            $OcctRootResolved = Resolve-CleanEnvPath -RawPath $env:OCCT_ROOT -BaseRoot $RepoRoot
            $OcctRuntimeDirs += @(
                (Join-Path $OcctRootResolved "Library/bin"),
                (Join-Path $OcctRootResolved "bin"),
                $OcctRootResolved
            )
        }
        if ($OcctRuntimeDirs.Count -eq 0) {
            $OcctRuntimeDirs = @("cpp/occt-prebuilt/Library/bin", "cpp/occt-prebuilt")
        }
        $UniqueRuntimeDirs = @()
        $SeenRuntimeDirs = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
        foreach ($DirItem in $OcctRuntimeDirs) {
            if ($SeenRuntimeDirs.Add($DirItem)) {
                $UniqueRuntimeDirs += $DirItem
            }
        }
        $BridgeDirs = @()
        if ($env:OCCT_BRIDGE_LIB_DIR -and $env:OCCT_BRIDGE_LIB_DIR.Trim()) {
            $BridgeDirs += (Resolve-CleanEnvPath -RawPath $env:OCCT_BRIDGE_LIB_DIR -BaseRoot $RepoRoot)
        }
        $BridgeDirs += @(
            "build/occt-bridge/$Profile"
            "build/occt-bridge/Release"
            "build/occt-bridge/RelWithDebInfo"
            "build/occt-bridge/MinSizeRel"
            "build/occt-bridge/Debug"
            "build/occt-bridge"
            "target/$Profile"
            "apps/desktop/src-tauri/target/$Profile"
            "cpp/occt-bridge/build/$Profile"
            "cpp/occt-bridge/build/Release"
            "cpp/occt-bridge/build/RelWithDebInfo"
            "cpp/occt-bridge/build/MinSizeRel"
            "cpp/occt-bridge/build/Debug"
            "cpp/occt-bridge/build"
        ) + $UniqueRuntimeDirs
        $StagedNames = New-Object 'System.Collections.Generic.HashSet[string]' ([System.StringComparer]::OrdinalIgnoreCase)
        foreach ($ExistingSource in $BinarySources) {
            [void]$StagedNames.Add((Split-Path -Leaf $ExistingSource))
        }
        foreach ($Directory in $BridgeDirs) {
            if ($Directory) {
                $Bridge = Join-Path $Directory "occt_bridge.dll"
                if (Test-Path -LiteralPath $Bridge -PathType Leaf) {
                    $BinarySources += $Bridge
                    [void]$StagedNames.Add("occt_bridge.dll")
                    break
                }
            }
        }
        # Conda-forge packages on Windows place OCCT DLLs in Library/bin and transitive DLLs (e.g. zlib.dll) in the prefix root.
        foreach ($RuntimeDir in $UniqueRuntimeDirs) {
            if (Test-Path -LiteralPath $RuntimeDir -PathType Container) {
                $RuntimeDlls = @(Get-ChildItem -LiteralPath $RuntimeDir -Filter "*.dll" -File |
                    Sort-Object -Property Name)
                foreach ($Dll in $RuntimeDlls) {
                    if ($Dll.Name -ieq "occt_bridge.dll") {
                        continue
                    }
                    if ($StagedNames.Add($Dll.Name)) {
                        $BinarySources += $Dll.FullName
                    }
                }
            }
        }
        $BridgeStaged = $false
        foreach ($Source in $BinarySources) {
            if ((Split-Path -Leaf $Source) -eq "occt_bridge.dll") {
                $BridgeStaged = $true
                break
            }
        }
        if (-not $BridgeStaged) {
            throw "occt_bridge.dll was not found. Build the OCCT bridge or set OCCT_BRIDGE_LIB_DIR."
        }
        $RuntimeDllsStaged = @($BinarySources | Where-Object {
            $Name = Split-Path -Leaf $_
            $Name -like "*.dll" -and $Name -ne "occt_bridge.dll"
        })
        if ($RuntimeDllsStaged.Count -lt 1) {
            throw "No OCCT runtime DLLs found under $($UniqueRuntimeDirs -join ', ')."
        }
    }

    [System.IO.Directory]::CreateDirectory($OutputRoot) | Out-Null
    $WorkDir = Join-Path $OutputRoot ".package-$([guid]::NewGuid())"
    $StageDir = Join-Path $WorkDir $BundleName
    [System.IO.Directory]::CreateDirectory($StageDir) | Out-Null
    try {
        $Binaries = @(foreach ($Source in $BinarySources) {
            $Name = Split-Path -Leaf $Source
            $Destination = Join-Path $StageDir $Name
            Copy-Item -LiteralPath $Source -Destination $Destination
            [ordered]@{
                name = $Name
                sizeBytes = (Get-Item -LiteralPath $Destination).Length
                sha256 = Get-PackageSha256 -LiteralPath $Destination
            }
        })

        $AgentCli = Join-Path $RepoRoot "services/cad-agent/src/cad_agent/cli.py"
        if (-not (Test-Path -LiteralPath $AgentCli -PathType Leaf)) {
            throw "cad_agent.cli source not found at $AgentCli"
        }
        $AgentDest = Join-Path $StageDir "services/cad-agent/src/cad_agent"
        New-Item -ItemType Directory -Force -Path $AgentDest | Out-Null
        Copy-Item -Path (Join-Path $RepoRoot "services/cad-agent/src/cad_agent/*") -Destination $AgentDest -Recurse -Force
        Get-ChildItem -LiteralPath $AgentDest -Recurse -Directory -Filter "__pycache__" -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force
        $PyProject = Join-Path $RepoRoot "services/cad-agent/pyproject.toml"
        if (Test-Path -LiteralPath $PyProject -PathType Leaf) {
            Copy-Item -LiteralPath $PyProject -Destination (Join-Path $StageDir "services/cad-agent/pyproject.toml")
        }
        if (-not (Test-Path -LiteralPath (Join-Path $AgentDest "cli.py") -PathType Leaf)) {
            throw "Failed to stage cad_agent.cli into the portable bundle."
        }

        $SdkInit = Join-Path $RepoRoot "packages/python-sdk/src/aicad/__init__.py"
        if (-not (Test-Path -LiteralPath $SdkInit -PathType Leaf)) {
            throw "aicad SDK package not found at $SdkInit"
        }
        $SdkDest = Join-Path $StageDir "packages/python-sdk/src/aicad"
        Copy-FilteredTree -SourceDir (Join-Path $RepoRoot "packages/python-sdk/src/aicad") -DestDir $SdkDest -ExcludeNames @("__pycache__", ".DS_Store", "*.pyc", "*.pyo", ".pytest_cache")
        $SdkPyProject = Join-Path $RepoRoot "packages/python-sdk/pyproject.toml"
        if (Test-Path -LiteralPath $SdkPyProject -PathType Leaf) {
            Copy-Item -LiteralPath $SdkPyProject -Destination (Join-Path $StageDir "packages/python-sdk/pyproject.toml") -Force
        }

        $MaterialsSrc = Join-Path $RepoRoot "schemas/materials.json"
        if (-not (Test-Path -LiteralPath $MaterialsSrc -PathType Leaf)) {
            throw "Materials catalog not found at $MaterialsSrc"
        }
        $SchemasDestDir = Join-Path $StageDir "schemas"
        [System.IO.Directory]::CreateDirectory($SchemasDestDir) | Out-Null
        Copy-Item -LiteralPath $MaterialsSrc -Destination (Join-Path $SchemasDestDir "materials.json") -Force

        $LocalesSrcDir = Join-Path $RepoRoot "locales"
        $LocalesManifestSrc = Join-Path $LocalesSrcDir "manifest.json"
        if (-not (Test-Path -LiteralPath $LocalesManifestSrc -PathType Leaf)) {
            throw "Locales manifest not found at $LocalesManifestSrc"
        }
        $LocalesDestDir = Join-Path $StageDir "locales"
        [System.IO.Directory]::CreateDirectory($LocalesDestDir) | Out-Null
        Copy-Item -LiteralPath $LocalesManifestSrc -Destination (Join-Path $LocalesDestDir "manifest.json") -Force
        $LocalesTerminologySrc = Join-Path $LocalesSrcDir "terminology.json"
        if (Test-Path -LiteralPath $LocalesTerminologySrc -PathType Leaf) {
            Copy-Item -LiteralPath $LocalesTerminologySrc -Destination (Join-Path $LocalesDestDir "terminology.json") -Force
        }
        foreach ($LocaleSubDir in @(Get-ChildItem -LiteralPath $LocalesSrcDir -Directory | Sort-Object -Property Name)) {
            $JsonFiles = @(Get-ChildItem -LiteralPath $LocaleSubDir.FullName -Filter "*.json" -File | Sort-Object -Property Name)
            if ($JsonFiles.Count -gt 0) {
                $TargetLocaleSubDir = Join-Path $LocalesDestDir $LocaleSubDir.Name
                [System.IO.Directory]::CreateDirectory($TargetLocaleSubDir) | Out-Null
                foreach ($JsonFile in $JsonFiles) {
                    Copy-Item -LiteralPath $JsonFile.FullName -Destination (Join-Path $TargetLocaleSubDir $JsonFile.Name) -Force
                }
            }
        }

        $PublicDocsDir = Join-Path $RepoRoot "docs/public"
        $FallbackDocsDir = Join-Path $RepoRoot "docs"
        if (Test-Path -LiteralPath $PublicDocsDir -PathType Container) {
            Copy-FilteredTree -SourceDir $PublicDocsDir -DestDir (Join-Path $StageDir "docs") -ExcludeNames @("internal", "qa", "__pycache__", ".DS_Store", "*.pyc", "*.pyo")
        } elseif (Test-Path -LiteralPath $FallbackDocsDir -PathType Container) {
            Copy-FilteredTree -SourceDir $FallbackDocsDir -DestDir (Join-Path $StageDir "docs") -ExcludeNames @("internal", "qa", "__pycache__", ".DS_Store", "*.pyc", "*.pyo")
        }

        $SkillsDir = Join-Path $RepoRoot "skills/aicad-engineering"
        if (Test-Path -LiteralPath $SkillsDir -PathType Container) {
            Copy-FilteredTree -SourceDir $SkillsDir -DestDir (Join-Path $StageDir "skills/aicad-engineering") -ExcludeNames @("__pycache__", ".DS_Store", "*.pyc", "*.pyo")
        }

        foreach ($LegalName in @("LICENSE", "CHANGELOG.md", "THIRD_PARTY_NOTICES.md")) {
            $LegalSrc = Join-Path $RepoRoot $LegalName
            if (Test-Path -LiteralPath $LegalSrc -PathType Leaf) {
                Copy-Item -LiteralPath $LegalSrc -Destination (Join-Path $StageDir $LegalName) -Force
            }
        }

        foreach ($ExampleRel in @(
            "examples/aicad-projects/01_mounting_plate.aicad",
            "examples/aicad-projects/02_flanged_collar.aicad",
            "examples/aicad-projects/README.md",
            "examples/mvp-tier1-plates/01_mounting_plate.kcl",
            "examples/mvp-tier1-plates/02_circular_flange.kcl"
        )) {
            $ExampleSrc = Join-Path $RepoRoot $ExampleRel
            $ExampleDst = Join-Path $StageDir $ExampleRel
            if (Test-Path -LiteralPath $ExampleSrc -PathType Container) {
                Copy-FilteredTree -SourceDir $ExampleSrc -DestDir $ExampleDst -ExcludeNames @("__pycache__", ".DS_Store", "*.pyc", "*.pyo")
            } elseif (Test-Path -LiteralPath $ExampleSrc -PathType Leaf) {
                [System.IO.Directory]::CreateDirectory((Split-Path -Parent $ExampleDst)) | Out-Null
                Copy-Item -LiteralPath $ExampleSrc -Destination $ExampleDst -Force
            }
        }

        if ($ResolvedPdfFontsDir) {
            $FontPython = $env:CAD_AGENT_PYTHON
            if (-not $FontPython) {
                $FontPython = Get-HostPythonCandidates | Select-Object -First 1
            }
            if (-not $FontPython) {
                $FontPython = (Get-Command py -CommandType Application -ErrorAction SilentlyContinue).Source
            }
            if (-not $FontPython) {
                throw "Python 3.11+ is required to stage PDF fonts."
            }
            & $FontPython -I -X utf8 scripts/fetch-pdf-fonts.py --out-dir $ResolvedPdfFontsDir --stage-to (Join-Path $StageDir "fonts")
            if ($LASTEXITCODE -ne 0) {
                throw "Failed to stage the PDF font pack."
            }
        }

        $ResolvedDepsDir = $null
        if ($PythonDepsDir -and $PythonDepsDir.Trim()) {
            $ResolvedDepsDir = Resolve-CleanEnvPath -RawPath $PythonDepsDir -BaseRoot $RepoRoot
        } elseif ($env:CAD_PYTHON_DEPS_DIR -and $env:CAD_PYTHON_DEPS_DIR.Trim()) {
            $ResolvedDepsDir = Resolve-CleanEnvPath -RawPath $env:CAD_PYTHON_DEPS_DIR -BaseRoot $RepoRoot
        }

        $ResolvedWheelhouse = $null
        if ($PythonWheelhouse -and $PythonWheelhouse.Trim()) {
            $ResolvedWheelhouse = Resolve-CleanEnvPath -RawPath $PythonWheelhouse -BaseRoot $RepoRoot
        } elseif ($env:CAD_PYTHON_WHEELHOUSE -and $env:CAD_PYTHON_WHEELHOUSE.Trim()) {
            $ResolvedWheelhouse = Resolve-CleanEnvPath -RawPath $env:CAD_PYTHON_WHEELHOUSE -BaseRoot $RepoRoot
        } else {
            $DefaultWheelhouse = Join-Path $RepoRoot "runtime/python-wheelhouse"
            if ((Test-Path -LiteralPath $DefaultWheelhouse -PathType Container) -and
                @(Get-ChildItem -LiteralPath $DefaultWheelhouse -Filter "*.whl" -File).Count -gt 0) {
                $ResolvedWheelhouse = $DefaultWheelhouse
            }
        }

        $TargetSiteDir = $null
        $PyVer = "3.12"
        $IsRunnablePython = $false
        if ($ResolvedPythonDir) {
            $PythonDest = Join-Path $StageDir "python"
            Copy-FilteredTree -SourceDir $ResolvedPythonDir -DestDir $PythonDest -ExcludeNames @("__pycache__", ".DS_Store", "*.pyc", "*.pyo", ".pytest_cache")
            $BundledPyExe = Join-Path $PythonDest "python.exe"
            if (-not (Test-Path -LiteralPath $BundledPyExe -PathType Leaf)) {
                throw "Failed to stage python/python.exe into the portable bundle."
            }
            if ((Get-Item -LiteralPath $BundledPyExe).Length -ge 4096) {
                try {
                    $VerOutput = (& $BundledPyExe -c "import sys; print(f'{sys.version_info[0]}.{sys.version_info[1]}')" 2>$null | Out-String).Trim()
                    if ($LASTEXITCODE -eq 0 -and $VerOutput -match '^\d+\.\d+$') {
                        $PyVer = $VerOutput
                        $IsRunnablePython = $true
                    }
                } catch {
                    $IsRunnablePython = $false
                }
            }
            $TargetSiteDir = Join-Path $PythonDest "Lib/site-packages"
            [System.IO.Directory]::CreateDirectory($TargetSiteDir) | Out-Null
            $Utf8NoBom = New-Object System.Text.UTF8Encoding $false
            [System.IO.File]::WriteAllLines(
                (Join-Path $TargetSiteDir "aicad_bundle.pth"),
                [string[]]@("../../../services/cad-agent/src", "../../../packages/python-sdk/src"),
                $Utf8NoBom
            )
        } elseif (-not $SkipPythonDeps -and ($ResolvedDepsDir -or $ResolvedWheelhouse -or $RequirePythonDeps)) {
            $TargetSiteDir = Join-Path $StageDir "python-deps"
        }

        if ($TargetSiteDir -and -not $SkipPythonDeps) {
            if ($ResolvedDepsDir) {
                if (-not (Test-Path -LiteralPath $ResolvedDepsDir -PathType Container)) {
                    throw "Python deps directory not found: $ResolvedDepsDir"
                }
                Copy-FilteredTree -SourceDir $ResolvedDepsDir -DestDir $TargetSiteDir -ExcludeNames @("__pycache__", ".DS_Store", "*.pyc", "*.pyo", ".pytest_cache")
                if (-not (Test-HasPdfDeps -SiteDir $TargetSiteDir)) {
                    throw "Staged Python deps from $ResolvedDepsDir are missing 'fitz' or 'PIL' in $TargetSiteDir."
                }
            } elseif (-not (Test-HasPdfDeps -SiteDir $TargetSiteDir)) {
                if (-not ($ResolvedPythonDir -and -not $IsRunnablePython -and -not $ResolvedWheelhouse -and -not $RequirePythonDeps)) {
                    $PdfReqs = @(Get-PdfRequirements -BaseRoot $RepoRoot)
                    $PipPy = Find-HostPipPython
                    # A requirements file preserves marker quotes through PowerShell 5.1's native argument handling.
                    $RequirementsPath = Join-Path $WorkDir "pdf-requirements.txt"
                    [System.IO.File]::WriteAllLines($RequirementsPath, [string[]]$PdfReqs)
                    $AbiTag = "cp$($PyVer.Replace('.', ''))"
                    [System.IO.Directory]::CreateDirectory($TargetSiteDir) | Out-Null
                    $PipArgs = @(
                        "-m", "pip", "install",
                        "--disable-pip-version-check",
                        "--only-binary", ":all:",
                        "--python-version", $PyVer,
                        "--platform", "win_amd64",
                        "--implementation", "cp",
                        "--abi", $AbiTag,
                        "--upgrade",
                        "--target", $TargetSiteDir
                    )
                    if ($ResolvedWheelhouse) {
                        if (-not (Test-Path -LiteralPath $ResolvedWheelhouse -PathType Container)) {
                            throw "Python wheelhouse directory not found: $ResolvedWheelhouse"
                        }
                        $PipArgs += @("--no-index", "--find-links", $ResolvedWheelhouse)
                    }
                    $PipArgs += @("--requirement", $RequirementsPath)
                    Invoke-BuildStep -Tool $PipPy -Arguments $PipArgs
                    if (-not (Test-HasPdfDeps -SiteDir $TargetSiteDir)) {
                        throw "Python [pdf] dependency installation completed but 'fitz' or 'PIL' is missing in $TargetSiteDir."
                    }
                }
            }
        }

        $PortableReadme = @("AI-Native CAD $Version portable bundle", "")
        if (-not $CliOnly) {
            $PortableReadme += "Open ai-native-cad-desktop.exe to start the desktop workbench."
        }
        $PortableReadme += @(
            "Run cad-cli.exe --help to list CLI commands."
            "Run cad-cli.exe daemon to start the CLI daemon."
            "For the web workbench, run start-web-workbench.cmd from a source checkout."
            "This bundle includes services/cad-agent for the desktop AI assistant. The workbench locates it next to the executable."
            "Documentation is included under docs/ (see docs/zh/getting-started.md and docs/zh/workbench-guide.md)."
            "External AI (MCP) guide and skill templates are under docs/zh/agent-and-mcp-guide.md and skills/aicad-engineering/SKILL.md."
            "Starter examples are under examples/ (if bundled), alongside LICENSE, THIRD_PARTY_NOTICES.md, and CHANGELOG.md."
        )
        if ($ResolvedPythonDir) {
            $PortableReadme += "A standalone Python 3.12 runtime is bundled under python/ (python/python.exe)."
        }
        $PortableReadme += "Localization catalogs are bundled under locales/."
        if ($ResolvedPdfFontsDir) {
            $PortableReadme += "Static PDF fonts and OFL-1.1 license notices are bundled under fonts/."
        }
        $PortableReadme += "Use SHA256SUMS.txt to verify the packaged binaries."
        $Launcher = @'
@echo off
if exist "apps\studio-ui\dev-server.mjs" (
    node apps/studio-ui/dev-server.mjs
    exit /b
)
echo From the AI-Native CAD source checkout, install dependencies with pnpm install.
echo Build the frontend with pnpm build, then run node apps/studio-ui/dev-server.mjs.
pause
'@
        $Manifest = [ordered]@{
            version = $Version
            profile = $Profile
            timestamp = [DateTime]::UtcNow.ToString("o")
            bundledPdfFonts = [bool]$ResolvedPdfFontsDir
            bundledLocales = $true
            binaries = $Binaries
        } | ConvertTo-Json -Depth 4
        [System.IO.File]::WriteAllText((Join-Path $StageDir "start-web-workbench.cmd"), ($Launcher -replace '\r?\n', "`r`n") + "`r`n")
        [System.IO.File]::WriteAllLines((Join-Path $StageDir "README-PORTABLE.txt"), [string[]]$PortableReadme)
        [System.IO.File]::WriteAllText((Join-Path $StageDir "BUILD-MANIFEST.json"), $Manifest + "`n")
        $Checksums = @($Binaries | ForEach-Object { "$($_.sha256)  $($_.name)" })
        foreach ($SubDir in @("fonts", "locales")) {
            $SubRoot = Join-Path $StageDir $SubDir
            if (Test-Path -LiteralPath $SubRoot -PathType Container) {
                $SubFiles = @(Get-ChildItem -LiteralPath $SubRoot -Recurse -File | ForEach-Object {
                    $RelPath = $_.FullName.Substring($StageDir.Length).TrimStart('\', '/').Replace('\', '/')
                    [PSCustomObject]@{ FullName = $_.FullName; RelPath = $RelPath }
                } | Sort-Object -Property RelPath)
                foreach ($SubFile in $SubFiles) {
                    $SubHash = Get-PackageSha256 -LiteralPath $SubFile.FullName
                    $Checksums += "$SubHash  $($SubFile.RelPath)"
                }
            }
        }
        [System.IO.File]::WriteAllLines((Join-Path $StageDir "SHA256SUMS.txt"), [string[]]$Checksums)

        if ($ArchivePath) {
            if (Test-Path -LiteralPath $ArchivePath) {
                $ExistingArchive = Get-Item -LiteralPath $ArchivePath -Force
                if ($ExistingArchive.PSIsContainer -or
                    ($ExistingArchive.Attributes -band [System.IO.FileAttributes]::ReparsePoint)) {
                    throw "Cannot replace archive at $ArchivePath."
                }
            }
            $StagedArchive = Join-Path $WorkDir "$BundleName.zip"
            Compress-Archive -LiteralPath $StageDir -DestinationPath $StagedArchive -Force
        }

        $PreviousBundle = Join-Path $WorkDir "previous-bundle"
        if (Test-Path -LiteralPath $BundlePath) {
            $Existing = Get-Item -LiteralPath $BundlePath -Force
            if ($Existing.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
                throw "Cannot replace a bundle at a reparse point: $BundlePath"
            }
            [System.IO.Directory]::Move($BundlePath, $PreviousBundle)
        }
        $PublishedBundle = $false
        try {
            [System.IO.Directory]::Move($StageDir, $BundlePath)
            $PublishedBundle = $true
            if ($ArchivePath) {
                Move-Item -LiteralPath $StagedArchive -Destination $ArchivePath -Force
            }
        } catch {
            if ($PublishedBundle) {
                [System.IO.Directory]::Move($BundlePath, $StageDir)
            }
            if (Test-Path -LiteralPath $PreviousBundle -PathType Container) {
                [System.IO.Directory]::Move($PreviousBundle, $BundlePath)
            }
            throw
        }
    } finally {
        # The cleanup target is the unique, direct child created under the selected output directory.
        if ([System.IO.Directory]::GetParent($WorkDir).FullName.TrimEnd('\', '/') -eq $OutputRoot.TrimEnd('\', '/') -and
            (Split-Path -Leaf $WorkDir) -match '^\.package-[0-9a-f-]{36}$') {
            Remove-Item -LiteralPath $WorkDir -Recurse -Force
        }
    }

    Write-Host "Bundle: $BundlePath"
    if ($ArchivePath) {
        Write-Host "Archive: $ArchivePath"
    }
} finally {
    Pop-Location
}
