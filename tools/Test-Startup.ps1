#Requires -Version 7.0
# Windows GUI smoke test. Each run has its own home and IPC endpoint.
[CmdletBinding()]
param(
    [string]$Exe=(Join-Path $PSScriptRoot '..\target\release\FlashNote.exe'),
    [switch]$RequireLocalRuntime
)
$ErrorActionPreference='Stop'
$exePath=(Resolve-Path -LiteralPath $Exe).Path
Write-Host "Testing $exePath on $([Environment]::OSVersion.VersionString) $([Runtime.InteropServices.RuntimeInformation]::OSArchitecture)"
if ($RequireLocalRuntime) {
    $runtime = (Resolve-Path -LiteralPath (Join-Path (Split-Path -Parent $exePath) 'VCRUNTIME140.dll')).Path
}
$here=Join-Path $PSScriptRoot ('..\.local\startup\'+[guid]::NewGuid().ToString('N'))
$data=[IO.Directory]::CreateDirectory((Join-Path $here 'Data'))
$here=$data.Parent.FullName
$settings=Join-Path $data.FullName 'settings.json'
[IO.File]::WriteAllText($settings,'{"tray":false,"hot":false,"sync":false,"ai":false}')
$first=Join-Path $here 'first.txt'
$second=Join-Path $here '连续打开 2.md'
$third=Join-Path $here 'third.txt'
[IO.File]::WriteAllText($first,'First file')
[IO.File]::WriteAllText($second,'# Second file')
[IO.File]::WriteAllText($third,'Third file')
function Start-FlashTestProcess([string[]]$Parameters) {
    $start=[Diagnostics.ProcessStartInfo]::new($exePath)
    $start.WindowStyle=[Diagnostics.ProcessWindowStyle]::Hidden
    $start.UseShellExecute=$false
    $start.WorkingDirectory=$here
    $start.Environment['FLASHNOTE_HOME']=$here
    foreach($arg in $Parameters) { $start.ArgumentList.Add($arg) }
    [Diagnostics.Process]::Start($start)
}
function Wait-FlashWindow($Process, [string]$Title) {
    $timeout=[Diagnostics.Stopwatch]::StartNew()
    do {
        $Process.Refresh()
        if ($Process.HasExited) {throw "Exited before showing $Title, code $($Process.ExitCode)"}
        if ($Process.MainWindowHandle -ne [IntPtr]::Zero -and $Process.MainWindowTitle.Contains($Title) -and $Process.Responding) {return}
        [Threading.Thread]::Sleep(10)
    } while($timeout.Elapsed.TotalSeconds -lt 12)
    throw "Timed out waiting for $Title. Actual title $($Process.MainWindowTitle)"
}
function Stop-FlashTestWindow($Process) {
    $Process.Refresh()
    if (!$Process.HasExited -and $Process.MainWindowHandle -ne [IntPtr]::Zero) {
        $null=$Process.CloseMainWindow()
    }
    if (!$Process.WaitForExit(8000) -or $Process.ExitCode -ne 0) {
        throw "Isolated test window did not exit cleanly. PID $($Process.Id) in $here"
    }
}
$watch=[Diagnostics.Stopwatch]::StartNew()
$hostProcess=Start-FlashTestProcess @($first)
try {
    Wait-FlashWindow $hostProcess 'first.txt'
    Write-Host "First file window ready after $($watch.ElapsedMilliseconds) ms including process launch."
    if ($RequireLocalRuntime) {
        $modules = $hostProcess.Modules | Where-Object ModuleName -EQ 'VCRUNTIME140.dll'
        if ($runtime -notin $modules.FileName) { throw "Expected the editor to load $runtime" }
        Write-Host "Loaded app-local runtime $runtime."
    }
    $watch.Restart()
    $client=Start-FlashTestProcess @($second)
    if (!$client.WaitForExit(8000) -or $client.ExitCode -ne 0) {throw 'Warm activation failed.'}
    Wait-FlashWindow $hostProcess '连续打开 2.md'
    Write-Host "Warm activation switched title after $($watch.ElapsedMilliseconds) ms."
    $client=Start-FlashTestProcess @('--wait',$third)
    Wait-FlashWindow $hostProcess 'third.txt'
    if ($client.HasExited) {throw 'Wait client returned early.'}
} finally {
    Stop-FlashTestWindow $hostProcess
}
if (!$client.WaitForExit(8000) -or $client.ExitCode -ne 0) {throw 'Wait client did not finish.'}
$hostProcess=Start-FlashTestProcess @($first)
try {
    # Forward a second file during D3D and component initialization.
    [Threading.Thread]::Sleep(60)
    $client=Start-FlashTestProcess @($second)
    if (!$client.WaitForExit(8000) -or $client.ExitCode -ne 0) {throw 'Early activation failed.'}
    Wait-FlashWindow $hostProcess '连续打开 2.md'
} finally {
    Stop-FlashTestWindow $hostProcess
}
$hostProcess=Start-FlashTestProcess @()
try {
    Wait-FlashWindow $hostProcess '连续打开 2.md'
} finally {
    Stop-FlashTestWindow $hostProcess
}
Write-Host 'Passed first show, warm open, --wait, rapid consecutive open, session restore and exit.'
