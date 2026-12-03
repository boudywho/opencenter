#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string] $Schema,
    [switch] $Apply
)

$ErrorActionPreference = 'Stop'
if (-not [Environment]::Is64BitProcess) {
    throw 'Run this script in 64-bit Windows PowerShell or PowerShell.'
}

$programFiles = [Environment]::GetFolderPath('ProgramFiles')
$cli = Join-Path $programFiles 'OpenCenter\opencenter-cli.exe'
$quietSupport = Join-Path $programFiles 'QuietMSI\Support'
$schemaFile = Get-Item -LiteralPath $Schema
$expectedHash = 'a16f8a5875f3dc19678885d13cea76fd645df9d7a882b9f09048891f2ed91483'
if ($schemaFile.PSIsContainer -or (Get-FileHash -LiteralPath $schemaFile.FullName -Algorithm SHA256).Hash -ne $expectedHash) {
    throw 'The supplied file does not match the audited MSI Center 2.0.76.0 schema.'
}
if (-not (Test-Path -LiteralPath $cli -PathType Leaf)) {
    throw 'Install OpenCenter 1.2.0 or later before migrating the schema.'
}
if (Get-Process -Name QuietMSI -ErrorAction SilentlyContinue) {
    throw 'Exit QuietMSI from its system tray menu first.'
}

$subkey = 'SYSTEM\CurrentControlSet\Services\WmiAcpi'
$name = 'MofImagePath'
$raw = [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
$key = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey($subkey, [bool]$Apply)
if ($null -eq $key) {
    throw 'Cannot open the Windows WmiAcpi service settings.'
}
try {
    $previous = $key.GetValue($name, $null, $raw)
    $quietPath = '^' + [regex]::Escape($quietSupport + '\') + 'QuietMSI\.Firmware-[0-9A-F]{16}\.dll$'
    if ($previous -isnot [string] -or $previous -notmatch $quietPath) {
        throw 'WmiAcpi is not pointing at the expected QuietMSI schema. No changes were made.'
    }
    $kind = $key.GetValueKind($name)
    Write-Output "QuietMSI schema: $previous"
    if (-not $Apply) {
        Write-Output 'Preview only. Use -Apply to back up the registration and install the verified MSI schema.'
        return
    }

    $backup = Join-Path $env:LOCALAPPDATA "OpenCenter-QuietMSI-schema-$([guid]::NewGuid()).clixml"
    [pscustomobject]@{ MofImagePath = $previous; Kind = $kind.ToString() } |
        Export-Clixml -LiteralPath $backup -NoClobber
    Write-Output "Original registration saved to $backup"

    if ($key.GetValue($name, $null, $raw) -cne $previous -or $key.GetValueKind($name) -ne $kind) {
        throw 'The WmiAcpi registration changed during setup. It was left alone.'
    }
    $key.DeleteValue($name)
    try {
        & $cli msi-schema install $schemaFile.FullName --apply
        if ($LASTEXITCODE -ne 0) {
            throw "OpenCenter schema setup failed (exit code $LASTEXITCODE)."
        }
        Write-Output 'Restart Windows, then check OpenCenter Diagnostics with writes off.'
    } catch {
        if ($null -eq $key.GetValue($name, $null, $raw)) {
            $key.SetValue($name, $previous, $kind)
            Write-Output 'Restored the original QuietMSI registration.'
        }
        throw
    }
} finally {
    $key.Dispose()
}
