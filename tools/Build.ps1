#requires -Version 7.4
[CmdletBinding(DefaultParameterSetName = 'Import')]
param(
    [Parameter(ParameterSetName = 'Import', Mandatory, Position = 0)]
    [Parameter(ParameterSetName = 'Check', Mandatory, Position = 0)]
    [string] $Source,
    [Parameter(ParameterSetName = 'Check', Mandatory)]
    [switch] $CheckOnly,
    [Parameter(ParameterSetName = 'Import')]
    [switch] $ReuseArt,
    [Parameter(ParameterSetName = 'Staged', Mandatory)]
    [switch] $FromStage,
    [Parameter(ParameterSetName = 'Import')]
    [Parameter(ParameterSetName = 'Staged')]
    [switch] $Optimized,
    [Parameter(ParameterSetName = 'Import')]
    [Parameter(ParameterSetName = 'Staged')]
    [switch] $Solo,
    [Parameter(ParameterSetName = 'Import')]
    [Parameter(ParameterSetName = 'Staged')]
    [switch] $Verify,
    [Parameter(ParameterSetName = 'Import')]
    [Parameter(ParameterSetName = 'Staged')]
    [switch] $Zip
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = Split-Path -Parent $PSScriptRoot
if (!$FromStage) {
    $Source = (Resolve-Path -LiteralPath $Source).ProviderPath
}

function Install-GameFiles([string] $stage, [string] $destination, [string[]] $files) {
    # Leave saves and other user files in place. Never swap a whole directory.
    foreach ($folder in (Split-Path $destination -Parent), $destination, (Join-Path $destination 'data'), (Join-Path $destination 'data/lang')) {
        $dir = [IO.Directory]::CreateDirectory($folder)
        if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Refusing to publish through a linked directory: $folder"
        }
    }
    $exe = Join-Path $destination 'rust-remains.exe'
    if ([IO.File]::Exists($exe)) {
        try {
            [IO.File]::Open($exe, 'Open', 'ReadWrite', 'None').Dispose()
        } catch {
            throw "Cannot update $exe. Close the game and check write access."
        }
    }
    # Retire the executable first and publish it last so it cannot start
    # against a mix of versions.
    $previous = [Collections.Generic.Stack[string]]::new()
    $installed = [Collections.Generic.Stack[string]]::new()
    try {
        foreach ($name in $files) {
            $live = Join-Path $destination $name
            if ([IO.File]::Exists($live)) {
                [IO.File]::Move($live, (Join-Path $stage "$name.previous"))
                $previous.Push($name)
            }
        }
        for ($i = $files.Length - 1; $i -ge 0; $i--) {
            $name = $files[$i]
            [IO.File]::Move((Join-Path $stage $name), (Join-Path $destination $name))
            $installed.Push($name)
        }
    } catch {
        foreach ($name in $installed) {
            [IO.File]::Move((Join-Path $destination $name), (Join-Path $stage $name))
        }
        foreach ($name in $previous) {
            [IO.File]::Move((Join-Path $stage "$name.previous"), (Join-Path $destination $name))
        }
        throw
    }
    foreach ($name in $previous) {
        [IO.File]::Delete((Join-Path $stage "$name.previous"))
    }
}

function Write-GameArchive([string] $folder, [string[]] $files, [string] $output) {
    # Only ship the verified file list. The installed folder may also contain saves.
    $temporary = "$output.$([guid]::NewGuid()).tmp"
    try {
        $archive = [IO.Compression.ZipFile]::Open($temporary, 'Create')
        try {
            foreach ($name in $files) {
                $level = if ($name.EndsWith('.rrpack')) {
                    [IO.Compression.CompressionLevel]::NoCompression
                } else {
                    [IO.Compression.CompressionLevel]::Optimal
                }
                [IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
                    $archive, (Join-Path $folder $name), "Rust-Remains/$name", $level
                ) | Out-Null
            }
        } finally {
            $archive.Dispose()
        }
        [IO.File]::Move($temporary, $output, $true)
        Write-Host "Packed $output"
    } finally {
        [IO.File]::Delete($temporary)
    }
}

