#requires -Version 5.1
<#
.SYNOPSIS
    Builds the three standalone Luma Overlay setup executables in dist\:
    INSTALL.exe, UPDATE.exe and UNINSTALL.exe (+ SHA256SUMS.txt, licenses).

.DESCRIPTION
    Pipeline (order matters because of embedded payloads):
      1. luma-overlay.exe (release)              -> payload app binary
      2. uninstall_app.exe                       -> payload UNINSTALL.exe (signed first when signing)
      3. payload_builder                         -> setup-tools\payload\payload.lpk (regenerated every run)
      4. update_app.exe (embeds payload.lpk)     -> signed -> setup-tools\payload\UPDATE.exe
      5. install_app.exe (embeds payload + UPDATE.exe) -> signed -> dist\INSTALL.exe
      6. copy exes, enforce dist allowlist, write SHA256SUMS.txt, optional signed latest.json

    The setup tools are compiled with the static MSVC CRT
    (target-feature=+crt-static) so the EXEs have no VC++ redistributable
    dependency. All Cargo invocations use --locked.

    Build modes:
      * Default (development/test): enables the `test-hooks` Cargo feature
        (`--sandbox`, `--result`) and does NOT sign. Acceptable for local test
        builds only - never for publishing.
      * -Release: builds WITHOUT `test-hooks`, requires Authenticode signing
        (-SignThumbprint or -RequireSigning), requires the embedded update
        verification key (LUMA_UPDATE_PUBLIC_KEY_HEX or -UpdatePublicKeyHex)
        and the pinned signer thumbprint (LUMA_EXPECTED_SIGNER_SHA1). Fails
        closed if anything is missing. Used by .github/workflows/release.yml.

.PARAMETER SignThumbprint
    SHA-1 thumbprint of an Authenticode certificate already imported into the
    CurrentUser\My certificate store (the release workflow imports the PFX
    there so the password never appears on a command line).
#>
param(
    [switch]$SkipAppBuild,
    [switch]$DynamicCrt,
    [string]$Version = "1.2.1",
    [switch]$Release,
    [string]$SignThumbprint = "",
    [switch]$RequireSigning,
    [string]$UpdatePublicKeyHex = "",
    [string]$SigningKeyHex = "",
    [switch]$NoTestHooks
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$dist = Join-Path $root "dist"
$payloadDir = Join-Path $root "setup-tools\payload"
$targetRelease = Join-Path $root "target\release"
$nested = Join-Path $root "target\nested"
New-Item -ItemType Directory -Force -Path $dist, $payloadDir | Out-Null

function Invoke-Checked {
    param([string]$Label, [scriptblock]$Command)
    Write-Host "==> $Label"
    & $Command
    if ($LASTEXITCODE -ne 0) {
        throw "$Label failed with exit code $LASTEXITCODE"
    }
}

function Get-Sha256([string]$Path) {
    return (Get-FileHash -Algorithm SHA256 -LiteralPath $Path).Hash.ToLowerInvariant()
}

function Get-PeBits([string]$Path) {
    # 0x8664 = x64, 0x14c = x86
    $fs = [System.IO.File]::OpenRead($Path)
    try {
        $br = New-Object System.IO.BinaryReader($fs)
        $fs.Seek(0x3C, [System.IO.SeekOrigin]::Begin) | Out-Null
        $peOffset = $br.ReadInt32()
        $fs.Seek($peOffset + 4, [System.IO.SeekOrigin]::Begin) | Out-Null
        $machine = $br.ReadUInt16()
        return $machine
    } finally {
        $fs.Dispose()
    }
}

function Test-BinaryContainsAscii([string]$Path, [string]$Needle) {
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    $needleBytes = [System.Text.Encoding]::ASCII.GetBytes($Needle)
    $limit = $bytes.Length - $needleBytes.Length
    if ($limit -lt 0) { return $false }
    # Search only outside the embedded .lpk payload: the package itself holds
    # the app binary, so inspect the first 2 MB headers/imports instead.
    $searchLimit = [Math]::Min($limit, 2 * 1024 * 1024)
    for ($i = 0; $i -le $searchLimit; $i++) {
        $ok = $true
        for ($j = 0; $j -lt $needleBytes.Length; $j++) {
            if ($bytes[$i + $j] -ne $needleBytes[$j]) { $ok = $false; break }
        }
        if ($ok) { return $true }
    }
    return $false
}

function Find-SignTool {
    $candidates = @()
    if (${env:ProgramFiles(x86)}) {
        $kits = Join-Path ${env:ProgramFiles(x86)} "Windows Kits\10\bin"
        if (Test-Path -LiteralPath $kits) {
            $candidates += Get-ChildItem -LiteralPath $kits -Directory |
                Sort-Object Name -Descending |
                ForEach-Object { Join-Path $_.FullName "x64\signtool.exe" }
        }
    }
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c) { return $c }
    }
    $cmd = Get-Command signtool.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    throw "signtool.exe not found (Windows SDK is required for signing)"
}

