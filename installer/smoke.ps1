# Windows CI only. Install in a disposable directory with a space in its name.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'Requires a GitHub Actions runner' }

$dir = Join-Path $env:RUNNER_TEMP 'Sonovek smoke'
$setup = (Resolve-Path "dist/Sonovek-$env:APP_VERSION-x64-Setup.exe").Path
$exe = Join-Path $dir 'sonovek.exe'
$silent = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/LOG')

function Invoke-SonovekSetup([string] $File, [string[]] $Options) {
    $process = Start-Process -FilePath $File -ArgumentList $Options -WindowStyle Hidden -PassThru
    if (!$process.WaitForExit(120000)) { throw "Timeout running $File" }
    if ($process.ExitCode -ne 0) { throw "$File exited with $($process.ExitCode)" }
}

Invoke-SonovekSetup $setup ($silent + @('/SP-', "/DIR=""$dir""", '/TASKS=desktopicon'))
if ((Get-Item $exe).VersionInfo.ProductVersion -ne $env:APP_VERSION) { throw 'Incorrect installed version' }
$shortcut = Join-Path ([Environment]::GetFolderPath('DesktopDirectory')) 'Sonovek.lnk'
if (!(Test-Path -LiteralPath $shortcut -PathType Leaf)) { throw 'Installation did not create the requested shortcut' }
Remove-Item -LiteralPath $shortcut
# Exercise the exact update switches with a short-lived parent. Only the
# installed copy in this runner's disposable directory may be stopped here.
$parent = Start-Process -FilePath (Join-Path $PSHOME 'pwsh.exe') -WindowStyle Hidden -PassThru `
    -ArgumentList '-NoProfile -NonInteractive -Command "Start-Sleep -Seconds 4"'
Invoke-SonovekSetup $setup ($silent + @('/SP-', '/NOCLOSEAPPLICATIONS', '/NORESTARTAPPLICATIONS', "/UPDATEPID=$($parent.Id)"))
if (!$parent.HasExited) { throw 'Update did not wait for the old process' }
if (Test-Path -LiteralPath $shortcut) { throw 'Update recreated the deleted desktop shortcut' }
$restarted = Get-Process -Name sonovek -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -eq $exe } | Select-Object -First 1
if (!$restarted) { throw 'The updated Sonovek process did not start' }
$restarted.Kill()
if (!$restarted.WaitForExit(15000)) { throw 'Test process did not exit' }
if ((Get-FileHash $exe).Hash -ne (Get-FileHash 'target/release/sonovek.exe').Hash) { throw 'Incorrect installed binary' }
$uninstaller = Get-ChildItem -LiteralPath $dir -Filter 'unins*.exe' | Select-Object -First 1
if (!$uninstaller) { throw 'Missing uninstaller' }
Invoke-SonovekSetup $uninstaller.FullName $silent
if (Test-Path -LiteralPath $exe) { throw 'Uninstall left the binary behind' }
