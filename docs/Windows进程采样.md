# Windows 进程采样

[Measure-Windows.ps1](../tools/Measure-Windows.ps1) 读取正在运行的单个进程。脚本不启动 FlashNote，不切换窗口，也不发送按键或滚动事件。使用 Windows 和 PowerShell 7。

## 复现

先在仓库根目录查看已启动的测试进程。多个便携实例同名时，用启动时间和窗口标题核对目标。下列示例中的 PID 仅用于说明，复测时换成实际值。

```powershell
Get-Process -Name FlashNote | Select-Object Id, StartTime, MainWindowTitle

pwsh -NoProfile -File .\tools\Measure-Windows.ps1 -Pid 21624 -WarmupSeconds 30 -SampleSeconds 60 -IntervalMs 500 -OutputPrefix .local/idle
pwsh -NoProfile -File .\tools\Measure-Windows.ps1 -Pid 30964 -WarmupSeconds 0 -SampleSeconds 300 -IntervalMs 500 -OutputPrefix .local/reading
```

- 空白基线只开一个空白标签，关闭自动同步、预览与模型调用。预热结束后再取 CPU 基线。
- 大文件测量时记录打开的标签、文件大小、索引进度和交互方式。测单个文件连续滚动时，只保留该文件，并在采样期间实际操作滚动。
- `-OutputPrefix` 决定 CSV 和 JSON 的文件名前缀。也可分别提供 `-CsvPath` 和 `-JsonPath`。省略其中一个时，脚本沿用另一个文件的目录和主文件名。默认拒绝覆盖已有结果，明确需要替换时加 `-Force`。
- 若进程中途退出或计数器报错，脚本会保留已取得的样本并给出警告。没有可用样本时会报错。报告中只有 `Completion` 为 `Completed` 才表示完成采样时段。

## 指标口径

脚本通过 Windows PDH 读取 `Process` 性能对象。每次采集先匹配 `ID Process`，再按同一批结果中的行号和实例名取其他计数器。这样可以区分同名进程，并处理运行中实例序号变化的情况。脚本保留原进程句柄，遇到目标退出即停止。CSV 中每行对应一个时间点，JSON 另含采样参数、完成状态、各指标的算术平均值和按最近秩计算的 P50、P95、最小值、最大值。时间戳使用 UTC，1 MiB 等于 1,048,576 字节。

| 字段 | 来源与含义 |
| --- | --- |
| `PrivateWorkingSetMiB` | `Working Set - Private`，仅当前进程使用的驻留物理内存。用于评估私有工作集目标。 |
| `WorkingSetMiB` | `Working Set`，包含共享页面的总驻留物理内存。 |
| `PrivateCommitMiB` | `Private Bytes`，进程的私有提交量，包含当前未驻留的页面。 |
| `CpuOneCorePercent` | `% Processor Time` 原始计数两次差值除以同期时间基数差值，再乘 100。100% 表示占用一个逻辑处理器，多个线程并行时可以超过 100%。 |
| `CpuPercent` | 上述单核口径除以系统逻辑处理器数量，用于报告整机 CPU 占比。 |
| `Threads`、`Handles` | 进程线程数和句柄数。 |

检查导出的时段、样本数与结果。复测时请使用新文件名前缀，保留前一组作为比较基线。

```powershell
$report = Get-Content -LiteralPath .local/idle.json -Raw | ConvertFrom-Json
$rows = @(Import-Csv -LiteralPath .local/idle.csv)
$report | Select-Object ProcessId, StartUtc, ElapsedSeconds, Completion, SampleCount, MissedIntervals
$report.Summary.PrivateWorkingSetMiB
$report.Summary.CpuPercent
if ($report.Completion -ne 'Completed' -or $report.SampleCount -ne $rows.Count) {
    throw '采样未完成或输出样本数不一致'
}
```

## 2026 年 12 月 17 日实测

测试机运行 Windows x64，系统内部版本 26200，逻辑处理器 16 个，PowerShell 7.7。采样对象是两个隔离便携实例。空白实例额外预热 30 秒，阅读实例在开始采样前已打开 Markdown、1 GiB 日志和 10 GiB 日志三个标签。两组间隔均为 500 毫秒。

| 测量项 | 单空白标签 | 阅读窗口，三个标签 |
| --- | ---: | ---: |
| 进程 PID | 21624 | 30964 |
| 采样时长 | 60.0267 秒 | 300.0216 秒 |
| 样本数 | 120 | 600 |
| 跳过的采样间隔 | 0 | 0 |
| 私有工作集均值 | 17.6540 MiB | 33.0141 MiB |
| 私有工作集 P95 | 17.7305 MiB | 35.1641 MiB |
| 私有工作集观测峰值 | 17.7656 MiB | 36.9883 MiB |
| 总工作集均值 | 74.6637 MiB | 95.6487 MiB |
| 私有提交量均值 | 76.6677 MiB | 97.4118 MiB |
| 整机 CPU 均值 | 0.0846% | 0.2407% |
| 单核口径 CPU 均值 | 1.3541% | 3.8518% |

空白页的私有工作集观测峰值低于 80 MiB，整机 CPU 均值低于 0.5%。本次阅读窗口的私有工作集均值比空白页高 15.3601 MiB。两份 CSV 的样本数、进程 ID、私有工作集字节值和 CPU 读数均已逐行对照 JSON。

另在当地时间 19:53:24（UTC+8）读取一次 Windows GPU 进程内存计数器。空白进程专用显存为 52.7422 MiB、共享显存为 0.9375 MiB。阅读进程分别为 56.8359 MiB 和 2.5703 MiB。这是一组瞬时快照，不能推算整个时段的显存峰值。

```powershell
Get-CimInstance -ClassName Win32_PerfRawData_GPUPerformanceCounters_GPUProcessMemory |
    Where-Object { $_.Name -match '^pid_(21624|30964)_' } |
    Select-Object Name, DedicatedUsage, SharedUsage, TotalCommitted
```

## 适用范围

本次数据描述已打开文件的进程在采样时段内的资源使用量。脚本没有记录输入或帧时序，无法据此确认连续滚动五分钟、冷启动首屏时间、帧耗时、搜索首条命中时间或关闭标签后的内存回收。阅读窗口同时打开三个标签，还需单独验证仅打开 10 GiB 日志时的持续滚动。采样间隔内的短暂峰值可能未被捕获。未单测托盘待机占用。
