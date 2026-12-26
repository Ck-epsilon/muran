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
$licensePath = Join-Path $native 'LICENSE'
$noticesPath = Join-Path $native 'THIRD_PARTY_NOTICES.txt'
$rootLicensePath = Join-Path $RepositoryRoot 'LICENSE'
$installerScriptPath = Join-Path $native 'packaging\windows\installer.nsi'
$packagingReadmePath = Join-Path $native 'packaging\windows\README.md'
$verifySourcePath = Join-Path $native 'src\update\verify.rs'
$nativeWorkflowPath = Join-Path $RepositoryRoot '.github\workflows\native-release.yml'
$disabledLegacyWorkflowPath = Join-Path $RepositoryRoot '.github\workflows\legacy-tauri-release.yml.disabled'
$activeLegacyWorkflowPath = Join-Path $RepositoryRoot '.github\workflows\release.yml'
$noticesGeneratorPath = Join-Path $PSScriptRoot 'New-NativeThirdPartyNotices.ps1'
$noticesSourcesPath = Join-Path $PSScriptRoot 'third-party-license-overrides\SOURCES.json'
foreach ($required in @($manifestPath, $lockPath, $licensePath, $noticesPath, $rootLicensePath, $installerScriptPath, $packagingReadmePath, $verifySourcePath, $nativeWorkflowPath, $disabledLegacyWorkflowPath, $noticesGeneratorPath, $noticesSourcesPath)) {
    if (-not (Test-Path -LiteralPath $required -PathType Leaf)) {
        throw "Required native release input is missing: $required"
    }
}
if (Test-Path -LiteralPath $activeLegacyWorkflowPath -PathType Leaf) {
    throw 'Legacy Tauri release workflow is active again: .github/workflows/release.yml would publish without the adopted LICENSE; keep it disabled and publish only the native channel.'
}
$disabledLegacyWorkflow = (Get-Content -Raw -LiteralPath $disabledLegacyWorkflowPath).Replace("`r`n", "`n")
if (-not $disabledLegacyWorkflow.Contains('tauri-apps/tauri-action')) {
    throw 'The disabled legacy Tauri release workflow must be retained as .github/workflows/legacy-tauri-release.yml.disabled.'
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
if ($nativePackages[0].license_file -cne 'LICENSE') {
    throw "muran-native Cargo metadata must declare license-file = `"LICENSE`"; found '$($nativePackages[0].license_file)'."
}
$licenseBytes = [IO.File]::ReadAllBytes($licensePath)
$rootLicenseBytes = [IO.File]::ReadAllBytes($rootLicensePath)
if ($licenseBytes.Length -ne $rootLicenseBytes.Length -or [Convert]::ToBase64String($licenseBytes) -cne [Convert]::ToBase64String($rootLicenseBytes)) {
    throw "The repository-root LICENSE and native/LICENSE must be byte-identical."
}
$adoptedLicenseSha256 = 'b85ff5ed9853c418c778f9e838d7a454b1b58ead82761670ac037af08d90be6c'
$licenseSha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($licenseBytes)).ToLowerInvariant()
if ($licenseSha256 -cne $adoptedLicenseSha256) {
    throw "The native LICENSE must be the exact adopted MITNC-1.0 bytes (SHA-256 $adoptedLicenseSha256); found $licenseSha256."
}
$licenseText = [Text.Encoding]::UTF8.GetString($licenseBytes)
foreach ($requiredLicenseText in @('MIT + NO CLAUDE License (MITNC-1.0)', 'SPDX-License-Identifier: LicenseRef-MITNC-1.0', 'Copyright (c) 2026 Ck-epsilon')) {
    if (-not $licenseText.Contains($requiredLicenseText)) {
        throw "The native license text is missing required marker: $requiredLicenseText"
    }
}

$noticesBytes = [IO.File]::ReadAllBytes($noticesPath)
$adoptedNoticesSha256 = 'd99f3aa84ee2192131289f3c7ec3824b5363e40038a53a5eb362f5bc0bee564a'
$adoptedNoticesLength = 3048673
$noticesSha256 = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($noticesBytes)).ToLowerInvariant()
if ($noticesBytes.Length -ne $adoptedNoticesLength -or $noticesSha256 -cne $adoptedNoticesSha256) {
    throw "The native third-party notices must be the reviewed candidate (length $adoptedNoticesLength, SHA-256 $adoptedNoticesSha256); found length $($noticesBytes.Length), SHA-256 $noticesSha256. Regenerate them with New-NativeThirdPartyNotices.ps1 and review the change."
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
if ($installerScript.Contains('File "/oname=$INSTDIR\LICENSE.txt" "${LICENSE_FILE}"')) {
    throw 'installer.nsi must stage LICENSE_FILE as LICENSE.txt.new; it must not overwrite the active LICENSE.txt before the executable succeeds.'
}
if (-not $installerScript.Contains('File "/oname=$INSTDIR\LICENSE.txt.new" "${LICENSE_FILE}"')) {
    throw 'installer.nsi must stage LICENSE_FILE as LICENSE.txt.new beside the application.'
}
if (-not $installerScript.Contains('Rename "$INSTDIR\LICENSE.txt.new" "$INSTDIR\LICENSE.txt"')) {
    throw 'installer.nsi must commit the staged LICENSE.txt.new only after the executable and uninstaller succeed.'
}
$uninstallerWriteMarker = 'WriteUninstaller "${UNINSTALLER}"'
$licenseCommitMarker = 'Rename "$INSTDIR\LICENSE.txt.new" "$INSTDIR\LICENSE.txt"'
$uninstallerWriteIndex = $installerScript.IndexOf($uninstallerWriteMarker, [StringComparison]::Ordinal)
$licenseCommitIndex = $installerScript.IndexOf($licenseCommitMarker, [StringComparison]::Ordinal)
if ($uninstallerWriteIndex -lt 0 -or $licenseCommitIndex -le $uninstallerWriteIndex) {
    throw 'installer.nsi must commit the staged LICENSE.txt.new only after WriteUninstaller has succeeded.'
}
if ($installerScript.IndexOf($licenseCommitMarker, $licenseCommitIndex + 1, [StringComparison]::Ordinal) -ge 0) {
    throw 'installer.nsi must contain exactly one committed LICENSE.txt.new rename.'
}
if (-not $installerScript.Contains('Delete "$INSTDIR\LICENSE.txt.previous"')) {
    throw 'installer.nsi must remove its previous LICENSE.txt backup on uninstall.'
}
if (-not $installerScript.Contains('Delete "$INSTDIR\LICENSE.txt"')) {
    throw 'installer.nsi must remove its installed LICENSE.txt on uninstall.'
}
if (-not $installerScript.Contains('!define NOTICES "$INSTDIR\THIRD_PARTY_NOTICES.txt"')) {
    throw 'installer.nsi must define the installed third-party notice path.'
}
if ($installerScript.Contains('File "/oname=${NOTICES}" "${NOTICES_FILE}"')) {
    throw 'installer.nsi must stage NOTICES_FILE as THIRD_PARTY_NOTICES.txt.new; it must not overwrite the active notice before the executable succeeds.'
}
if (-not $installerScript.Contains('File "/oname=${NOTICES}.new" "${NOTICES_FILE}"')) {
    throw 'installer.nsi must stage NOTICES_FILE as THIRD_PARTY_NOTICES.txt.new beside the application.'
}
$noticesCommitMarker = 'Rename "${NOTICES}.new" "${NOTICES}"'
$noticesCommitIndex = $installerScript.IndexOf($noticesCommitMarker, [StringComparison]::Ordinal)
if ($noticesCommitIndex -le $licenseCommitIndex) {
    throw 'installer.nsi must commit staging third-party notices only after the license commit and WriteUninstaller.'
}
if ($installerScript.IndexOf($noticesCommitMarker, $noticesCommitIndex + 1, [StringComparison]::Ordinal) -ge 0) {
    throw 'installer.nsi must contain exactly one committed THIRD_PARTY_NOTICES.txt.new rename.'
}
if (-not $installerScript.Contains('Delete "${NOTICES}.new"')) {
    throw 'installer.nsi must remove its staged third-party notice on failure and uninstall paths.'
}
if (-not $installerScript.Contains('Delete "${NOTICES}.previous"')) {
    throw 'installer.nsi must attempt to remove its previous third-party notice on uninstall.'
}
if (-not $installerScript.Contains('Delete "${NOTICES}"')) {
    throw 'installer.nsi must attempt to remove the installed third-party notice on uninstall.'
}

$nativeWorkflow = (Get-Content -Raw -LiteralPath $nativeWorkflowPath).Replace("`r`n", "`n")
if (-not $nativeWorkflow.Contains("`$licenseFile = Join-Path `$env:GITHUB_WORKSPACE 'native\LICENSE'")) {
    throw 'native-release.yml must resolve LICENSE_FILE from native\LICENSE in the tagged checkout.'
}
if (-not $nativeWorkflow.Contains('"/DLICENSE_FILE=$licenseFile"')) {
    throw 'native-release.yml must pass the resolved LICENSE_FILE to makensis.'
}
if (-not $nativeWorkflow.Contains("`$noticesFile = Join-Path `$env:GITHUB_WORKSPACE 'native\THIRD_PARTY_NOTICES.txt'")) {
    throw 'native-release.yml must resolve NOTICES_FILE from native\THIRD_PARTY_NOTICES.txt in the tagged checkout.'
}
if (-not $nativeWorkflow.Contains('"/DNOTICES_FILE=$noticesFile"')) {
    throw 'native-release.yml must pass the resolved NOTICES_FILE to makensis.'
}
if (-not $nativeWorkflow.Contains('New-NativeThirdPartyNotices.ps1 -Check')) {
    throw 'native-release.yml must recheck the generated third-party notices against locked dependencies before building.'
}

$packagingReadme = (Get-Content -Raw -LiteralPath $packagingReadmePath).Replace("`r`n", "`n")
if (-not $packagingReadme.Contains("/DAPP_VERSION=$version")) {
    throw "native/packaging/windows/README.md does not document /DAPP_VERSION=$version."
}
if (-not $packagingReadme.Contains('/DLICENSE_FILE=')) {
    throw 'native/packaging/windows/README.md does not document /DLICENSE_FILE.'
}
if (-not $packagingReadme.Contains('/DNOTICES_FILE=')) {
    throw 'native/packaging/windows/README.md does not document /DNOTICES_FILE.'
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
