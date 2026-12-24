<#
.SYNOPSIS
    Builds the GitHub release body from reviewed notes for the exact tag and the packaged SHA-256 list.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [string]$Tag,
    [string]$Sha256File = "",
    [string]$OutFile = "",
    [switch]$UpdateChangelog
)

$ErrorActionPreference = "Stop"
if ($Tag -notmatch '^v?(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$') {
    throw "Expected a stable SemVer release tag."
}
if (-not $Tag.StartsWith("v")) { $Tag = "v$Tag" }

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$reviewedFile = Join-Path $repoRoot "packaging/release-notes/$Tag.md"
$reviewed = ""
$utf8 = [System.Text.UTF8Encoding]::new($false)
$parts = @("# Mirra $Tag")

if (Test-Path -LiteralPath $reviewedFile -PathType Leaf) {
    $reviewed = [System.IO.File]::ReadAllText($reviewedFile, $utf8).Trim()
    if ($reviewed -notmatch '(?m)^## English[ \t]*\r?$' -or $reviewed -notmatch '(?m)^## Ti\u1EBFng Vi\u1EC7t[ \t]*\r?$') {
        throw "Release notes must contain both English and Vietnamese sections."
    }
    $parts += $reviewed
} else {
    Write-Warning "No reviewed notes for $Tag. The GitHub release body will contain package information only."
}

$parts += "## Downloads / Tải xuống`n`nChoose a Windows package from Assets. / Chọn gói Windows trong mục Assets."
if ($Sha256File) {
    $sums = [System.IO.File]::ReadAllText((Resolve-Path -LiteralPath $Sha256File).Path).Trim()
    $parts += ('## SHA-256' + "`n`n" + '```text' + "`n" + $sums + "`n" + '```')
}

$body = ($parts -join "`n`n") + "`n"
if ($OutFile) {
    $fullPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutFile)
    $null = [System.IO.Directory]::CreateDirectory((Split-Path -Parent $fullPath))
    [System.IO.File]::WriteAllText($fullPath, $body, $utf8)
} else {
    Write-Output $body
}

if ($UpdateChangelog -and $reviewed) {
    $path = Join-Path $repoRoot 'CHANGELOG.md'
    $existing = if (Test-Path -LiteralPath $path) { [IO.File]::ReadAllText($path, $utf8) } else { "# Changelog`n" }
    if (-not $existing.Contains("## [$Tag]")) {
        $versionHeading = "## [$Tag] - " + [DateTime]::UtcNow.ToString('yyyy-MM-dd')
        $changelogNotes = $reviewed -replace '(?m)^(#{2,5})(?= )', '#$1'
        $marker = $existing.IndexOf("`n## ")
        if ($marker -ge 0) {
            $updated = $existing.Insert($marker + 1, "$versionHeading`n`n$changelogNotes`n`n")
        } else {
            $updated = $existing.TrimEnd() + "`n`n$versionHeading`n`n$changelogNotes`n"
        }
        [IO.File]::WriteAllText($path, $updated, $utf8)
    }
}
