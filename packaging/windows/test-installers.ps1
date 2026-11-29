param(
    [string]$Iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
)

$ErrorActionPreference = 'Stop'
$testRoot = Join-Path ([System.IO.Path]::GetTempPath()) "OxyBrush Installer $([Guid]::NewGuid())"
$source = New-Item -ItemType Directory (Join-Path $testRoot 'source') -Force
# The smoke test exercises setup, upgrades and removal without packaging a full app build.
Copy-Item "$env:SystemRoot\System32\where.exe" (Join-Path $source.FullName 'oxybrush.exe')

function Build-Setup([string]$Version, [switch]$Beta) {
    $compilerArgs = @("/DAppVersion=$Version", "/DSourceDir=$($source.FullName)", "/O$testRoot")
    if ($Beta) { $compilerArgs += '/DBetaChannel=1' }
    & $Iscc @compilerArgs 'packaging\windows\oxybrush.iss'
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed for $Version" }
}

function Invoke-Setup([string]$Version, [string]$Folder, [string]$Label, [switch]$Conflict) {
    $setup = Join-Path $testRoot "OxyBrush-$Version-windows-x86_64-setup.exe"
    $log = Join-Path $testRoot "$Label.log"
    $setupArgs = @('/CURRENTUSER', '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-',
              '/TASKS=associate,desktopicon', "/LOG=`"$log`"")
    if ($Folder) { $setupArgs += "/DIR=`"$Folder`"" }
    $code = (Start-Process -FilePath $setup -ArgumentList $setupArgs -Wait -PassThru).ExitCode
    if ($Conflict) {
        if ($code -ne 7 -or (Get-Content -Raw $log) -notmatch 'This folder contains another OxyBrush installation') {
            Get-Content $log
            throw "Setup failed to reject a different edition in $Folder"
        }
    } elseif ($code -ne 0) {
        Get-Content $log
        throw "$Label setup exited with $code"
    }
}

function Assert-Path([string]$Path, [bool]$Present = $true) {
    if ((Test-Path -LiteralPath $Path) -ne $Present) {
        throw "Unexpected presence of ${Path} (expected $Present)"
    }
}

function Assert-Installation($Edition, [string]$Version, [bool]$Present = $true) {
    Assert-Path (Join-Path $Edition.Folder $Edition.Exe) $Present
    Assert-Path (Join-Path $Edition.Folder 'unins000.exe') $Present
    $key = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$($Edition.Id)_is1"
    $association = "HKCU:\Software\Classes\$($Edition.ProgId)\shell\open\command"
    $menu = Join-Path ([Environment]::GetFolderPath('Programs')) "$($Edition.Name).lnk"
    $desktop = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) "$($Edition.Name).lnk"
    foreach ($path in @($key, $association, $menu, $desktop)) {
        Assert-Path $path $Present
    }
    if ($Present) {
        $entry = Get-ItemProperty -LiteralPath $key
        if ($entry.DisplayName -ne "$($Edition.Name) $Version" -or $entry.DisplayVersion -ne $Version) {
            throw "Unexpected installed app entry $($entry.DisplayName) / $($entry.DisplayVersion)"
        }
        $target = Join-Path $Edition.Folder $Edition.Exe
        $shell = New-Object -ComObject WScript.Shell
        if ($shell.CreateShortcut($menu).TargetPath -ne $target -or
            (Get-Item -LiteralPath $association).GetValue('') -ne "`"$target`" `"%1`"") {
            throw "Launchers for $($Edition.Name) do not point at $target"
        }
    }
}

$stable = @{ Name = 'OxyBrush'; Folder = (Join-Path $testRoot 'Stable custom folder'); Exe = 'oxybrush.exe';
             Id = '{66DE57B5-04C1-4FDB-93CD-ED8EAEA50F14}'; ProgId = 'OxyBrush.Project' }
$beta = @{ Name = 'OxyBrush Beta'; Folder = (Join-Path $testRoot 'Beta custom folder'); Exe = 'oxybrush-beta.exe';
           Id = '{D90749BA-5889-4C51-BAB3-B61DBBDDEA90}'; ProgId = 'OxyBrushBeta.Project' }

Build-Setup '4.2.2'
Build-Setup '4.2.3'
Build-Setup '5.0.0-beta.2' -Beta
Build-Setup '5.0.0-beta.3' -Beta
Invoke-Setup '4.2.2' $stable.Folder 'stable-install'
Invoke-Setup '5.0.0-beta.2' $stable.Folder 'beta-over-stable' -Conflict
Invoke-Setup '5.0.0-beta.2' $beta.Folder 'beta-install'
Invoke-Setup '4.2.2' $beta.Folder 'stable-over-beta' -Conflict
Assert-Installation $stable '4.2.2'
Assert-Installation $beta '5.0.0-beta.2'

Invoke-Setup '4.2.3' '' 'stable-upgrade'
Assert-Installation $stable '4.2.3'
Invoke-Setup '5.0.0-beta.3' '' 'beta-upgrade'
Assert-Installation $beta '5.0.0-beta.3'
$uninstall = Join-Path $beta.Folder 'unins000.exe'
$code = (Start-Process -FilePath $uninstall -ArgumentList '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART' -Wait -PassThru).ExitCode
if ($code -ne 0) { throw "Beta uninstall exited with $code" }
Assert-Installation $beta '' $false
Assert-Installation $stable '4.2.3'