function Invoke-Sign([string]$Label, [string]$Path) {
    if (-not $script:EffectiveSignThumbprint) { return }
    Write-Host "==> Signing $Label ($([System.IO.Path]::GetFileName($Path)))"
    if (-not (Test-Path -LiteralPath $Path)) { throw "Cannot sign missing file: $Path" }
    $signtool = script:SignToolPath
    # No password on the command line: the certificate is referenced from the
    # CurrentUser\My store by thumbprint (imported by the release workflow).
    & $signtool sign /sha1 $script:EffectiveSignThumbprint /fd SHA256 /tr "https://timestamp.digicert.com" /td SHA256 $Path
    if ($LASTEXITCODE -ne 0) { throw "signtool failed for $Label ($LASTEXITCODE)" }
    $sig = Get-AuthenticodeSignature -LiteralPath $Path
    if ($sig.Status -ne "Valid") { throw "Authenticode signature not valid for $Label`: $($sig.Status)" }
    $leaf = $sig.SignerCertificate
    if (-not $leaf) { throw "No signer certificate on $Label" }
    if ($leaf.Thumbprint.ToUpperInvariant() -ne $script:EffectiveSignThumbprint.ToUpperInvariant()) {
        throw "Unexpected signer certificate on $Label`: $($leaf.Thumbprint)"
    }
}

