#Requires -Version 7.0
<#
.SYNOPSIS
Measure one running Windows process without interacting with its window.
.EXAMPLE
pwsh -NoProfile -File .\tools\Measure-Windows.ps1 -Pid 1234 -WarmupSeconds 30 -SampleSeconds 60 -IntervalMs 500 -OutputPrefix .local\idle
.DESCRIPTION
The CSV contains individual observations. JSON adds the counter definitions,
identity, timing, summary and the same observations. Working Set - Private
is resident memory. Private Bytes measures private committed memory separately.
The script never starts, activates, suspends or stops the monitored process.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][Alias('Pid', 'ProcessId')][ValidateRange(1,2147483647)]
    [int]$TargetPid,
    [Alias('Warmup')][ValidateRange(0,86400)][double]$WarmupSeconds = 5,
    [Alias('DurationSeconds', 'Duration')][ValidateRange(0.05,86400)][double]$SampleSeconds = 30,
    [Alias('IntervalMilliseconds')][ValidateRange(50,60000)][int]$IntervalMs = 500,
    [string]$OutputPrefix,
    [string]$CsvPath,
    [string]$JsonPath,
    [switch]$Force
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Windows PDH counters are required.' }
$sampleGoal = [int][math]::Ceiling(1000 * $SampleSeconds / $IntervalMs)
if ($sampleGoal -gt 200000) { throw 'Increase IntervalMs to keep the sample count under 200,001.' }
$process = Get-Process -Id $TargetPid -ErrorAction Stop
# Pin this process object so PID reuse cannot silently change the target.
$null = $process.Handle
$started = $process.StartTime.ToUniversalTime().ToString('o')
$name = $process.ProcessName

if (-not $OutputPrefix) {
    if ($CsvPath -and -not $JsonPath) { $JsonPath = [IO.Path]::ChangeExtension($CsvPath, '.json') }
    elseif ($JsonPath -and -not $CsvPath) { $CsvPath = [IO.Path]::ChangeExtension($JsonPath, '.csv') }
    elseif (-not $CsvPath -and -not $JsonPath) { $OutputPrefix = 'measure-{0}-{1}' -f $TargetPid, [datetime]::UtcNow.ToString('yyyyMMdd-HHmmssfff') }
}
if (-not $CsvPath) { $CsvPath = "$OutputPrefix.csv" }
if (-not $JsonPath) { $JsonPath = "$OutputPrefix.json" }
$CsvPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($CsvPath)
$JsonPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($JsonPath)
if ($CsvPath -eq $JsonPath) { throw 'CSV and JSON must use distinct paths.' }
foreach ($path in @($CsvPath,$JsonPath)) {
    if ((Test-Path -LiteralPath $path) -and -not $Force) { throw "Output exists. Choose a new path or specify -Force. $path" }
    $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
}

