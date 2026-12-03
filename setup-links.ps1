# Creates the local links to the shared ODIN configs/assets that gsp_server needs.
# Run from gsp_server:  .\setup-links.ps1   (idempotent, junctions need no admin rights)
# Expects the sibling layout:  ODIN_experimental/{gsp_server, odin-rs, assets}

$ErrorActionPreference = "Stop"
$gsp = $PSScriptRoot
$odin = Split-Path $gsp -Parent

$links = @(
    @{ Link = "configs\odin_server";  Target = "$odin\odin-rs\odin_server\configs" },
    @{ Link = "configs\odin_cesium";  Target = "$odin\odin-rs\odin_cesium\configs" },
    @{ Link = "assets\odin_server";   Target = "$odin\assets\odin_server" },
    @{ Link = "assets\odin_cesium";   Target = "$odin\assets\odin_cesium" }
)

foreach ($l in $links) {
    $path = Join-Path $gsp $l.Link
    if (-not (Test-Path $l.Target)) {
        throw "missing source: $($l.Target). Copy the shared ODIN 'assets' folder into $odin (see WINDOWS_SETUP.md) and re-run."
    }
    if (Test-Path $path) {
        $item = Get-Item $path -Force
        if ($item.LinkType -eq "Junction") { Write-Host "ok      $($l.Link)"; continue }
        throw "$path exists and is not a junction; move it away and re-run"
    }
    New-Item -ItemType Junction -Path $path -Target $l.Target | Out-Null
    Write-Host "linked  $($l.Link) -> $($l.Target)"
}
