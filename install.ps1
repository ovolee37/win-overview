# Installiert win-overview nach "C:\Program Files" und startet es bei der Anmeldung mit Adminrechten.
# Nach jedem "cargo build --release" erneut ausführen. Deinstallieren: install.ps1 -Uninstall
param([switch]$Uninstall, [string]$User = "$env:USERDOMAIN\$env:USERNAME", [string]$Log)
$ErrorActionPreference = 'Stop'
# Im heruntergeladenen Paket liegt das Programm daneben, sonst wurde es selbst gebaut.
$source = Join-Path $PSScriptRoot 'win-overview.exe'
if (-not (Test-Path $source)) { $source = Join-Path $PSScriptRoot 'target\release\win-overview.exe' }
$dir = Join-Path $env:ProgramFiles 'win-overview'
$exe = Join-Path $dir 'win-overview.exe'

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    $a = "-NoProfile -ExecutionPolicy Bypass -File `"$PSCommandPath`" -User `"$User`""
    if ($Uninstall) { $a += ' -Uninstall' }
    if ($Log) { $a += " -Log `"$Log`"" }
    $p = Start-Process powershell.exe -ArgumentList $a -Verb RunAs -WindowStyle Hidden -Wait -PassThru
    exit $p.ExitCode
}

try {
    if (-not $Uninstall -and -not (Test-Path $source)) { throw 'win-overview.exe fehlt. Zuerst bauen: cargo build --release' }
    # Laufende Instanz beenden und kurz warten
    Get-Process win-overview -ErrorAction SilentlyContinue | ForEach-Object {
        $file = if (Test-Path $exe) { $exe } else { $source }
        Start-Process $file -ArgumentList '--quit' -Wait
        if (-not $_.WaitForExit(5000)) { throw 'Die laufende Instanz ließ sich nicht beenden.' }
    }
    if ($Uninstall) {
        Unregister-ScheduledTask -TaskName win-overview -Confirm:$false -ErrorAction SilentlyContinue
        if (Test-Path $exe) { Remove-Item $exe; Remove-Item $dir }
    } else {
        New-Item -ItemType Directory -Force $dir | Out-Null
        Copy-Item $source $exe -Force
        Unblock-File $exe # sonst kann Windows den Start der heruntergeladenen Datei anhalten
        $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
            -ExecutionTimeLimit ([TimeSpan]::Zero) -MultipleInstances IgnoreNew -Priority 4
        Register-ScheduledTask -TaskName win-overview -Force -Settings $settings `
            -Action (New-ScheduledTaskAction -Execute "`"$exe`"") `
            -Trigger (New-ScheduledTaskTrigger -AtLogOn -User $User) `
            -Principal (New-ScheduledTaskPrincipal -UserId $User -LogonType Interactive -RunLevel Highest) | Out-Null
        Start-ScheduledTask -TaskName win-overview
    }
    if ($Log) { 'OK' | Set-Content $Log }
} catch {
    if ($Log) { "$_" | Set-Content $Log }
    Write-Error $_
    exit 1
}
