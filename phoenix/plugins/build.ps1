# Build and stage the optional DLLs in this checkout only. Never install them.
[CmdletBinding()]
param([switch]$Release, [switch]$Test)
$ErrorActionPreference = 'Stop'
$profileName = if ($Release) { 'release' } else { 'debug' }
$target = Join-Path $PSScriptRoot 'target'
$manifest = Join-Path $PSScriptRoot 'Cargo.toml'
$build = @('build', '--locked', '--workspace', '--manifest-path', $manifest, '--target-dir', $target)
if ($Release) { $build += '--release' }
& cargo @build
if ($LASTEXITCODE) { throw 'Plugin build failed' }

$bin = Join-Path $target $profileName
$stage = Join-Path $target "packages/$profileName"
foreach ($file in Get-ChildItem -Path (Join-Path $PSScriptRoot '*/manifest.json') -File) {
    $entry = Get-Content -Raw -LiteralPath $file.FullName | ConvertFrom-Json
    if ($entry.id -cnotmatch '^[a-z0-9-]+$' -or $entry.id -cne $file.Directory.Name -or
        $entry.dll -cne ($entry.id.Replace('-', '_') + '.dll') -or $entry.enabledByDefault -ne $false) {
        throw "Unexpected package metadata in $file"
    }
    $dest = Join-Path $stage $entry.id
    New-Item -ItemType Directory -Force -Path $dest | Out-Null
    Copy-Item -LiteralPath $file.FullName -Destination $dest -Force
    Copy-Item -LiteralPath (Join-Path $bin $entry.dll) -Destination $dest -Force
}
Write-Output "Staged local packages: $stage"
if (!$Test) { return }

$oldAppData = $env:APPDATA
$oldLocalData = $env:LOCALAPPDATA
$oldDlls = $env:EVI_PORT_DLLS
$scratch = Join-Path $target ('test-home/' + [guid]::NewGuid().ToString('N'))
try {
    New-Item -ItemType Directory -Force -Path $scratch | Out-Null
    $env:APPDATA = $scratch
    $env:LOCALAPPDATA = $scratch
    $env:EVI_PORT_DLLS = $bin
    & cargo test --workspace --locked --manifest-path $manifest --target-dir $target
    if ($LASTEXITCODE) { throw 'Plugin tests failed' }
    $hostManifest = Join-Path $PSScriptRoot '../host/Cargo.toml'
    & cargo test --locked --manifest-path $hostManifest -p evi_core --lib -- --ignored --exact plugins::services::tests::native_plugins_through_dlls
    if ($LASTEXITCODE) { throw 'Host/DLL integration test failed' }
} finally {
    $env:APPDATA = $oldAppData
    $env:LOCALAPPDATA = $oldLocalData
    $env:EVI_PORT_DLLS = $oldDlls
    if (Test-Path -LiteralPath $scratch) {
        $resolved = (Resolve-Path -LiteralPath $scratch).ProviderPath
        $root = (Resolve-Path -LiteralPath (Join-Path $target 'test-home')).ProviderPath
        if ((Split-Path -Parent $resolved) -ne $root -or (Split-Path -Leaf $resolved) -cnotmatch '^[a-f0-9]{32}$' -or
            (Get-Item -LiteralPath $resolved -Force).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
            throw 'Unexpected test directory. Cleanup skipped.'
        }
        Remove-Item -LiteralPath $resolved -Recurse -Force
    }
}