Push-Location $root
$oldUpdateKey = $env:LUMA_UPDATE_PUBLIC_KEY_HEX
$oldSigner = $env:LUMA_EXPECTED_SIGNER_SHA1
$oldRequireVi = $env:LUMA_REQUIRE_VERSIONINFO
try {
    # ---- Validate build mode up front (fail closed) ------------------------
    $featureArgs = @()
    if ($Release) {
        # Release builds never enable test hooks.
    } elseif (-not $NoTestHooks) {
        $featureArgs = @("--features", "test-hooks")
    }

    $script:EffectiveSignThumbprint = $SignThumbprint
    if ($RequireSigning -and -not $SignThumbprint) {
        throw "Signing is required but -SignThumbprint was not provided (import the PFX certificate and pass its SHA-1 thumbprint)."
    }
    if ($SignThumbprint) { $script:SignToolPath = Find-SignTool }

    if (-not $UpdatePublicKeyHex) { $UpdatePublicKeyHex = $env:LUMA_UPDATE_PUBLIC_KEY_HEX }
    if (-not $UpdatePublicKeyHex) {
        if ($Release) {
            throw "LUMA_UPDATE_PUBLIC_KEY_HEX (or -UpdatePublicKeyHex) is required for release builds: embed the production Ed25519 update verification key."
        }
        # Development default: the public half of scripts/test-update-signing-key.json.
        $UpdatePublicKeyHex = "79321d41525bacb7390ae4b943d9999612870a12c3033a47e85f56bd118af511"
    }
    if ($UpdatePublicKeyHex -notmatch '^[0-9a-fA-F]{64}$') { throw "Update public key must be 64 hex characters" }
    if ($Release -and -not $env:LUMA_EXPECTED_SIGNER_SHA1) {
        throw "LUMA_EXPECTED_SIGNER_SHA1 is required for release builds: embed the expected Authenticode signer thumbprint."
    }
    if (-not $SigningKeyHex) { $SigningKeyHex = $env:LUMA_UPDATE_SIGNING_KEY }
    if ($Release -and -not $SigningKeyHex) {
        throw "LUMA_UPDATE_SIGNING_KEY (Ed25519 seed hex) is required for release builds to sign latest.json."
    }
    if ($Release -and -not $SignThumbprint) {
        throw "Release builds require Authenticode signing (-SignThumbprint)."
    }

    # Child compile-time configuration for setup-tools.
    $env:LUMA_UPDATE_PUBLIC_KEY_HEX = $UpdatePublicKeyHex
    if ($SignThumbprint) { $env:LUMA_EXPECTED_SIGNER_SHA1 = $SignThumbprint }
    if ($Release) { $env:LUMA_REQUIRE_VERSIONINFO = "1" }

    $overlayExe = Join-Path $targetRelease "luma-overlay.exe"
    if (-not $SkipAppBuild) {
        Invoke-Checked "Build Luma Overlay application (release)" {
            cargo build --release --locked -p luma-overlay --bin luma-overlay
        }
    } elseif (-not (Test-Path -LiteralPath $overlayExe)) {
        throw "target\release\luma-overlay.exe not found; run without -SkipAppBuild"
    }
    $appShaBefore = Get-Sha256 $overlayExe
    Write-Host "    app: $overlayExe ($((Get-Item $overlayExe).Length) bytes, SHA-256 $appShaBefore)"

    # Setup tools are built with static CRT for standalone distribution.
    $oldRustFlags = $env:RUSTFLAGS
    $oldCargoTargetDir = $env:CARGO_TARGET_DIR
    try {
        if ($DynamicCrt) {
            $env:RUSTFLAGS = ""
            $env:CARGO_TARGET_DIR = ""
            $setupTarget = $targetRelease
        } else {
            $env:RUSTFLAGS = "-C target-feature=+crt-static"
            $env:CARGO_TARGET_DIR = $nested
            $setupTarget = Join-Path $nested "release"
        }

        $crtLabel = if ($DynamicCrt) { 'dynamic CRT' } else { 'static CRT' }
        Invoke-Checked "Build uninstall_app ($crtLabel)" {
            cargo build --release --locked @featureArgs -p luma-setup-tools --bin uninstall_app
        }
        $uninstallExe = Join-Path $setupTarget "uninstall_app.exe"
        if (-not (Test-Path -LiteralPath $uninstallExe)) { throw "uninstall_app.exe was not produced at $uninstallExe" }
        # Chain of trust: sign UNINSTALL.exe BEFORE it is embedded into payload.lpk.
        Invoke-Sign "UNINSTALL.exe" $uninstallExe

        Invoke-Checked "Build payload_builder" {
            cargo build --release --locked -p luma-setup-tools --bin payload_builder
        }
        $builderExe = Join-Path $setupTarget "payload_builder.exe"
        if (-not (Test-Path -LiteralPath $builderExe)) { throw "payload_builder.exe was not produced at $builderExe" }
        $payloadPath = Join-Path $payloadDir "payload.lpk"
        $infoPath = Join-Path $root "target\payload-info.json"
        # Refresh THIRD_PARTY_NOTICES.md (full license texts + copyright
        # notices) so the notices embedded into the payload are never stale.
        if (Get-Command node -ErrorAction SilentlyContinue) {
            Invoke-Checked "Regenerate THIRD_PARTY_NOTICES.md (full license texts and copyright notices)" {
                node scripts/generate-third-party-notices.cjs
            }
        } elseif (-not (Test-Path -LiteralPath (Join-Path $root "THIRD_PARTY_NOTICES.md"))) {
            throw "node is not available and THIRD_PARTY_NOTICES.md does not exist"
        }
        # payload.lpk is regenerated from the freshly built binaries on every run
        # (the committed copy in setup-tools\payload is only a build input cache).
        Invoke-Checked "Generate payload.lpk from app, uninstaller and documents" {
            & $builderExe `
                --app $overlayExe `
                --uninstall $uninstallExe `
                --license (Join-Path $root "LICENSE") `
                --notices (Join-Path $root "THIRD_PARTY_NOTICES.md") `
                --readme (Join-Path $root "README.md") `
                --output $payloadPath `
                --version $Version `
                --notes "Luma Overlay $Version - stabilnost, bezopasnost i udobstvo raboty" `
                --info-out $infoPath | Out-Host
        }
        if (-not (Test-Path -LiteralPath $payloadPath)) { throw "payload.lpk was not generated" }

        Invoke-Checked "Build update_app (embeds payload.lpk)" {
            cargo build --release --locked @featureArgs -p luma-setup-tools --bin update_app
        }
        $updateExe = Join-Path $setupTarget "update_app.exe"
        if (-not (Test-Path -LiteralPath $updateExe)) { throw "update_app.exe was not produced at $updateExe" }
        # Sign UPDATE.exe before INSTALL.exe embeds it.
        Invoke-Sign "UPDATE.exe" $updateExe
        Copy-Item -LiteralPath $updateExe -Destination (Join-Path $payloadDir "UPDATE.exe") -Force

        Invoke-Checked "Build install_app (embeds payload.lpk + payload\UPDATE.exe)" {
            cargo build --release --locked @featureArgs -p luma-setup-tools --bin install_app
        }
        $installExe = Join-Path $setupTarget "install_app.exe"
        if (-not (Test-Path -LiteralPath $installExe)) { throw "install_app.exe was not produced at $installExe" }
        Invoke-Sign "INSTALL.exe" $installExe
    } finally {
        $env:RUSTFLAGS = $oldRustFlags
        $env:CARGO_TARGET_DIR = $oldCargoTargetDir
    }

    # ---- Enforce the dist allowlist ----------------------------------------
    # Anything that is not a fresh, known artifact is removed from dist\ so
    # stale binaries (e.g. old portable EXEs) can never be shipped.
    $escapedVersion = [Regex]::Escape($Version)
    $allowedPatterns = @(
        '^INSTALL\.exe$',
        '^UPDATE\.exe$',
        '^UNINSTALL\.exe$',
        '^INSTALL\.exe\.sig$',
        '^UPDATE\.exe\.sig$',
        '^UNINSTALL\.exe\.sig$',
        '^SHA256SUMS\.txt$',
        '^SHA256SUMS\.txt\.sig$',
        '^latest\.json$',
        '^sbom\.cdx\.json$',
        '^LICENSE$',
        '^THIRD_PARTY_NOTICES\.md$',
        "^Luma-Overlay-$escapedVersion\.exe$",
        "^Luma-Overlay-$escapedVersion\.exe\.sig$",
        "^Luma-Overlay-$escapedVersion-Setup-x64\.exe$",
        "^Luma-Overlay-$escapedVersion-Setup-x64\.exe\.sig$",
        "^Luma-Overlay-$escapedVersion\.lpk$",
        "^Luma-Overlay-$escapedVersion\.lpk\.sig$",
        '^Luma-Overlay-.*-portable\.exe$'
    )
    # Note: the portable pattern is intentionally NOT allowlisted for output;
    # it exists only to be deleted below.
    $allowedPatterns = $allowedPatterns | Where-Object { $_ -ne '^Luma-Overlay-.*-portable\.exe$' }
    foreach ($item in Get-ChildItem -LiteralPath $dist -Force) {
        $name = $item.Name
        $ok = $false
        foreach ($pat in $allowedPatterns) {
            if ($name -match $pat) { $ok = $true; break }
        }
        if (-not $ok) {
            Write-Host "    removing non-allowlisted file from dist: $name"
            Remove-Item -LiteralPath $item.FullName -Recurse -Force
        }
    }

    Copy-Item -LiteralPath $installExe -Destination (Join-Path $dist "INSTALL.exe") -Force
    Copy-Item -LiteralPath $updateExe -Destination (Join-Path $dist "UPDATE.exe") -Force
    Copy-Item -LiteralPath $uninstallExe -Destination (Join-Path $dist "UNINSTALL.exe") -Force
    Copy-Item -LiteralPath (Join-Path $root "LICENSE") -Destination (Join-Path $dist "LICENSE") -Force
    Copy-Item -LiteralPath (Join-Path $root "THIRD_PARTY_NOTICES.md") -Destination (Join-Path $dist "THIRD_PARTY_NOTICES.md") -Force

    # Optional signed update feed: copy the payload and sign latest.json.
    $feedManifest = $null
    if ($SigningKeyHex) {
        $lpkName = "Luma-Overlay-$Version.lpk"
        Copy-Item -LiteralPath $payloadPath -Destination (Join-Path $dist $lpkName) -Force
        $lpkSha = Get-Sha256 (Join-Path $dist $lpkName)
        $lpkSize = (Get-Item -LiteralPath (Join-Path $dist $lpkName)).Length
        $latestPath = Join-Path $dist "latest.json"
        $signOut = & $builderExe sign-manifest `
            --version $Version `
            --url $lpkName `
            --sha256 $lpkSha `
            --size $lpkSize `
            --notes "Luma Overlay $Version" `
            --key-hex $SigningKeyHex `
            --output $latestPath
        if ($LASTEXITCODE -ne 0) { throw "sign-manifest failed ($LASTEXITCODE)" }
        $signOutText = ($signOut | Out-String)
        Write-Host "    $($signOutText.Trim())"
        if ($signOutText -notmatch $UpdatePublicKeyHex) {
            throw "Signing key does not match the embedded update public key ($UpdatePublicKeyHex)"
        }
        $feedManifest = "latest.json"
    } elseif (-not $Release) {
        Write-Host "    note: LUMA_UPDATE_SIGNING_KEY not set; dist\latest.json not generated (dev build)"
        # Never leave a stale feed manifest/package from an earlier build next to
        # freshly built binaries: its hash would not match the new payload.
        foreach ($stale in @("latest.json", "Luma-Overlay-$Version.lpk", "Luma-Overlay-$Version.lpk.sig")) {
            $p = Join-Path $dist $stale
            if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Force }
        }
    }

    # ---- Checksums over every allowlisted EXE in dist ----------------------
    $names = New-Object System.Collections.Generic.List[string]
    foreach ($n in @("INSTALL.exe", "UPDATE.exe", "UNINSTALL.exe")) { $names.Add($n) }
    foreach ($item in Get-ChildItem -LiteralPath $dist -Filter "Luma-Overlay-$Version*.exe" -File | Sort-Object Name) {
        $names.Add($item.Name)
    }
    $lines = New-Object System.Collections.Generic.List[string]
    $summary = @()
    foreach ($name in $names) {
        $path = Join-Path $dist $name
        $item = Get-Item -LiteralPath $path
        $sha = Get-Sha256 $path
        $bits = Get-PeBits $path
        if ($bits -ne 0x8664) { throw "$name is not an x64 PE executable (machine=0x$($bits.ToString('x')))" }
        $lines.Add("$sha  $name")
        $summary += [ordered]@{
            name = $name
            size = $item.Length
            sha256 = $sha
            machine = "x64"
            vcruntime_import = (Test-BinaryContainsAscii $path "VCRUNTIME")
            webview2_import = (Test-BinaryContainsAscii $path "WebView2Loader")
        }
    }
    $sumsPath = Join-Path $dist "SHA256SUMS.txt"
    [System.IO.File]::WriteAllLines($sumsPath, $lines, (New-Object System.Text.UTF8Encoding($false)))

    $report = [ordered]@{
        built_at = (Get-Date).ToString("yyyy-MM-dd HH:mm:ss")
        version = $Version
        release = [bool]$Release
        test_hooks = ($featureArgs -contains "test-hooks")
        static_crt = (-not $DynamicCrt)
        signed = [bool]$SignThumbprint
        update_public_key_hex = $UpdatePublicKeyHex
        update_key_kind = $(if ($Release) { "release" } else { "dev/test (see scripts/test-update-signing-key.json)" })
        payload_regenerated = $true
        feed_manifest = $feedManifest
        app = [ordered]@{
            path = "target\release\luma-overlay.exe"
            size = (Get-Item $overlayExe).Length
            sha256 = $appShaBefore
        }
        payload = [ordered]@{
            path = "setup-tools\payload\payload.lpk"
            size = (Get-Item $payloadPath).Length
            sha256 = (Get-Sha256 $payloadPath)
        }
        dist = $summary
    }
    $reportJson = $report | ConvertTo-Json -Depth 6
    [System.IO.File]::WriteAllText((Join-Path $root "target\dist-build-report.json"), $reportJson, (New-Object System.Text.UTF8Encoding($false)))
    Write-Host ""
    Write-Host "Build complete. dist:"
    $report.dist | ForEach-Object { Write-Host ("  {0,-30} {1,10} bytes  SHA-256 {2}" -f $_.name, $_.size, $_.sha256) }
    Write-Host "  static CRT: $(-not $DynamicCrt); signed: $([bool]$SignThumbprint); test hooks: $($featureArgs -contains 'test-hooks')"
} finally {
    $env:LUMA_UPDATE_PUBLIC_KEY_HEX = $oldUpdateKey
    $env:LUMA_EXPECTED_SIGNER_SHA1 = $oldSigner
    $env:LUMA_REQUIRE_VERSIONINFO = $oldRequireVi
    Pop-Location
}