$stage = $null
Push-Location -LiteralPath $root
try {
    if (!$FromStage) {
        $flags = @()
        if ($CheckOnly) { $flags += '--check-only' }
        if ($ReuseArt) { $flags += '--reuse-art' }
        cargo run --locked --release -p rr-import -- $Source @flags
        if ($CheckOnly) { return }
    }

    $metadata = cargo metadata --locked --no-deps --format-version 1 | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object name -eq 'rust-remains').version
    $destination = Join-Path $root ".build/Rust-Remains-v$version"
    $archivePath = Join-Path $root '.build/Rust-Remains.zip'
    $target = Join-Path $metadata.target_directory 'x86_64-pc-windows-msvc'
    $profileArgs = @()
    if ($Optimized) { $profileArgs = @('--config', 'profile.release.codegen-units=1') }
    $selection = @()
    if ($Solo) { $selection = @('--no-default-features', '--features', 'rust-remains/client') }
    cargo rr-release @profileArgs @selection -p rust-remains -p rr-pack --features rr-pack/debug-saves
    $packer = Join-Path $target 'release/rr-pack.exe'
    & $packer build
    $packs = @(& $packer files)

    if ($Verify) {
        cargo check --locked @selection --workspace --all-targets
        if (!$Solo) {
            cargo check --locked -p rust-remains --no-default-features --features client --all-targets
        }
        $suite = @('--include-ignored')
        if (!$env:FLASH_SAVE_DIR) { $suite += '--skip', 'external_flash_saves_restore' }
        # Import-only image features would rebuild Bevy's render dependencies.
        # MSVC can use about 10 GiB per debug link. Limit only this multi-binary test build.
        cargo test --locked @selection -j 2 -p rust-remains -p rr-pack --features rr-pack/debug-saves --lib --bin rr-pack --test simulation -- @suite
        cargo test --locked -p rr-import
        cargo test --locked @selection -p rust-remains --doc
    }

    $checks = [IO.Directory]::CreateDirectory((Join-Path $root '.build/temp')).FullName
    $notices = 'LICENSE.txt', 'CREDITS.txt', 'THIRD_PARTY_NOTICES.txt'
    $files = @('rust-remains.exe') + $notices + @($packs | ForEach-Object { "data/$_" })
    $stage = (New-Item -ItemType Directory -Path (Join-Path $checks "staging-$([guid]::NewGuid())")).FullName
    $data = Join-Path $stage 'data'
    $play = (Resolve-Path -LiteralPath '.build/play').Path
    New-Item -ItemType Directory -Path (Join-Path $data 'lang') -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $target 'release/rust-remains.exe') -Destination $stage
    if (Test-Path -LiteralPath '.build/README.txt' -PathType Leaf) {
        $files += 'README.txt'
        $readme = @("Rust Remains  |  v$version", '') + (Get-Content -LiteralPath '.build/README.txt')
        Set-Content -LiteralPath (Join-Path $stage 'README.txt') -Value $readme -Encoding utf8
    }
    Copy-Item -LiteralPath (Join-Path $play 'debug.rrsav') -Destination $stage
    foreach ($notice in $notices) {
        $file = if ($notice -eq 'LICENSE.txt') { 'LICENSE' } else { $notice }
        Copy-Item -LiteralPath (Join-Path $root $file) -Destination (Join-Path $stage $notice)
    }
    foreach ($name in $packs) {
        Copy-Item -LiteralPath (Join-Path $play $name) -Destination (Join-Path $data $name)
    }
    # Exercise the executable next to the files that will actually ship.
    # Replace the installed files only after all startup checks pass.
    $probes = [ordered]@{
        tutorial = @('--check-startup', '--zh')
        camp = @('--check-startup', '--en', '--skip-tutorial')
        debug = @('--check-startup', '--ru', '--debug-save')
    }
    if (!$Solo) { $probes.coop = @('--check-startup', '--zh', '--coop-factory') }
    foreach ($start in $probes.Keys) {
        $probe = $probes[$start]
        $errors = Join-Path $checks "startup-$start.stderr"
        $client = Start-Process -FilePath (Join-Path $stage 'rust-remains.exe') -ArgumentList $probe `
            -WorkingDirectory $stage -WindowStyle Hidden -RedirectStandardError $errors -PassThru
        if (!$client.WaitForExit(60000)) {
            $client.Kill()
            $client.WaitForExit()
            Get-Content -LiteralPath $errors -Tail 32
            throw "Packaged client startup check timed out ($start). See $errors"
        }
        if ($client.ExitCode -ne 0) {
            Get-Content -LiteralPath $errors -Tail 32
            throw "Packaged client startup check failed ($start) with exit code $($client.ExitCode). See $errors"
        }
        Write-Host "Packaged client startup check passed ($start)."
    }
    Install-GameFiles $stage $destination $files
    Write-Host "Built $destination"
    if ($Zip) { Write-GameArchive $destination $files $archivePath }
} finally {
    Pop-Location
    if ($stage) {
        # Only discard this run's candidates. Keep unexpected files and any
        # backups left by an interrupted rollback for manual recovery.
        foreach ($name in ($files + 'debug.rrsav')) {
            $path = Join-Path $stage $name
            if ([IO.File]::Exists($path)) { [IO.File]::Delete($path) }
        }
        foreach ($dir in (Join-Path $data 'lang'), $data, $stage) {
            if ([IO.Directory]::Exists($dir) -and !(Get-ChildItem -LiteralPath $dir -Force)) {
                [IO.Directory]::Delete($dir)
            }
        }
    }
}
