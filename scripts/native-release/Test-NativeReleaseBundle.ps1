[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Repository,
    [Parameter(Mandatory)][string]$BundleDirectory
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'NativeReleaseCommon.ps1')

function Assert-ExactJsonProperties {
    param(
        [Parameter(Mandatory)]$Element,
        [Parameter(Mandatory)][string[]]$Expected,
        [Parameter(Mandatory)][string]$Label
    )

    if ($Element.ValueKind.ToString() -cne 'Object') {
        throw "$Label must be a JSON object."
    }
    $names = @($Element.EnumerateObject() | ForEach-Object { $_.Name })
    if ($names.Count -ne $Expected.Count) {
        throw "$Label has $($names.Count) properties; expected exactly $($Expected.Count): $($Expected -join ', ')."
    }
    foreach ($name in $Expected) {
        if (@($names | Where-Object { $_ -ceq $name }).Count -ne 1) {
            throw "$Label is missing the exact property '$name' or repeats it."
        }
    }
}

Assert-StableVersion $Version
Assert-Repository $Repository
$bundle = (Resolve-Path -LiteralPath $BundleDirectory).Path
$installerName = Get-ExpectedInstallerName $Version
$checksumName = "$installerName.sha256"
$expectedNames = @(
    $installerName,
    "$installerName.sig",
    $checksumName,
    'latest-native.json',
    'latest.json'
)
$actualNames = @(Get-ChildItem -LiteralPath $bundle -File -Force | ForEach-Object { $_.Name })
if ($actualNames.Count -ne $expectedNames.Count) {
    throw "Bundle must contain exactly $($expectedNames.Count) assets; found: $($actualNames -join ', ')."
}
foreach ($name in $expectedNames) {
    if ($actualNames -cnotcontains $name) {
        throw "Bundle is missing the exact asset '$name'."
    }
}

$installerPath = Join-Path $bundle $installerName
$signaturePath = "$installerPath.sig"
$actualHash = Get-Sha256Hex $installerPath
if ((Get-Item -LiteralPath $installerPath).Length -le 0) {
    throw 'The installer asset is empty.'
}

$checksumText = [IO.File]::ReadAllText((Join-Path $bundle $checksumName), [Text.Encoding]::ASCII)
$checksumMatch = [regex]::Match($checksumText, '^([0-9a-f]{64})  ([^\r\n]+)\r?\n?$')
if (-not $checksumMatch.Success -or $checksumMatch.Groups[2].Value -cne $installerName) {
    throw 'The .sha256 asset is not the canonical lowercase hash and installer filename.'
}
if ($checksumMatch.Groups[1].Value -cne $actualHash) {
    throw 'The .sha256 asset does not match the installer bytes.'
}

$signature = [IO.File]::ReadAllText($signaturePath, [Text.UTF8Encoding]::new($false, $true))
if ($signature.Length -eq 0 -or $signature.Length -gt 8192 -or
    $signature -cne $signature.Trim() -or
    $signature -cnotmatch '^[A-Za-z0-9+/]+={0,2}$' -or $signature.Length % 4 -ne 0) {
    throw 'The .sig asset must be one bounded standard-base64 string with no surrounding whitespace.'
}
$signatureText = [Text.UTF8Encoding]::new($false, $true).GetString(
    [Convert]::FromBase64String($signature)
)
$signatureLines = @($signatureText -split "`n")
if ($signatureLines.Count -lt 4 -or
    -not $signatureLines[0].StartsWith('untrusted comment: ', [StringComparison]::Ordinal) -or
    -not $signatureLines[2].StartsWith('trusted comment: ', [StringComparison]::Ordinal)) {
    throw 'The .sig asset does not decode to a complete minisign signature.'
}

$manifestPath = Join-Path $bundle 'latest-native.json'
$manifestBytes = [IO.File]::ReadAllBytes($manifestPath)
if ($manifestBytes.Length -eq 0 -or $manifestBytes.Length -gt 1MB) {
    throw 'latest-native.json is empty or exceeds the native updater 1 MiB limit.'
}
$manifestText = [Text.UTF8Encoding]::new($false, $true).GetString($manifestBytes)
$document = [Text.Json.JsonDocument]::Parse($manifestText)
try {
    $root = $document.RootElement
    Assert-ExactJsonProperties $root @('version', 'notes', 'pub_date', 'platforms') 'latest-native.json'
    if ($root.GetProperty('version').GetString() -cne $Version) {
        throw 'latest-native.json version does not exactly match the release tag version.'
    }
    if ($root.GetProperty('notes').GetString() -cne (Get-ExpectedReleaseNotes $Version)) {
        throw 'latest-native.json notes do not match the expected release note.'
    }
    $pubDate = $root.GetProperty('pub_date').GetString()
    if ($pubDate -cnotmatch '^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$') {
        throw 'latest-native.json pub_date is not UTC yyyy-MM-ddTHH:mm:ssZ.'
    }
    $parsedDate = [DateTime]::ParseExact(
        $pubDate,
        'yyyy-MM-ddTHH:mm:ssZ',
        [Globalization.CultureInfo]::InvariantCulture,
        [Globalization.DateTimeStyles]::AdjustToUniversal -bor [Globalization.DateTimeStyles]::AssumeUniversal
    )
    if ($parsedDate.Ticks -le 0) {
        throw 'latest-native.json pub_date cannot be parsed as a UTC instant.'
    }

    $platforms = $root.GetProperty('platforms')
    Assert-ExactJsonProperties $platforms @('windows-x86_64-nsis') 'latest-native.json platforms'
    $target = $platforms.GetProperty('windows-x86_64-nsis')
    Assert-ExactJsonProperties $target @('url', 'signature') 'windows-x86_64-nsis target'
    if ($target.GetProperty('url').GetString() -cne (Get-ExpectedReleaseUrl -Repository $Repository -Version $Version)) {
        throw 'latest-native.json URL is not the exact GitHub release asset URL for this tag and repository.'
    }
    if ($target.GetProperty('signature').GetString() -cne $signature) {
        throw 'latest-native.json signature is not text-identical to the installer .sig asset.'
    }
} finally {
    $document.Dispose()
}

$legacyPath = Join-Path $bundle 'latest.json'
$legacyHash = Get-Sha256Hex $legacyPath
if ($legacyHash -cne $script:LegacyManifestSha256) {
    throw 'latest.json is not the byte-exact published v1.4.0 legacy Tauri manifest.'
}
if ((Get-Item -LiteralPath $legacyPath).Length -ne 8106) {
    throw 'The legacy latest.json size is not the published 8106 bytes.'
}

Write-Host "VALID bundle version=$Version installer=$installerName bytes=$((Get-Item -LiteralPath $installerPath).Length)"
Write-Host "VALID installer SHA256=$actualHash"
Write-Host "VALID manifest signature matches .sig; legacy latest.json SHA256=$legacyHash"
