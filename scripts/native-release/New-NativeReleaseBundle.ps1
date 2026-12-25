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

# Tauri's signer writes the manifest signature encoding as the .sig asset. Store
# both without a trailing newline so the two are byte-for-byte text equal.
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

$legacySource = Join-Path $PSScriptRoot 'legacy-latest-v1.4.0.json'
$legacyHash = Get-Sha256Hex $legacySource
if ($legacyHash -cne $script:LegacyManifestSha256) {
    throw "The vendored v1.4.0 latest.json has SHA256 $legacyHash, not the published value."
}
$legacyDestination = Join-Path $bundle 'latest.json'
[IO.File]::WriteAllBytes($legacyDestination, [IO.File]::ReadAllBytes($legacySource))
if ((Get-Sha256Hex $legacyDestination) -cne $script:LegacyManifestSha256) {
    throw 'The copied legacy latest.json did not retain its exact published bytes.'
}

Write-Host "SHA256 $installerName = $installerHash"
Write-Host "Wrote latest-native.json, $checksumName, and byte-identical legacy latest.json to $bundle"
