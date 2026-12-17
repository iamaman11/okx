#Requires -Version 7.0
# Run locally, interactively, as the same Windows user as the installed Engine.
# No API credential in arguments, environment variables, files or console output.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^[a-zA-Z][a-zA-Z0-9_-]{1,63}$')]
    [string] $CredentialRef,

    [Parameter(Mandatory)]
    [ValidateSet('global', 'eea', 'us-au')]
    [string] $Region,

    [ValidateSet('real', 'demo')]
    [string] $Environment = 'real'
)

$ErrorActionPreference = 'Stop'
if (-not $IsWindows) {
    throw 'Windows Credential Manager requires Windows.'
}
$agent = 'C:\okx\runtime\okx-agent.exe'
if (-not (Test-Path -LiteralPath $agent -PathType Leaf)) {
    throw 'Installed OKX Engine was not found. Install the accepted release first.'
}

function Read-CredentialComponent([string] $Prompt) {
    $secure = Read-Host -Prompt $Prompt -AsSecureString
    try {
        if ($secure.Length -eq 0) {
            throw 'Credential components must not be empty.'
        }
        $bstr = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
        try {
            return [Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr)
        }
        finally {
            [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
        }
    }
    finally {
        $secure.Dispose()
    }
}

$payload = $null
$credentials = @{}
$process = $null
try {
    $credentials.api_key = Read-CredentialComponent 'OKX API Key'
    $credentials.secret_key = Read-CredentialComponent 'OKX Secret Key'
    $credentials.passphrase = Read-CredentialComponent 'OKX Passphrase'
    $payload = @{
        schema = 'okx.account-credentials/v2'
        venue = 'okx'
        environment = $Environment
        region = $Region
        credentials = $credentials
    } | ConvertTo-Json -Depth 3 -Compress

    $start = [Diagnostics.ProcessStartInfo]::new($agent)
    $start.UseShellExecute = $false
    $start.RedirectStandardInput = $true
    $start.RedirectStandardOutput = $true
    $start.StandardInputEncoding = [Text.UTF8Encoding]::new($false)
    $start.ArgumentList.Add('set-account-credentials')
    $start.ArgumentList.Add('--credential-ref')
    $start.ArgumentList.Add($CredentialRef)
    $process = [Diagnostics.Process]::Start($start)
    $process.StandardInput.Write($payload)
    $process.StandardInput.Close()
    $receipt = $process.StandardOutput.ReadToEnd()
    $process.WaitForExit()
    if ($process.ExitCode -ne 0 -or $receipt.Trim() -ne '{"stored":true}') {
        throw 'Credential storage was not confirmed.'
    }
    Write-Output "STORED: $CredentialRef (OKX $Environment; $Region). Not connected; no trade authorized."
}
finally {
    if ($null -ne $process) {
        $process.Dispose()
    }
    $credentials.Clear()
    $payload = $null
}
