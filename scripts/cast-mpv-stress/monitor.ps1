# Sample only the requested process trees. Never collect command lines or window titles.
param([string]$Manifest)
$ErrorActionPreference = "Stop"
$roots = Get-Content -Raw -LiteralPath $Manifest | ConvertFrom-Json -AsHashtable
$gpu = [Diagnostics.PerformanceCounterCategory]::new('GPU Engine')
$disk = [Diagnostics.PerformanceCounter]::new('PhysicalDisk','Disk Write Bytes/sec','_Total')
$clock = [Diagnostics.Stopwatch]::StartNew()
while ($clock.Elapsed.TotalSeconds -lt 150) {
    $start = $clock.ElapsedMilliseconds
    $all = Get-CimInstance Win32_Process -Filter "Name='SorotteCast.exe' OR Name='msedgewebview2.exe' OR Name='mpv.exe'"
    $time = [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()
    $tree = @{}
    foreach ($proc in $all) { $tree[[int]$proc.ProcessId] = $proc }
    $measured = @{}
    foreach ($id in $tree.Keys) {
        $cur = $id
        for ($level=0; $level -lt 8; $level++) {
            if ($roots.ContainsKey("$cur")) {
                $p = $tree[$id]
                $measured["$id"] = @{
                    role=$roots["$cur"]; cpu=([long]$p.KernelModeTime + [long]$p.UserModeTime)
                    bytes=$p.PrivatePageCount; writes=$p.WriteTransferCount; gpu=@{}
                }
                break
            }
            if (!$tree.ContainsKey($cur)) { break }
            $cur = [int]$tree[$cur].ParentProcessId
        }
    }
    if (!$measured.Count) { break }
    foreach ($entry in $gpu.ReadCategory()['Running Time'].Values) {
        if ($entry.InstanceName -match '^pid_(\d+)_.*_engtype_(.+)$' -and $measured.ContainsKey($Matches[1])) {
            $measured[$Matches[1]].gpu[$Matches[2]] += $entry.Sample.RawValue
        }
    }
    # Compare temporary-frame traffic to an upper bound on physical writes.
    # This counter spans every disk and all background applications.
    try { $physical = $disk.RawValue } catch { $physical = $null }
    @{time=$time; processes=$measured; machineDiskBytes=$physical} | ConvertTo-Json -Depth 6 -Compress
    Start-Sleep -Milliseconds ([Math]::Max(0,1000 - ($clock.ElapsedMilliseconds - $start)))
}