# PdhAddEnglishCounter works on localized Windows installations. Resolve the
# instance by ID Process in every query, since e.g. pwsh#2 can become pwsh#1.
if (-not ('FlashNote.Measure.ProcessCounters' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
namespace FlashNote.Measure {
    public sealed class ProcessCounters : IDisposable {
        [DllImport("pdh.dll", CharSet = CharSet.Unicode)]
        static extern uint PdhOpenQueryW(string source, IntPtr data, out IntPtr query);
        [DllImport("pdh.dll", CharSet = CharSet.Unicode)]
        static extern uint PdhAddEnglishCounterW(IntPtr query, string path, IntPtr data, out IntPtr counter);
        [DllImport("pdh.dll")] static extern uint PdhCollectQueryData(IntPtr query);
        [DllImport("pdh.dll")] static extern uint PdhCloseQuery(IntPtr query);
        [DllImport("pdh.dll", CharSet = CharSet.Unicode)]
        static extern uint PdhGetRawCounterArrayW(IntPtr counter, ref uint bytes, out uint count, IntPtr buffer);
        [DllImport("kernel32.dll")] static extern uint GetActiveProcessorCount(ushort group);
        [StructLayout(LayoutKind.Sequential)]
        struct Value {
            public uint Status;
            public uint TimeStampLow, TimeStampHigh;
            public long First, Second;
            public uint MultiCount;
        }
        [StructLayout(LayoutKind.Sequential)]
        struct Item { public IntPtr Name; public Value Data; }
        const uint MoreData = 0x800007D2;
        readonly string[] labels = { "ID Process", "Working Set - Private", "Working Set",
            "Private Bytes", "% Processor Time", "Thread Count", "Handle Count" };
        readonly IntPtr[] handles;
        IntPtr query;
        Value previousCpu;
        public readonly int LogicalProcessors = (int)GetActiveProcessorCount(0xffff);
        static void Check(uint code, string operation) {
            if (code != 0) throw new InvalidOperationException(operation + " failed (PDH 0x" + code.ToString("X8") + ")");
        }
        public ProcessCounters(string name) {
            Check(PdhOpenQueryW(null, IntPtr.Zero, out query), "Open query");
            try {
                string pattern = System.Text.RegularExpressions.Regex.IsMatch(name, @"^[\w.-]+$") ? name+"*" : "*";
                handles = new IntPtr[labels.Length];
                for (int i=0; i<labels.Length; i++) {
                    string path = @"\Process(" + pattern + @")\" + labels[i];
                    Check(PdhAddEnglishCounterW(query, path, IntPtr.Zero, out handles[i]), path);
                }
            } catch { Dispose(); throw; }
        }
        public void Dispose() {
            if (query != IntPtr.Zero) { PdhCloseQuery(query); query=IntPtr.Zero; }
        }
        // Duplicate process names can have identical szName values. Match the
        // PID's row ordinal in a single PDH collection as well as its name.
        Item Match(int index, int pid, ref int ordinal, ref string instance) {
            uint bytes=0,count;
            var code=PdhGetRawCounterArrayW(handles[index],ref bytes,out count,IntPtr.Zero);
            if (code!=MoreData) Check(code,labels[index]);
            IntPtr buffer = Marshal.AllocHGlobal(checked((int)bytes));
            try {
                Check(PdhGetRawCounterArrayW(handles[index],ref bytes,out count,buffer),labels[index]);
                int size=Marshal.SizeOf<Item>();
                for (int n=0;n<count;n++) {
                    var item = Marshal.PtrToStructure<Item>(IntPtr.Add(buffer,n*size));
                    if (item.Data.Status>1) continue; // accept VALID_DATA and NEW_DATA
                    string current = Marshal.PtrToStringUni(item.Name);
                    if (index==0 ? item.Data.First==pid : n==ordinal && current==instance) {
                        ordinal=n;
                        instance=current;
                        return item;
                    }
                }
                throw new InvalidOperationException("No valid " + labels[index] + " for process " + pid);
            } finally { Marshal.FreeHGlobal(buffer); }
        }
        public void Prime(int pid) {
            Check(PdhCollectQueryData(query),"Collect baseline");
            string instance=null;
            int ordinal=-1;
            Match(0,pid,ref ordinal,ref instance);
            previousCpu=Match(4,pid,ref ordinal,ref instance).Data;
        }
        public double[] Read(int pid) {
            Check(PdhCollectQueryData(query),"Collect counters");
            string instance=null;
            int ordinal=-1;
            Match(0,pid,ref ordinal,ref instance);
            var result = new double[handles.Length - 1];
            for (int i=1;i<handles.Length;i++) {
                var raw=Match(i,pid,ref ordinal,ref instance).Data;
                if (i!=4) { result[i-1]=raw.First; continue; }
                // PERF_100NSEC_TIMER. Associate both samples with the PID before
                // computing a rate: a process name suffix can change between reads.
                long ticks=raw.First-previousCpu.First, wall=raw.Second-previousCpu.Second;
                if (wall<=0 || ticks<0) throw new InvalidOperationException("Invalid CPU time delta");
                result[i-1]=100d*ticks/wall;
                previousCpu=raw;
            }
            return result;
        }
    }
}
'@
}

function Get-FlashMetricSummary {
    param([double[]]$Values)
    if ($Values.Count -eq 0) { return $null }
    [array]::Sort($Values)
    $stats = $Values | Measure-Object -Average
    [ordered]@{
        Min = $Values[0]
        Mean = [math]::Round($stats.Average, 4)
        P50 = $Values[[int][math]::Ceiling($Values.Count * 0.50)-1]
        P95 = $Values[[int][math]::Ceiling($Values.Count * 0.95)-1]
        Max = $Values[-1]
    }
}

$rows = [Collections.Generic.List[object]]::new()
$reason = 'Completed'
$query = [FlashNote.Measure.ProcessCounters]::new($name)
$logical = $query.LogicalProcessors
try {
    $warmupStart = [datetime]::UtcNow
    if ($WarmupSeconds -gt 0) { Start-Sleep -Milliseconds ([int][math]::Round($WarmupSeconds*1000)) }
    if ($process.HasExited) { throw 'Target exited during warm-up.' }
    $query.Prime($TargetPid)
    $start = [datetime]::UtcNow
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $deadlineMs = 1000 * $SampleSeconds
    $nextMs = [math]::Min([double]$IntervalMs, $deadlineMs)
    while ($true) {
        $remaining = $nextMs - $timer.Elapsed.TotalMilliseconds
        if ($remaining -gt 0) { Start-Sleep -Milliseconds ([int][math]::Ceiling($remaining)) }
        if ($process.HasExited) { $reason = 'ProcessExited'; break }
        try { $snapshot = $query.Read($TargetPid) }
        catch {
            if ($process.HasExited) { $reason = 'ProcessExited' }
            else { $reason = "CounterError $($_.Exception.Message)" }
            break
        }
        if ($process.HasExited) { $reason = 'ProcessExited'; break }
        $elapsed = $timer.Elapsed.TotalMilliseconds
        $rows.Add([pscustomobject][ordered]@{
            Utc = [datetime]::UtcNow.ToString('o')
            ElapsedMs = [math]::Round($elapsed, 3)
            ProcessId = $TargetPid
            PrivateWorkingSetBytes = [long]$snapshot[0]
            PrivateWorkingSetMiB = [math]::Round($snapshot[0]/1MB, 4)
            WorkingSetBytes = [long]$snapshot[1]
            WorkingSetMiB = [math]::Round($snapshot[1]/1MB, 4)
            PrivateCommitBytes = [long]$snapshot[2]
            PrivateCommitMiB = [math]::Round($snapshot[2]/1MB, 4)
            CpuPercent = [math]::Round($snapshot[3]/$logical, 5)
            CpuOneCorePercent = [math]::Round($snapshot[3], 5)
            Threads = [int]$snapshot[4]
            Handles = [int]$snapshot[5]
        })
        if ($nextMs -ge $deadlineMs -or $elapsed -ge $deadlineMs) { break }
        $nextMs = [math]::Min($deadlineMs, ([math]::Floor($elapsed/$IntervalMs)+1)*$IntervalMs)
    }
    $timer.Stop()
} finally {
    $query.Dispose()
    $process.Dispose()
}
if ($rows.Count -eq 0) { throw "No performance samples were captured. $reason" }
$summary = [ordered]@{}
foreach ($metric in @('PrivateWorkingSetMiB','WorkingSetMiB','PrivateCommitMiB','CpuPercent','CpuOneCorePercent','Threads','Handles')) {
    $summary[$metric] = Get-FlashMetricSummary -Values $rows.$metric
}
$report = [ordered]@{
    ProcessId = $TargetPid
    ProcessName = $name
    ProcessStartedUtc = $started
    LogicalProcessors = $logical
    Source = 'Windows PDH Process counters, instance matched by ID Process'
    Definitions = [ordered]@{
        PrivateWorkingSetBytes = 'Working Set - Private (resident, unshared)'
        WorkingSetBytes = 'Working Set (all resident pages)'
        PrivateCommitBytes = 'Private Bytes (private commit)'
        CpuOneCorePercent = '% Processor Time (100 = one logical processor)'
        CpuPercent = '% Processor Time divided by system logical processor count'
        Summary = 'Arithmetic mean and nearest-rank percentiles over samples. 1 MiB = 1048576 bytes.'
    }
    WarmupStartUtc = $warmupStart.ToString('o')
    WarmupSeconds = $WarmupSeconds
    StartUtc = $start.ToString('o')
    RequestedSeconds = $SampleSeconds
    ElapsedSeconds = [math]::Round($timer.Elapsed.TotalSeconds, 4)
    IntervalMs = $IntervalMs
    Completion = $reason
    SampleCount = $rows.Count
    MissedIntervals = [math]::Max(0,$sampleGoal-$rows.Count)
    Summary = $summary
    Samples = $rows
}
$rows | Export-Csv -LiteralPath $CsvPath -Encoding utf8 -NoClobber:(-not $Force)
$report | ConvertTo-Json -Depth 7 | Set-Content -LiteralPath $JsonPath -Encoding utf8
$report.Remove('Samples')
[pscustomobject]$report
if ($reason -ne 'Completed') { Write-Warning "Partial measurements saved. $reason" }
