[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Tag,
    [string]$RepositoryRoot
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'NativeReleaseCommon.ps1')

if (-not $RepositoryRoot) {
    $RepositoryRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
} else {
    $RepositoryRoot = (Resolve-Path -LiteralPath $RepositoryRoot).Path
}

if ($Tag -cnotmatch '^native-v(?<version>(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*))$') {
    throw "Release tag '$Tag' must be native-vMAJOR.MINOR.PATCH with no leading zeros or suffixes."
}
$version = $Matches.version
Assert-StableVersion $version

$native = Join-Path $RepositoryRoot 'native'
$manifestPath = Join-Path $native 'Cargo.toml'
$lockPath = Join-Path $native 'Cargo.lock'
$installerScriptPath = Join-Path $native 'packaging\windows\installer.nsi'
$packagingReadmePath = Join-Path $native 'packaging\windows\README.md'
$verifySourcePath = Join-Path $native 'src\update\verify.rs'
foreach ($required in @($manifestPath, $lockPath, $installerScriptPath, $packagingReadmePath, $verifySourcePath)) {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
        throw "Required native release input is missing: $required"
    }
}

$cargo = Get-Command cargo -ErrorAction Stop
$metadataLines = & $cargo.Source metadata --locked --no-deps --format-version 1 --manifest-path $manifestPath
if ($LASTEXITCODE -ne 0) {
    throw "cargo metadata --locked failed with exit code $LASTEXITCODE."
}
try {
    $metadata = (($metadataLines -join "`n") | ConvertFrom-Json)
} catch {
    throw "cargo metadata did not return valid JSON: $($_.Exception.Message)"
}
$nativePackages = @($metadata.packages | Where-Object { $_.name -ceq 'muran-native' })
if ($nativePackages.Count -ne 1) {
    throw "Expected exactly one muran-native package in cargo metadata, found $($nativePackages.Count)."
}
if ($nativePackages[0].version -cne $version) {
    throw "Cargo.toml version '$($nativePackages[0].version)' does not match tag version '$version'."
}

$lockText = Get-Content -Raw -LiteralPath $lockPath
$lockMatches = [regex]::Matches(
    $lockText,
    '(?ms)^\[\[package\]\]\r?\nname = "muran-native"\r?\nversion = "([^"]+)"\r?\n'
)
if ($lockMatches.Count -ne 1) {
    throw "Cargo.lock must contain exactly one muran-native package block; found $($lockMatches.Count)."
}
$lockedVersion = $lockMatches[0].Groups[1].Value
if ($lockedVersion -cne $version) {
    throw "Cargo.lock muran-native version '$lockedVersion' does not match tag version '$version'."
}

$installerScript = Get-Content -Raw -LiteralPath $installerScriptPath
$nsiVersions = [regex]::Matches($installerScript, '(?m)^\s*!define\s+APP_VERSION\s+"([^"]+)"\s*$')
if ($nsiVersions.Count -ne 1) {
    throw "installer.nsi must define APP_VERSION exactly once; found $($nsiVersions.Count)."
}
if ($nsiVersions[0].Groups[1].Value -cne $version) {
    throw "installer.nsi APP_VERSION '$($nsiVersions[0].Groups[1].Value)' does not match tag version '$version'."
}

$packagingReadme = (Get-Content -Raw -LiteralPath $packagingReadmePath).Replace("`r`n", "`n")
if (-not $packagingReadme.Contains("/DAPP_VERSION=$version")) {
    throw "native/packaging/windows/README.md does not document /DAPP_VERSION=$version."
}
$installerName = Get-ExpectedInstallerName $version
if (-not $packagingReadme.Contains($installerName)) {
    throw "native/packaging/windows/README.md does not name $installerName."
}

# The signer preflight proves the protected secret controls this exact public
# key. Keep its vendored text and the native updater's trust root aligned.
$publicKeyPath = Join-Path $PSScriptRoot 'native-updater-public-key.txt'
$publicKeyText = ((Get-Content -Raw -LiteralPath $publicKeyPath).Replace("`r`n", "`n")).Trim()
$publicKeyLines = @($publicKeyText -split "`n")
if ($publicKeyLines.Count -ne 2) {
    throw 'The vendored native updater public key must have two lines.'
}
$verifySource = (Get-Content -Raw -LiteralPath $verifySourcePath).Replace("`r`n", "`n")
if (-not $verifySource.Contains($publicKeyText)) {
    throw 'The vendored native updater public key does not match src/update/verify.rs.'
}
$keyBytes = [Convert]::FromBase64String($publicKeyLines[1])
if ($keyBytes.Length -ne 42 -or [Text.Encoding]::ASCII.GetString($keyBytes, 0, 2) -cne 'Ed') {
    throw 'The vendored public key is not a 42-byte Ed25519 minisign key.'
}
$keyId = ''
for ($index = 9; $index -ge 2; $index--) {
    $keyId += $keyBytes[$index].ToString('X2')
}
if ($keyId -cne '627893B4C1AF4C8E') {
    throw "The vendored public key id is $keyId, not the native updater's 627893B4C1AF4C8E."
}
if (-not $verifySource.Contains('627893B4C1AF4C8E')) {
    throw 'src/update/verify.rs does not pin the expected native updater key id.'
}

return [pscustomobject]@{
    Version = $version
    Tag = $Tag
    NativeDirectory = $native
    InstallerName = $installerName
    PublicKeyPath = $publicKeyPath
    KeyId = $keyId
}
