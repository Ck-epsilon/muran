Set-StrictMode -Version Latest

$script:StableVersionPattern = '^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'
$script:LegacyManifestSha256 = 'e5a3e4dfc1643865d6072ad47646f662e4151c083959c8a247f6a779944df787'
$script:NativeTarget = 'windows-x86_64-nsis'

function Assert-StableVersion {
    param([Parameter(Mandatory)][string]$Version)

    if ($Version -cnotmatch $script:StableVersionPattern) {
        throw "Version '$Version' is not strict stable MAJOR.MINOR.PATCH without leading zeros."
    }
}

function Assert-Repository {
    param([Parameter(Mandatory)][string]$Repository)

    $parts = $Repository.Split('/')
    if ($parts.Count -ne 2) {
        throw "Repository '$Repository' is not OWNER/NAME."
    }
    foreach ($part in $parts) {
        if ($part -cnotmatch '^[A-Za-z0-9][A-Za-z0-9_.-]*$') {
            throw "Repository '$Repository' contains an unsupported component."
        }
    }
}

function Get-ExpectedInstallerName {
    param([Parameter(Mandatory)][string]$Version)

    Assert-StableVersion $Version
    return "Muran-Native_${Version}_x64-setup.exe"
}

function Get-ExpectedReleaseUrl {
    param(
        [Parameter(Mandatory)][string]$Repository,
        [Parameter(Mandatory)][string]$Version
    )

    Assert-Repository $Repository
    Assert-StableVersion $Version
    $installerName = Get-ExpectedInstallerName $Version
    return "https://github.com/$Repository/releases/download/native-v$Version/$installerName"
}

function Get-ExpectedReleaseNotes {
    param([Parameter(Mandatory)][string]$Version)

    Assert-StableVersion $Version
    return "幕间原生版 ${Version}。自动更新仅在此原生安装版本中启用；旧 Tauri 版更新源保持不变。"
}

function Get-Sha256Hex {
    param([Parameter(Mandatory)][string]$LiteralPath)

    return (Get-FileHash -LiteralPath $LiteralPath -Algorithm SHA256).Hash.ToLowerInvariant()
}
