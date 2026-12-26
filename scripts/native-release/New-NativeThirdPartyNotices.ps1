[CmdletBinding()]
param(
  [string]$NativeDirectory = (Join-Path $PSScriptRoot '..\..\native'),
  [string]$OutputPath,
  [switch]$Check
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$utf8Strict = [Text.UTF8Encoding]::new($false, $true)
$utf8NoBom = [Text.UTF8Encoding]::new($false)
$licenseNamePattern = '^(LICENSE|LICENCE|COPYING|COPYRIGHT|NOTICES?|UNLICENSE)([._-].*)?$'

$NativeDirectory = [IO.Path]::GetFullPath($NativeDirectory)
if ([string]::IsNullOrWhiteSpace($OutputPath)) {
  $OutputPath = Join-Path $NativeDirectory 'THIRD_PARTY_NOTICES.txt'
}
$OutputPath = [IO.Path]::GetFullPath($OutputPath)

function Get-Sha256Hex([byte[]]$Bytes) {
  return [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData($Bytes)).ToLowerInvariant()
}

function Get-LicenseFiles([string]$Directory) {
  $prefix = $Directory.TrimEnd('\') + '\'
  $relativePaths = [string[]]@(Get-ChildItem -LiteralPath $Directory -File -Recurse |
    Where-Object { $_.Name -match $licenseNamePattern } |
    ForEach-Object { $_.FullName.Substring($prefix.Length).Replace('\', '/') })
  [Array]::Sort($relativePaths, [StringComparer]::Ordinal)
  return @($relativePaths | ForEach-Object {
    [pscustomobject]@{
      RelativePath = $_
      FullName = Join-Path $Directory ($_.Replace('/', '\'))
    }
  })
}

function Read-NormalizedUtf8([string]$Path) {
  $bytes = [IO.File]::ReadAllBytes($Path)
  try {
    $text = $utf8Strict.GetString($bytes)
  } catch {
    throw "License text is not valid UTF-8: $Path"
  }
  if ($text.Length -gt 0 -and $text[0] -eq [char]0xFEFF) {
    $text = $text.Substring(1)
  }
  $text = $text.Replace("`r`n", "`n").Replace("`r", "`n")
  if ([string]::IsNullOrWhiteSpace($text)) {
    throw "License text is empty: $Path"
  }
  return $text.TrimEnd("`n")
}

$cargo = Get-Command cargo -ErrorAction Stop
$manifest = Join-Path $NativeDirectory 'Cargo.toml'
$metadataLines = & $cargo.Source metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc --manifest-path $manifest
if ($LASTEXITCODE -ne 0 -or -not $metadataLines) {
  throw 'cargo metadata failed while constructing the third-party notice inventory'
}
$metadata = ($metadataLines -join "`n") | ConvertFrom-Json
$root = @($metadata.packages | Where-Object { $_.id -eq $metadata.resolve.root }) | Select-Object -First 1
if ($null -eq $root) { throw 'The root muran-native package is missing from cargo metadata' }
if ($root.name -cne 'muran-native') { throw "Unexpected root package: $($root.name)" }

$allPackages = @($metadata.packages | Where-Object { $_.id -ne $metadata.resolve.root })
if ($allPackages.Count -eq 0) { throw 'No external dependencies found' }
$packagesById = @{}
foreach ($package in $allPackages) { $packagesById[$package.id] = $package }
$packageIds = [string[]]@($allPackages | ForEach-Object { $_.id })
[Array]::Sort($packageIds, [StringComparer]::Ordinal)
$packages = @($packageIds | ForEach-Object { $packagesById[$_] })

$overrideDirectory = Join-Path $PSScriptRoot 'third-party-license-overrides'
$sourcesPath = Join-Path $overrideDirectory 'SOURCES.json'
$sources = @(Get-Content -Raw -Encoding utf8 -LiteralPath $sourcesPath | ConvertFrom-Json)
$usedSources = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
$lockBytes = [IO.File]::ReadAllBytes((Join-Path $NativeDirectory 'Cargo.lock'))

$builder = [Text.StringBuilder]::new(4194304)
function Add-Line([string]$Text = '') {
  [void]$builder.Append($Text).Append("`n")
}

Add-Line 'MURAN NATIVE — THIRD-PARTY NOTICES'
Add-Line '===================================='
Add-Line ''
Add-Line ("Application package: {0} {1}" -f $root.name, $root.version)
Add-Line ("Cargo.lock SHA-256: {0}" -f (Get-Sha256Hex $lockBytes))
Add-Line ("Inventory entries: {0}" -f $packages.Count)
Add-Line ''
Add-Line 'This file accompanies the muran-native Windows application. The inventory is'
Add-Line 'generated from the locked Cargo package graph for the Windows x86_64 target'
Add-Line 'using:'
Add-Line ''
Add-Line '  cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc'
Add-Line ''
Add-Line 'It includes normal, build-time and alternative packages in that resolved graph;'
Add-Line 'some resolved alternatives may not be compiled into any particular executable.'
Add-Line 'For every entry, the license expression is reproduced as declared in the crate'
Add-Line 'manifest. The text blocks below are all files whose basename is a license,'
Add-Line 'copying, copyright, notice or unlicense marker (NOTICE or NOTICES), with an'
Add-Line 'optional separator and suffix, anywhere under the locked crates.io source'
Add-Line 'package directories. Paths are relative to each'
Add-Line 'package root. Text is normalized to UTF-8 without a BOM, with CRLF or CR line'
Add-Line 'endings changed to LF; after that normalization the wording is not edited.'
Add-Line ''
Add-Line 'Some crates omit their repository license files from the published archive.'
Add-Line 'For those entries this distribution adds the named upstream files at the exact'
Add-Line 'Git revision recorded by the crate''s .cargo_vcs_info.json; the raw source URL'
Add-Line 'and SHA-256 of each added file are shown with that entry. Those added files and'
Add-Line 'their provenance live in scripts/native-release/third-party-license-overrides/.'
Add-Line ''
Add-Line 'This is a provenance and attribution record, not a legal opinion or a warranty.'
Add-Line 'The Muran application code has its own license; see LICENSE.txt beside the'
Add-Line 'installed program. Third-party components remain under their respective terms.'

$index = 0
foreach ($package in $packages) {
  $index++
  Add-Line ''
  Add-Line ('=' * 88)
  Add-Line ("PACKAGE {0:D3}/{1:D3}: {2} {3}" -f $index, $packages.Count, $package.name, $package.version)
  Add-Line ("License expression (Cargo manifest): {0}" -f $package.license)
  Add-Line ("Repository declared by package: {0}" -f $(if ($package.repository) { $package.repository } else { '(not declared)' }))
  Add-Line ("Cargo source: {0}" -f $(if ($package.source) { $package.source } else { '(local path)' }))

  $packageDirectory = Split-Path -Parent $package.manifest_path
  $files = @(Get-LicenseFiles $packageDirectory)
  $fromUpstream = $false
  if ($files.Count -eq 0) {
    $fromUpstream = $true
    $key = "$($package.name)@$($package.version)"
    $source = @($sources | Where-Object { $_.name -ceq $package.name -and $_.version -ceq $package.version })
    if ($source.Count -ne 1) {
      throw "No unique supplemental license source for $key (found $($source.Count))"
    }
    $source = $source[0]
    [void]$usedSources.Add($key)
    $overridePackageDirectory = Join-Path $overrideDirectory "$($package.name)-$($package.version)"
    if (-not (Test-Path -LiteralPath $overridePackageDirectory -PathType Container)) {
      throw "Missing supplemental license directory for $key"
    }
    $files = @(Get-LicenseFiles $overridePackageDirectory)
    if ($files.Count -eq 0) { throw "No supplemental license files for $key" }
    $expectedNames = [string[]]@($source.files | ForEach-Object { $_.name })
    $actualNames = [string[]]@($files | ForEach-Object { $_.RelativePath })
    [Array]::Sort($expectedNames, [StringComparer]::Ordinal)
    [Array]::Sort($actualNames, [StringComparer]::Ordinal)
    if (($expectedNames -join "`n") -cne ($actualNames -join "`n")) {
      throw "Supplemental license filenames differ from SOURCES.json for $key"
    }
    Add-Line ("License provenance: crate archive omitted license files; exact upstream files at commit {0}" -f $source.commit)
    foreach ($file in $files) {
      $record = @($source.files | Where-Object { $_.name -ceq $file.RelativePath })[0]
      $actualHash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
      if ($actualHash -cne $record.sha256) { throw "Supplemental license hash differs for $key/$($file.RelativePath)" }
      Add-Line ("Supplemental source: {0}" -f $record.url)
    }
  } else {
    Add-Line ("License/notice files in the locked crate archive: {0}" -f (($files | ForEach-Object { $_.RelativePath }) -join ', '))
  }

  foreach ($file in $files) {
    $bytes = [IO.File]::ReadAllBytes($file.FullName)
    $label = if ($fromUpstream) { 'supplied upstream license text' } else { 'crate license text' }
    Add-Line ("----- {0} ({1}; SHA-256 {2}) -----" -f $file.RelativePath, $label, (Get-Sha256Hex $bytes))
    Add-Line (Read-NormalizedUtf8 $file.FullName)
    Add-Line ("----- END {0} -----" -f $file.RelativePath)
  }
}

if ($usedSources.Count -ne $sources.Count) {
  $unused = @($sources | ForEach-Object { "$($_.name)@$($_.version)" } |
    Where-Object { -not $usedSources.Contains($_) })
  throw "Supplemental license sources were not used: $($unused -join ', ')"
}

$text = $builder.ToString()
$newBytes = $utf8NoBom.GetBytes($text)
$newHash = Get-Sha256Hex $newBytes

if ($Check) {
  if (-not (Test-Path -LiteralPath $OutputPath -PathType Leaf)) {
    throw "Third-party notice file is missing: $OutputPath"
  }
  $existingBytes = [IO.File]::ReadAllBytes($OutputPath)
  if ((Get-Sha256Hex $existingBytes) -cne $newHash) {
    throw "Third-party notice file is out of date: $OutputPath"
  }
  Write-Output "THIRD-PARTY NOTICES MATCH: $($packages.Count) entries, $($newBytes.Length) bytes, SHA-256 $newHash"
  return
}

$parent = Split-Path -Parent $OutputPath
if (-not (Test-Path -LiteralPath $parent -PathType Container)) {
  throw "Output directory does not exist: $parent"
}
[IO.File]::WriteAllBytes($OutputPath, $newBytes)
Write-Output "WROTE THIRD-PARTY NOTICES: $($packages.Count) entries, $($newBytes.Length) bytes, SHA-256 $newHash"
