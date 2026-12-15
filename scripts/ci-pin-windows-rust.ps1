# GitHub-hosted Windows CI only. rust-cache hashes all installed toolchains.
# Keep the repository-selected compiler, not the runner image's moving stable.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -cne 'true' -or
    $env:RUNNER_ENVIRONMENT -cne 'github-hosted' -or
    $env:RUNNER_OS -cne 'Windows' -or $env:RUNNER_ARCH -cne 'X64') {
    throw 'CI_RUST_PIN_REQUIRES_GITHUB_HOSTED_WINDOWS_X64'
}

$pin = @(Get-Content -LiteralPath 'rust-toolchain.toml' |
    Select-String '^\s*channel\s*=\s*"(?<version>\d+\.\d+\.\d+)"\s*$')
if ($pin.Count -ne 1) { throw 'CI_RUST_PIN_INVALID_REPOSITORY_CHANNEL' }
$version = $pin[0].Matches[0].Groups['version'].Value
$selected = "$version-x86_64-pc-windows-msvc"

function Get-InstalledToolchainNames {
    $lines = @(& rustup toolchain list)
    if ($LASTEXITCODE -ne 0 -or $lines.Count -eq 0) {
        throw 'CI_RUST_PIN_LIST_FAILED'
    }
    foreach ($line in $lines) {
        if ($line -cnotmatch '^(?<name>[A-Za-z0-9][A-Za-z0-9._-]*)(?:\s+.*)?$') {
            throw 'CI_RUST_PIN_INVALID_TOOLCHAIN_NAME'
        }
        $Matches['name']
    }
}

function Get-PinnedCompilerIdentity {
    $active = @(& rustup show active-toolchain)
    if ($LASTEXITCODE -ne 0 -or $active.Count -ne 1 -or
        ($active[0] -split '\s+')[0] -cne $selected) {
        throw 'CI_RUST_PIN_ACTIVE_TOOLCHAIN_MISMATCH'
    }
    $identity = @(& rustc -vV)
    if ($LASTEXITCODE -ne 0 -or
        $identity -cnotcontains "release: $version" -or
        $identity -cnotcontains 'host: x86_64-pc-windows-msvc') {
        throw 'CI_RUST_PIN_COMPILER_IDENTITY_MISMATCH'
    }
    $identity -join "`n"
}

$before = Get-PinnedCompilerIdentity
$installed = @(Get-InstalledToolchainNames)
if ($installed -cnotcontains $selected) { throw 'CI_RUST_PIN_NOT_INSTALLED' }
$other = @($installed | Where-Object { $_ -cne $selected })
if ($other.Count -gt 0) {
    & rustup default $selected
    if ($LASTEXITCODE -ne 0) { throw 'CI_RUST_PIN_DEFAULT_FAILED' }
    foreach ($toolchain in $other) {
        & rustup toolchain uninstall $toolchain
        if ($LASTEXITCODE -ne 0) { throw 'CI_RUST_PIN_UNINSTALL_FAILED' }
    }
}

$after = @(Get-InstalledToolchainNames)
if ($after.Count -ne 1 -or $after[0] -cne $selected -or
    (Get-PinnedCompilerIdentity) -cne $before) {
    throw 'CI_RUST_PIN_FINAL_INVENTORY_MISMATCH'
}
Write-Host "CI_RUST_PIN=VERIFIED toolchain=$selected removed=$($other.Count)"
