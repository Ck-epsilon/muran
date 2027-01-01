[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Repository,
    [Parameter(Mandatory)][string]$BundleDirectory
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'NativeReleaseCommon.ps1')

Assert-StableVersion $Version
Assert-Repository $Repository
$bundle = (Resolve-Path -LiteralPath $BundleDirectory).Path
$installerName = Get-ExpectedInstallerName $Version
$installerPath = Join-Path $bundle $installerName
$signaturePath = "$installerPath.sig"
foreach ($required in @($installerPath, $signaturePath)) {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
        throw "Signed release input is missing: $required"
    }
}

$signature = [IO.File]::ReadAllText($signaturePath, [Text.Encoding]::UTF8).Trim()
if ($signature.Length -eq 0 -or $signature.Length -gt 8192 -or
    $signature -cnotmatch '^[A-Za-z0-9+/]+={0,2}$' -or $signature.Length % 4 -ne 0) {
    throw 'The updater signature must be a bounded, non-empty standard-base64 string.'
}
$signatureBytes = [Convert]::FromBase64String($signature)
$signatureText = [Text.UTF8Encoding]::new($false, $true).GetString($signatureBytes)
$signatureLines = @($signatureText -split "`n")
if ($signatureLines.Count -lt 4 -or
    -not $signatureLines[0].StartsWith('untrusted comment: ', [StringComparison]::Ordinal) -or
    -not $signatureLines[2].StartsWith('trusted comment: ', [StringComparison]::Ordinal)) {
    throw 'The updater signature does not decode to a four-line minisign signature.'
}

# Store the updater signature encoding as the .sig asset without a trailing
# newline so the manifest and .sig remain byte-for-byte text equal.
$utf8NoBom = [Text.UTF8Encoding]::new($false)
[IO.File]::WriteAllText($signaturePath, $signature, $utf8NoBom)

$installerHash = Get-Sha256Hex $installerPath
$checksumName = "$installerName.sha256"
[IO.File]::WriteAllText(
    (Join-Path $bundle $checksumName),
    "$installerHash  $installerName`n",
    [Text.ASCIIEncoding]::new()
)

$manifest = [ordered]@{
    version = $Version
    notes = Get-ExpectedReleaseNotes $Version
    pub_date = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ', [Globalization.CultureInfo]::InvariantCulture)
    platforms = [ordered]@{
        'windows-x86_64-nsis' = [ordered]@{
            url = Get-ExpectedReleaseUrl -Repository $Repository -Version $Version
            signature = $signature
        }
    }
}
$manifestJson = ($manifest | ConvertTo-Json -Depth 8) + "`n"
[IO.File]::WriteAllText((Join-Path $bundle 'latest-native.json'), $manifestJson, $utf8NoBom)

Write-Host "SHA256 $installerName = $installerHash"
Write-Host "Wrote latest-native.json and $checksumName to $bundle"
