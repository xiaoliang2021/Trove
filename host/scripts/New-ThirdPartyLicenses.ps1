[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('x86_64-pc-windows-msvc', 'aarch64-pc-windows-msvc')][string]$Target,
    [Parameter(Mandatory)][string]$OutputPath
)

# Inventories the third-party crates linked into cliphost-app.exe and
# cliphost-mcp.exe. Reads the locked workspace graph only; no network access and
# no license text is fetched, so the package build stays offline-reproducible.
$ErrorActionPreference = 'Stop'
$manifest = Join-Path $PSScriptRoot '../Cargo.toml'
$raw = & cargo metadata --locked --manifest-path $manifest --format-version 1 --filter-platform $Target
if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed while collecting third-party licenses.' }
$metadata = ($raw -join "`n") | ConvertFrom-Json
$packages = @{}
foreach ($package in $metadata.packages) { $packages[[string]$package.id] = $package }
$nodes = @{}
foreach ($node in $metadata.resolve.nodes) { $nodes[[string]$node.id] = $node }
$workspace = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
foreach ($id in $metadata.workspace_members) { [void]$workspace.Add([string]$id) }
$roots = @($metadata.packages | Where-Object {
    $_.name -cin @('cliphost-gpui', 'cliphost-mcp') -and $workspace.Contains([string]$_.id)
})
if ($roots.Count -ne 2) { throw 'Expected the GPUI host and MCP server workspace packages.' }
$seen = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
$pending = [Collections.Generic.Stack[string]]::new()
foreach ($root in $roots) { $pending.Push([string]$root.id) }
while ($pending.Count -gt 0) {
    $id = $pending.Pop()
    if (!$seen.Add($id)) { continue }
    $node = $nodes[$id]
    if (!$node) { continue }
    foreach ($dependency in $node.deps) {
        $dependencyId = [string]$dependency.pkg
        if ($dependencyId) { $pending.Push($dependencyId) }
    }
}
$rows = @(foreach ($id in $seen) {
    if ($workspace.Contains($id)) { continue }
    $package = $packages[$id]
    if (!$package) { continue }
    $license = [string]$package.license
    if (!$license) {
        $license = if ($package.license_file) { 'See license file in crate' } else { 'UNKNOWN' }
    }
    [pscustomobject]@{
        Name = [string]$package.name
        Version = [string]$package.version
        License = $license
        Repository = [string]$package.repository
    }
})
$rows = @($rows | Sort-Object Name, Version)
if ($rows.Count -lt 10) { throw 'Third-party license inventory is unexpectedly small.' }
$lines = [Collections.Generic.List[string]]::new()
$lines.Add('ClipHost (eaclip) - third-party Rust dependency inventory')
$lines.Add('')
$lines.Add("Target: $Target")
$lines.Add('Covered executables: cliphost-app.exe, cliphost-mcp.exe')
$lines.Add('')
$lines.Add('Generated from the locked workspace dependency graph. Each entry records the')
$lines.Add('declared licence expression of the crate; the complete licence text ships')
$lines.Add('with the crate itself and is available from its repository or crates.io.')
$lines.Add('')
$lines.Add(('{0,-42} {1,-12} {2}' -f 'CRATE', 'VERSION', 'LICENSE | REPOSITORY'))
foreach ($row in $rows) {
    $repository = if ($row.Repository) { " | $($row.Repository)" } else { '' }
    $lines.Add(('{0,-42} {1,-12} {2}{3}' -f $row.Name, $row.Version, $row.License, $repository))
}
$directory = [IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($OutputPath))
if (!(Test-Path -LiteralPath $directory)) { New-Item -ItemType Directory -Path $directory | Out-Null }
[IO.File]::WriteAllLines($OutputPath, $lines, [Text.UTF8Encoding]::new($false))
