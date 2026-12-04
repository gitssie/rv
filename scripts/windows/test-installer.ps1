$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '../..')
$installers = @(Get-ChildItem dist/*-setup.exe)
if ($installers.Count -ne 1) { throw 'Expected exactly one installer' }
$driveLetter = @('G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W', 'X', 'Y', 'Z') |
    Where-Object { -not (Get-PSDrive -Name $_ -ErrorAction SilentlyContinue) } | Select-Object -First 1
if (-not $driveLetter) { throw 'No free drive letter for the cross-drive installation test' }
$driveRoot = "${driveLetter}:\"
$driveBacking = Join-Path $env:RUNNER_TEMP "RV drive test $([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Force -Path $driveBacking | Out-Null
& subst "${driveLetter}:" $driveBacking
if ($LASTEXITCODE -ne 0) { throw 'Cannot create the installation test drive' }
try {
    # A second drive letter catches assumptions hidden by C-only installation tests.
    $installation = Join-Path $driveRoot "RV install test"
    $arguments = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', "/DIR=`"$installation`"")
    function Install-RV {
        $process = Start-Process -FilePath $installers[0].FullName -ArgumentList $arguments -Wait -PassThru
        if ($process.ExitCode -ne 0) { throw "Installer failed: $($process.ExitCode)" }
        if (-not (Test-Path (Join-Path $installation 'rv.exe'))) { throw 'Installed rv.exe is missing' }
        foreach ($relative in @('registration/vinted/pyproject.toml', 'registration/vinted/uv.lock', 'registration/zxtouch/pyproject.toml', 'registration/vinted/vinted/rv_bridge.py', 'registration/zxtouch/zxtouch/__init__.py')) {
            if (-not (Test-Path (Join-Path $installation $relative) -PathType Leaf)) {
                throw "Installed registration resource is missing: $relative"
            }
        }
    }
    Install-RV
    $data = Join-Path $installation 'data'
    if (-not (Test-Path $data -PathType Container)) { throw 'Data directory must be beside rv.exe' }
    $sentinel = Join-Path $data 'keep-on-upgrade-and-uninstall.txt'
    Set-Content $sentinel 'RV data preservation test' -Encoding utf8
    $hash = (Get-FileHash $sentinel).Hash
    Install-RV
    if ((Get-FileHash $sentinel).Hash -ne $hash) { throw 'Upgrade changed user data' }
    $uninstaller = Join-Path $installation 'unins000.exe'
    $process = Start-Process -FilePath $uninstaller -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "Uninstall failed: $($process.ExitCode)" }
    # Inno's uninstaller may exit before its temporary child finishes cleaning up.
    for ($attempt = 0; $attempt -lt 20 -and (Test-Path (Join-Path $installation 'rv.exe')); $attempt++) { Start-Sleep -Milliseconds 250 }
    if (Test-Path (Join-Path $installation 'rv.exe')) { throw 'Uninstall did not remove program files' }
    if ((Get-FileHash $sentinel).Hash -ne $hash) { throw 'Uninstall removed or changed user data' }
    Write-Host 'Install, same-version upgrade, custom directory and data-preserving uninstall passed.'
} finally {
    & subst "${driveLetter}:" /D
}
