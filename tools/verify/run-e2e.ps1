# 听屿 Rust 版端到端验收：一条命令跑完原生 API / Subsonic / FNOS / 在线链路
#
# 维护归属（2026-12-14 起）：本脚本与 e2e_acceptance.py 只由 verify 改；其他成员加断言请交 diff 由 verify 合并。
#
# 用法（仓库根目录）：
#   pwsh -File tools\verify\run-e2e.ps1
#   pwsh -File tools\verify\run-e2e.ps1 -SkipBuild          # 复用已构建的 exe
#   pwsh -File tools\verify\run-e2e.ps1 -KeepTemp           # 保留临时目录与日志
#   pwsh -File tools\verify\run-e2e.ps1 -Port 53001
#   pwsh -File tools\verify\run-e2e.ps1 -BuildDir D:\AItool\rust\target-mine   # 强制构建目录
#
# 并发安全约定（多人并行时必须遵守）：
#   * 默认构建目录 D:\AItool\rust\target（取自 rust\.cargo\config.toml 的 target-dir）。
#     若该目录下 debug\tingyu.exe 正被别的进程占用，本脚本**自动切换**到
#     **固定的共享目录** D:\AItool\rust\target-e2e-shared 重新构建，绝不要求人工先杀进程。
#     共享目录首次会全量编译一次，之后所有并发运行都复用它（不再产生一次性时间戳目录）。
#   * **本脚本永远不杀别人的 tingyu.exe**。只会停止（taskkill /T）自己 Start-Process 起来的那个
#     PID；收尾失败时打印残留 PID 交人工处理。
#   * 单实例守卫：$env:TEMP\tingyu-e2e.lock 记录 (脚本 PID / 服务 PID / 临时目录)。
#     发现同名脚本仍在跑就报错退出，避免两个实例互踩临时目录与端口。
#   * 上次崩溃留下的锁/服务：仅当「PID 匹配 + exe 路径匹配 + 命令行含记录的临时目录」三者
#     同时成立才判定为自己人并优雅停止，否则只打印 PID。
#   * 端口随机；绑定失败自动换端口重试（最多 3 次）。
#   * `-CleanStale`（默认关）才会清理残留：**只认** target-e2e-YYYYMMDD-HHMMSS（正则白名单，
#     target-e2e-shared / target-e2e-foo / target-t17 等人工目录一律忽略），且删前用
#     Get-CimInstance Win32_Process 的 CommandLine 检测「是否有人正在该目录 cargo/rustc 构建」；
#     默认 target 与共享目录永不删除。`-DryRun` 只列出将删项、不落地。
#
# 可追溯字段（写在 RESULT 行上）：BUILD_TARGET_DIR / BUILD_REUSED / EXE_BYTES / EXE_MTIME / GIT_DIRTY_COUNT

[CmdletBinding()]
param(
    [string]$Exe = '',                 # 留空 = 由构建目录推导；-SkipBuild 时可显式指定复用的 exe
    [string]$BuildDir = '',            # 强制 CARGO_TARGET_DIR（留空 = 自动决策）
    [int]$Port = 0,
    [switch]$SkipBuild,
    [switch]$CleanStale,               # 清理残留（仅 target-e2e-YYYYMMDD-HHMMSS），默认不删
    [switch]$DryRun,                   # 配合 -CleanStale：只列出将删什么，不真删
    [switch]$KeepTemp,
    [int]$BootTimeoutSec = 45,
    [string]$Python = 'python',
    [switch]$Authz,                     # 额外跑全量越权矩阵（authz_matrix.py，TOTAL +21）
    [switch]$Backfill,                  # 额外跑 cover_backfill 四段复核（cover_backfill_check.py）
    [switch]$UiProbe,                   # 真鼠标收藏回归（默认关：要 Chrome；结论单列 UIPROBE_RESULT）
    [switch]$SkipPurity,                # 跳过前端源码纯净度闸门（该行记 SKIP；默认必跑）
    [switch]$UiHeaded,                  # -UiProbe 时显示 Chrome 窗口（默认 --headless=new）
    [int]$UiClicks = 10,                # -UiProbe 点击次数
    [string]$Node = 'node',             # -UiProbe 用的 node（≥20，需全局 fetch/WebSocket）
    [string]$Chrome = ''                # -UiProbe 用的 chrome.exe（空 = 脚本内默认路径）
)

$ErrorActionPreference = 'Stop'
$utf8 = New-Object System.Text.UTF8Encoding $false
try { [Console]::OutputEncoding = $utf8 } catch { }
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }
$env:PYTHONIOENCODING = 'utf-8'     # python 输出含中文，统一 UTF-8

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$pyScript = Join-Path $PSScriptRoot 'e2e_acceptance.py'
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$lockPath = Join-Path $env:TEMP 'tingyu-e2e.lock'
$thisPid = $PID

function Say([string]$msg) { Write-Host "==> $msg" }
function Warn([string]$msg) { Write-Host "!!  $msg" -ForegroundColor Yellow }

# ---------------------------------------------------------------- 默认构建目录
$defaultTarget = 'D:\AItool\rust\target'
$cfgFile = Join-Path $repoRoot 'rust\.cargo\config.toml'
if (Test-Path $cfgFile) {
    $m = Select-String -Path $cfgFile -Pattern '^\s*target-dir\s*=\s*"([^"]+)"' | Select-Object -First 1
    if ($m) { $defaultTarget = ($m.Matches[0].Groups[1].Value -replace '/', '\') }
}

# ---------------------------------------------------------------- 小工具
function Test-FileBusy([string]$path) {
    # 独占打开成功 = 没被占用；失败 = 有进程以「写/独占」方式持有（Windows 下 exe 运行只请求读共享，
    # 因此这里主要用来兜住 cargo 重写 exe 时的场景）。
    if (-not (Test-Path $path)) { return $false }
    try {
        $fs = [System.IO.File]::Open($path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::None)
        $fs.Close()
        return $false
    } catch { return $true }
}

function Get-TingyuProcs {
    @(Get-Process tingyu -ErrorAction SilentlyContinue)
}

function Get-CmdLine([int]$procId) {
    try {
        (Get-CimInstance Win32_Process -Filter "ProcessId=$procId" -ErrorAction Stop).CommandLine
    } catch { '' }
}

function Test-PidAlive([int]$procId) {
    if ($procId -le 0) { return $false }
    $null -ne (Get-Process -Id $procId -ErrorAction SilentlyContinue)
}

function Get-FreePort {
    $l = New-Object System.Net.Sockets.TcpListener([System.Net.IPAddress]::Loopback, 0)
    $l.Start()
    $p = ([System.Net.IPEndPoint]$l.LocalEndpoint).Port
    $l.Stop()
    return $p
}

function Write-Lock([hashtable]$data) {
    ($data | ConvertTo-Json -Compress) | Set-Content -Path $lockPath -Encoding utf8 -NoNewline
}

function Remove-Lock {
    try { Remove-Item $lockPath -Force -ErrorAction SilentlyContinue } catch { }
}

function Get-DirSizeMb([string]$path) {
    $sum = (Get-ChildItem $path -Recurse -File -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum
    if (-not $sum) { return 0 }
    return [math]::Round($sum / 1MB, 1)
}

# 本脚本自己造的残留目录**唯一**合法形态：target-e2e-<yyyyMMdd>-<HHmmss>
$staleNamePattern = '^target-e2e-[0-9]{8}-[0-9]{6}$'
$script:ancestorPids = $null

function Get-SelfAncestry {
    # 自己的调用链（脚本进程 + pwsh + 终端/IDE/agent 宿主）——它们的 CommandLine 里出现该路径
    # 只是「我们在讨论这个目录」，不是「有人在这个目录里构建」，必须排除，否则永远误判 in-use。
    if ($null -ne $script:ancestorPids) { return $script:ancestorPids }
    $set = @([int]$PID)
    try {
        $cur = [int]$PID
        for ($i = 0; $i -lt 10; $i++) {
            $pp = (Get-CimInstance Win32_Process -Filter "ProcessId=$cur" -ErrorAction Stop).ParentProcessId
            if (-not $pp -or $pp -eq 0 -or ($set -contains [int]$pp)) { break }
            $set += [int]$pp
            $cur = [int]$pp
        }
    } catch { }
    $script:ancestorPids = $set
    return $set
}

function Test-DirInUse([string]$path) {
    # 返回 $null 表示可删；否则返回 @{pid; source; cmdline}
    # 判据一：某些进程的可执行文件 Path 落在该目录内（tingyu 等）
    $norm = $path.TrimEnd('\')
    foreach ($p in Get-TingyuProcs) {
        if ($p.Path -and $p.Path.StartsWith($norm, [System.StringComparison]::OrdinalIgnoreCase)) {
            return @{ pid = $p.Id; source = 'path'; cmdline = '' }
        }
    }
    foreach ($p in (Get-Process -ErrorAction SilentlyContinue)) {
        $pp = $null
        try { $pp = $p.Path } catch { }
        if ($pp -and $pp.StartsWith($norm, [System.StringComparison]::OrdinalIgnoreCase)) {
            return @{ pid = $p.Id; source = 'path'; cmdline = '' }
        }
    }
    # 判据二：命令行里出现该目录（cargo / rustc / clippy-driver / build-script / tingyu / 任意工具）
    # 这是「有人正在该目录里构建」的唯一可靠信号——那些进程的 Path 在别处，只有 CommandLine 带目标目录。
    # 为避免误判（编辑器/终端/agent 宿主的命令行里也会出现这个路径，那只是「在讨论该目录」），
    # 只在两种情况下算占用：①进程本身是构建工具；②命令行同时含 cargo/rustc/--target-dir（wrapper 壳）。
    $buildExes = @('cargo', 'rustc', 'rustup', 'clippy-driver', 'clippy', 'sccache', 'tingyu', 'build-script-build')
    try {
        $ancestry = Get-SelfAncestry
        $hits = @(Get-CimInstance Win32_Process -ErrorAction Stop | Where-Object {
            if (($ancestry -contains [int]$_.ProcessId) -or -not $_.CommandLine) { return $false }
            $cli = [string]$_.CommandLine
            if ($cli.IndexOf($norm, [System.StringComparison]::OrdinalIgnoreCase) -lt 0) { return $false }
            $exeName = if ($_.Name) { ([string]$_.Name) -replace '\.exe$', '' } else { '' }
            if ($buildExes -contains $exeName.ToLower()) { return $true }
            return [bool]($cli -match 'cargo|rustc|--target-dir')
        })
        if ($hits.Count -gt 0) {
            $h = $hits[0]
            return @{ pid = [int]$h.ProcessId; source = 'cmdline'; cmdline = [string]$h.CommandLine }
        }
        $script:cimDegraded = $false
    } catch {
        $script:cimDegraded = $true
    }
    return $null
}

function Remove-StaleTargets([string]$parent, [string]$shared, [string]$keep, [bool]$DryRun) {
    $script:cimDegraded = $false
    $allE2E = @(Get-ChildItem $parent -Directory -ErrorAction SilentlyContinue | Where-Object { $_.Name -like 'target-e2e-*' })
    # 白名单式：只认 target-e2e-YYYYMMDD-HHMMSS；shared / 人工目录一律忽略
    $cands = @($allE2E | Where-Object {
        $_.Name -match $staleNamePattern -and
        $_.FullName -ne $shared -and $_.FullName -ne $keep
    })
    $ignored = @($allE2E | Where-Object {
        -not ($_.Name -match $staleNamePattern) -or $_.FullName -eq $shared -or $_.FullName -eq $keep
    })
    foreach ($i in $ignored) {
        Say ("忽略（不符合 target-e2e-YYYYMMDD-HHMMSS 约定，永不删） {0}" -f $i.FullName)
    }
    if ($cands.Count -eq 0) { Say 'CLEAN_STALE=(nothing to clean)'; return 0 }
    $freed = 0
    foreach ($c in $cands) {
        $mb = Get-DirSizeMb $c.FullName
        $inUse = Test-DirInUse $c.FullName
        if ($inUse) {
            $cli = if ($inUse.cmdline.Length -gt 120) { $inUse.cmdline.Substring(0, 120) + '…' } else { $inUse.cmdline }
            $why = if ($inUse.source -eq 'path') { 'exe path' } else { 'cmdline' }
            Warn ("SKIP(in-use by PID {0} [{1}] {2}: {3})" -f $inUse.pid, $why, $c.FullName, $cli)
            continue
        }
        if ($DryRun) {
            Say ("DRYRUN 将删除 {0}（{1} MB）" -f $c.FullName, $mb)
            $freed += $mb
            continue
        }
        Say ("删除残留构建目录 {0}（{1} MB）" -f $c.FullName, $mb)
        try {
            Remove-Item -Recurse -Force $c.FullName -ErrorAction Stop
            $freed += $mb
        } catch {
            Warn ("删除失败 {0}：{1}" -f $c.FullName, $_.Exception.Message)
        }
    }
    if ($DryRun) { Say ("DRYRUN 合计可释放 {0} MB（未删除任何文件）" -f $freed) }
    else { Say ("CLEAN_STALE 释放合计 {0} MB" -f $freed) }
    if ($script:cimDegraded) { Warn '占用检测降级：Get-CimInstance 不可用，仅按进程 exe Path 判定（可能漏判 cargo/rustc）' }
    return $freed
}

# ---------------------------------------------------------------- 单实例守卫 + 残留自清
$lock = $null
if (Test-Path $lockPath) {
    try { $lock = Get-Content $lockPath -Raw | ConvertFrom-Json } catch { $lock = $null }
    if ($lock -and (Test-PidAlive ([int]$lock.scriptPid))) {
        # 同 PID 复用（极少见）也视为自己，其余一律拒绝
        if ([int]$lock.scriptPid -ne $thisPid) {
            Write-Host ''
            Write-Host "ERROR: 已有同名脚本在跑（脚本 PID $($lock.scriptPid)，服务 PID $($lock.serverPid)，端口 $($lock.port)，临时目录 $($lock.tempDir)）。" -ForegroundColor Red
            Write-Host "       两个实例会互踩临时目录与端口；请等它跑完，或人工确认后用 Remove-Item '$lockPath' 清锁。" -ForegroundColor Red
            exit 2
        }
    } else {
        # 上次异常退出：只清自己人
        if ($lock) {
            Warn "发现上次残留锁（脚本 PID $($lock.scriptPid) 已退出）：服务 PID=$($lock.serverPid) 端口=$($lock.port)"
            $srvId = [int]$lock.serverPid
            if ($srvId -gt 0 -and (Test-PidAlive $srvId)) {
                $p = Get-Process -Id $srvId -ErrorAction SilentlyContinue
                $cmd = Get-CmdLine $srvId
                $isOurs = $p -and $p.ProcessName -eq 'tingyu' -and
                          $p.Path -eq $lock.exe -and
                          $lock.tempDir -and $cmd -and $cmd.Contains($lock.tempDir)
                if ($isOurs) {
                    Warn "确认是自己上次启动的服务（PID $srvId，临时目录 $($lock.tempDir)），优雅停止"
                    try { Stop-Process -Id $srvId -ErrorAction Stop; Start-Sleep -Milliseconds 600 } catch {
                        try { & taskkill /PID $srvId /T /F | Out-Null } catch { }
                    }
                } else {
                    Warn "残留服务 PID $srvId 归属无法确认（exe/命令行不匹配），保持不动，请人工处理"
                }
            }
            $oldTmp = $lock.tempDir
            if ($oldTmp -and (Test-Path $oldTmp)) {
                try { Remove-Item -Recurse -Force $oldTmp -ErrorAction SilentlyContinue } catch { }
            }
        }
        Remove-Lock
    }
}
Write-Lock @{ scriptPid = $thisPid; startedAt = (Get-Date).ToString('o'); serverPid = 0; tempDir = ''; exe = ''; port = 0; buildTargetDir = '' }

# ---------------------------------------------------------------- 构建目录决策
$exeDefault = Join-Path $defaultTarget 'debug\tingyu.exe'
$sharedTarget = Join-Path (Split-Path -Parent $defaultTarget) 'target-e2e-shared'
$buildTarget = if ($BuildDir) { $BuildDir } else { $defaultTarget }
$buildSwitched = $false
$buildReason = ''
$buildReused = 'default'

if (-not $SkipBuild) {
    $busyPids = @()
    $procs = Get-TingyuProcs
    if (Test-FileBusy $exeDefault) {
        $busyPids = @($procs | Where-Object { $_.Path -eq $exeDefault } | ForEach-Object { $_.Id })
        if ($busyPids.Count -eq 0) { $busyPids = @($procs | ForEach-Object { $_.Id }) }
    }
    # 即使独占打开「成功」（exe 只被读共享持有），只要真有进程在跑同一 exe，cargo 重写时仍会 os error 5
    $sameExe = @($procs | Where-Object { $_.Path -eq $exeDefault } | ForEach-Object { $_.Id })
    if ($busyPids.Count -eq 0 -and $sameExe.Count -gt 0) { $busyPids = $sameExe }

    if ($busyPids.Count -gt 0 -and -not $BuildDir) {
        $buildTarget = $sharedTarget
        $buildSwitched = $true
        $buildReason = "因 $exeDefault 被 PID $($busyPids -join ',') 占用而切换"
        # 共享目录已存在（且已有 exe）＝本次是复用；否则本次要全量编译
        if (Test-Path $sharedTarget) {
            $buildReused = if (Test-Path (Join-Path $sharedTarget 'debug\tingyu.exe')) { 'shared' } else { 'shared-dir-exists' }
        } else {
            $buildReused = 'first'
        }
        Write-Host ''
        Warn $buildReason
        Warn "改用固定共享构建目录：$buildTarget（不动别人的进程）"
    }
}

# ---------------------------------------------------------------- 可选：清理残留构建目录
if ($CleanStale) {
    if ($DryRun) { Say 'CLEAN_STALE=on DRYRUN=on（只列将删项，不删任何文件）' }
    else { Say 'CLEAN_STALE=on（只删 target-e2e-YYYYMMDD-HHMMSS；默认 target 与共享目录永不删）' }
    $null = Remove-StaleTargets -parent (Split-Path -Parent $defaultTarget) -shared $sharedTarget -keep $defaultTarget -DryRun $DryRun.IsPresent
}

# 显式给定的 -Exe 优先；否则由构建目录推导
if (-not $Exe) { $Exe = Join-Path $buildTarget 'debug\tingyu.exe' }
Say "BUILD_TARGET_DIR=$buildTarget"
if ($BuildDir) { Say 'BUILD_REUSED=explicit' } else { Say "BUILD_REUSED=$buildReused" }
if ($buildSwitched) { Say "BUILD_SWITCHED=$buildReason" } else { Say 'BUILD_SWITCHED=(no)' }

# ---------------------------------------------------------------- 构建
if (-not $SkipBuild) {
    Say "cargo build -p tingyu-server --offline (CARGO_TARGET_DIR=$buildTarget)"
    $env:CARGO_HOME = 'D:\AItool\rust\cargo'
    $env:RUSTUP_HOME = 'D:\AItool\rust\rustup'
    $env:PATH = "D:\AItool\rust\cargo\bin;$env:PATH"
    $env:CARGO_TARGET_DIR = $buildTarget      # 覆盖 rust\.cargo\config.toml 的 target-dir
    Push-Location (Join-Path $repoRoot 'rust')
    try {
        & cargo build -p tingyu-server --offline
        if ($LASTEXITCODE -ne 0) { throw "cargo build 失败（exit $LASTEXITCODE，构建目录 $buildTarget）" }
    } finally {
        Pop-Location
    }
}

if (-not (Test-Path $Exe)) { throw "找不到可执行文件：$Exe（去掉 -SkipBuild 先构建）" }
Say "exe: $Exe"
if (Test-FileBusy $Exe) { Warn "该 exe 当前被别的进程占用——本脚本只读取/启动，不会停止它" }

# ---------------------------------------------------------------- 临时目录
$tmp = Join-Path $env:TEMP "tingyu-e2e-$stamp-$thisPid"
$dataDir = Join-Path $tmp 'data'
$musicDir = Join-Path $tmp 'music'
$null = New-Item -ItemType Directory -Force -Path $dataDir, $musicDir, $tmp
Say "临时目录: $tmp"

# ---------------------------------------------------------------- fixture
& $Python $pyScript prepare --music-dir $musicDir
if ($LASTEXITCODE -ne 0) { throw "生成音频 fixture 失败" }

# ---------------------------------------------------------------- 端口 + 启动（最多 3 次）
$outLog = Join-Path $tmp 'stdout.log'
$errLog = Join-Path $tmp 'stderr.log'
$resultJson = Join-Path $tmp 'result.json'
$proc = $null
$ready = $false
$attempt = 0

while ($attempt -lt 3) {
    $attempt++
    if ($Port -le 0) { $Port = Get-FreePort }
    $baseUrl = "http://127.0.0.1:$Port"
    Say "端口: $Port（第 $attempt 次尝试）"

    $argList = @('-data', "`"$dataDir`"", '-addr', "`"127.0.0.1:$Port`"", '-music', "`"$musicDir`"")
    Say "启动: $Exe $($argList -join ' ')"
    # t56/t66：上游语义断言要打 `?url=...`，而 `?url=` 走 onlineDirectHosts 白名单
    # （config.rs:174），未放行会被挡成 400。只对本脚本起的临时实例放行，生产不受影响：
    #   httpbin.org   —— 416/404/429 等真实上游错误码
    #   127.0.0.1     —— t66 的本机慢源 stub（/drip 1KB/2s、/fast 4KB，端口由 python 分配）
    $env:SY_ONLINE_DIRECT_HOSTS = 'httpbin.org,127.0.0.1'
    $proc = Start-Process -FilePath $Exe -ArgumentList $argList `
        -RedirectStandardOutput $outLog -RedirectStandardError $errLog `
        -PassThru -WindowStyle Hidden
    Write-Lock @{ scriptPid = $thisPid; startedAt = (Get-Date).ToString('o'); serverPid = $proc.Id; tempDir = $tmp; exe = $Exe; port = $Port; buildTargetDir = $buildTarget }

    $deadline = (Get-Date).AddSeconds($BootTimeoutSec)
    while ((Get-Date) -lt $deadline) {
        if ($proc.HasExited) { break }
        try {
            $r = Invoke-WebRequest -Uri "$baseUrl/healthz" -TimeoutSec 3 -UseBasicParsing
            if ($r.StatusCode -eq 200) { $ready = $true; break }
        } catch { }
        Start-Sleep -Milliseconds 400
    }
    if ($ready) { break }

    # 启动失败：区分「端口被抢」与「真崩」，前者换端口重试
    $tail = ''
    if (Test-Path $errLog) { $tail = (Get-Content $errLog -Tail 40) -join "`n" }
    if (Test-Path $outLog) { $tail += "`n" + ((Get-Content $outLog -Tail 40) -join "`n") }
    $portClash = $tail -match 'os error 10048|address already in use|AddrInUse|地址已在使用'
    if ($proc -and -not $proc.HasExited) {
        try { & taskkill /PID $proc.Id /T /F | Out-Null } catch { }
        Start-Sleep -Milliseconds 400
    }
    if ($portClash -and $attempt -lt 3) {
        Warn "端口 $Port 被占用（AddrInUse），换端口重试"
        $Port = 0
        continue
    }
    Warn "服务启动失败（第 $attempt 次）：$($tail.Trim() -split "`n" | Select-Object -Last 3 | Join-String ' | ')"
    break
}

$exitCode = 1
    $pyTotal = 'n/a'; $pyRetried = 'n/a'; $pyFlaky = 'n/a'
    $bfNote = ''                     # -Backfill 时的汇总行（BACKFILL|TOTAL=…），单独打印
    $bfFail = $false                 # -Backfill 有 FAIL 时置真（不污染 e2e 的 RESULT 判定）
    $uiNote = ''                     # -UiProbe 时的汇总行（UIPROBE|PASS|…），单独打印
    $uiFail = $false                 # -UiProbe 有 FAIL 时置真（同样不污染 e2e 的 RESULT）
    $uiJson = Join-Path $tmp 'uiprobe.json'
    $purityNote = '；PURITY|SKIP'   # -SkipPurity 或脚本缺失时
    $purityFail = $false            # hits>0 时置真（同时 e2e 已记 FAIL → RESULT 自然是 FAIL）
try {
    if (-not $ready) {
        Write-Host '!! 服务在超时前未就绪，打印启动日志：' -ForegroundColor Red
        if (Test-Path $errLog) { Get-Content $errLog -Tail 60 | ForEach-Object { Write-Host "   $_" } }
        if (Test-Path $outLog) { Get-Content $outLog -Tail 60 | ForEach-Object { Write-Host "   $_" } }
        $exitCode = 1
    } else {
        Say "服务就绪：$baseUrl"
        $pyArgs = @(
            $pyScript, 'run',
            '--base-url', $baseUrl,
            '--log', $errLog,
            '--log', $outLog,
            # 断言矩阵按构建类型套不同性能预算（debug/release），需要知道被测 exe。
            '--exe', $Exe,
            # 单实例锁断言（t95）要拿同一个 -data 起第二个实例，证「换端口也绕不过锁」。
            '--data-dir', $dataDir,
            '--json-out', $resultJson
        )
        if ($Authz) { $pyArgs += '--authz' }
        # 纯净度闸门是默认路径的一部分；-SkipPurity 只是把它记成 SKIP（不让它拖红 RESULT）。
        if ($SkipPurity) { $pyArgs += '--skip-purity' }
        & $Python @pyArgs
        $exitCode = $LASTEXITCODE
        # 断言的 TOTAL / RETRIED / FLAKY_FAIL 由 python 写进结果 JSON，
        # 在临时目录被清理前读出来，供 RESULT 行使用（重试计数必须如实上报）。
        if (Test-Path $resultJson) {
            try {
                $rj = Get-Content $resultJson -Raw -Encoding UTF8 | ConvertFrom-Json
                $pyTotal = [int]$rj.total
                $pyRetried = [int]$rj.retried
                $pyFlaky = [int]$rj.flaky_fail
                # t81：纯净度闸门的汇总行由 python 侧扫描结果带出来（同一份扫描，不重复跑）。
                if ($rj.purity) {
                    $pStatus = [string]$rj.purity.status
                    if ($pStatus -eq 'PASS' -or $pStatus -eq 'FAIL') {
                        $purityNote = '；PURITY|files={0}|handlers={1}|hits={2}' -f $rj.purity.files, $rj.purity.handlers, $rj.purity.hits
                        if ($pStatus -eq 'FAIL') { $purityFail = $true }
                    } else {
                        $purityNote = '；PURITY|SKIP ' + [string]$rj.purity.reason
                    }
                } else {
                    $purityNote = '；PURITY|SKIP 结果里没有 purity 字段'
                }
            } catch {
                Warn "解析结果 JSON 失败（RETRIED 将显示 n/a）：$($_.Exception.Message)"
            }
        }
        # cover_backfill 四段复核（幂等/落盘/黑盒取图），独立脚本、独立进程，
        # 不并进 TOTAL：它的段数固定为 6，混进去会让 TOTAL 随曲库状态漂移。
        if ($Backfill) {
            $bfScript = Join-Path $PSScriptRoot 'cover_backfill_check.py'
            if (-not (Test-Path $bfScript)) {
                Warn "缺少 cover_backfill_check.py，跳过 -Backfill"
            } else {
                Say '跑 cover_backfill 四段复核…'
                $bfOut = & $Python $bfScript --base $baseUrl --data-dir $dataDir 2>&1
                $bfOut | ForEach-Object { Write-Host "   $_" }
                $bfLine = ($bfOut | Where-Object { $_ -match 'BACKFILL\|' } | Select-Object -Last 1)
                if ($bfLine) {
                    $bfNote = '；' + ($bfLine -replace '^.*(BACKFILL\|)', '$1')
                } else {
                    $bfNote = '；BACKFILL|未产出汇总行'
                }
                # 与 e2e 断言分开记账：RESULT 行只报 e2e 的 TOTAL，
                # backfill 的结论单独一行（两件事的判据不同，混在一起会互相顶罪）。
                if ($LASTEXITCODE -ne 0) { $bfFail = $true }
            }
        }
        # ------------------------------------------------------------ 真鼠标 UI 回归（默认关）
        # t67：把 docs/ui.md §9.1 第 2 条固化成机器闸门。需要 Chrome + 真鼠标，
        # 因此默认不跑；跑起来时它的结论单独一行（UIPROBE_RESULT），不并进 e2e 的 TOTAL：
        # 判据是「点击→请求/aria/console」三件事，和 HTTP 断言不是一回事。
        if ($UiProbe) {
            $uiScript = Join-Path $PSScriptRoot 'ui_favorite_probe.mjs'
            if (-not (Test-Path $uiScript)) {
                Warn "缺少 ui_favorite_probe.mjs，跳过 -UiProbe"
                $uiNote = '；UIPROBE|missing-script'
                $uiFail = $true
            } else {
                $nodeExe = (Get-Command $Node -ErrorAction SilentlyContinue)
                if (-not $nodeExe) {
                    Warn "找不到 node（$Node），跳过 -UiProbe"
                    $uiNote = '；UIPROBE|SKIP no-node'
                } else {
                    Say "跑收藏链路真鼠标回归（$UiClicks 次点击，Chrome）…"
                    $uiArgs = @(
                        $uiScript,
                        '--url', $baseUrl,
                        '--clicks', "$UiClicks",
                        '--json-out', $uiJson
                    )
                    if ($Chrome) { $uiArgs += @('--chrome', $Chrome) }
                    if ($UiHeaded) { $uiArgs += '--headed' }
                    $uiOut = & $Node @uiArgs 2>&1
                    $uiOut | ForEach-Object { Write-Host "   $_" }
                    $uiLine = ($uiOut | Where-Object { $_ -match '^UIPROBE\|' } | Select-Object -Last 1)
                    if ($uiLine) { $uiNote = '；' + $uiLine }
                    else { $uiNote = '；UIPROBE|未产出汇总行' }
                    if ($LASTEXITCODE -ne 0) { $uiFail = $true }
                }
            }
        }
    }
} finally {
    # ------------------------------------------------------------ 只清理自己启动的进程（含子孙）
    # t96：跑测期间服务端「自己没了、而且零日志」是最坏的一类故障，所以先留真实退出码再清理。
    # .NET/`taskkill /F` 都走 TerminateProcess(-1) ⇒ EXIT=0xFFFFFFFF 说明是被外部收走，不是 Rust panic。
    if ($proc -and $proc.HasExited) {
        $diedHex = '?'
        try { $diedHex = ('0x{0:X8}' -f [uint32]$proc.ExitCode) } catch { }
        Warn "服务端在跑测期间已退出：EXIT=$diedHex（$($proc.ExitCode)）—— 不是收尾停的；stderr 无 [panic]/[exit] 时按外部终止处理"
    }
    if ($proc -and -not $proc.HasExited) {
        try { & taskkill /PID $proc.Id /T /F | Out-Null } catch { }
        Start-Sleep -Milliseconds 500
        try { if (-not $proc.HasExited) { $proc.Kill() } } catch { }
        Start-Sleep -Milliseconds 300
    }
    if ($proc -and (Test-PidAlive $proc.Id)) {
        Warn "自己启动的服务未能停止，残留 PID=$($proc.Id)（临时目录 $tmp），请人工处理"
    }
    Remove-Lock

    $errTail = @()
    if (Test-Path $errLog) { $errTail = Get-Content $errLog -Tail 25 }
    if ($exitCode -ne 0 -and $errTail.Count -gt 0) {
        Write-Host ''
        Write-Host '---- stderr (tail 25) ----' -ForegroundColor DarkYellow
        $errTail | ForEach-Object { Write-Host "   $_" }
    }
    if (-not $KeepTemp) {
        try { Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue } catch { }
    } else {
        Say "已保留临时目录: $tmp"
        if (Test-Path $resultJson) { Say "结果 JSON: $resultJson" }
    }
}

# ---------------------------------------------------------------- 可追溯字段
$exeItem = Get-Item $Exe -ErrorAction SilentlyContinue
$exeBytes = if ($exeItem) { $exeItem.Length } else { 0 }
$exeMtime = if ($exeItem) { $exeItem.LastWriteTime.ToString('yyyy-MM-dd HH:mm:ss') } else { 'n/a' }
$dirty = 0
Push-Location $repoRoot
try { $dirty = (git status --porcelain | Measure-Object -Line).Lines } catch { $dirty = -1 } finally { Pop-Location }

Write-Host ''
Write-Host ("BUILD_TARGET_DIR={0}" -f $buildTarget)
Write-Host ("BUILD_REUSED={0}" -f $(if ($BuildDir) { 'explicit' } else { $buildReused }))
Write-Host ("EXE_BYTES={0}  EXE_MTIME={1}  GIT_DIRTY_COUNT={2}" -f $exeBytes, $exeMtime, $dirty)
# 纯净度闸门的汇总行（默认路径必跑；-SkipPurity 时是 SKIP）：hits>0 时 e2e 侧已记 FAIL，
# 所以 RESULT 自然是 FAIL，这里只是把「扫了多少文件、命中几条」显式写出来。
Write-Host ($purityNote -replace '^；', '') -ForegroundColor $(if ($purityFail) { 'Red' } else { 'Gray' })

if ($exitCode -eq 0) {
    Write-Host ("RESULT: PASS  (TOTAL={0} RETRIED={1} FLAKY_FAIL={2} BUILD_TARGET_DIR={3} BUILD_REUSED={4} EXE_BYTES={5} EXE_MTIME={6} GIT_DIRTY_COUNT={7}；无 FAIL 项，SKIP 见上方明细)" -f $pyTotal, $pyRetried, $pyFlaky, $buildTarget, $(if ($BuildDir) { 'explicit' } else { $buildReused }), $exeBytes, $exeMtime, $dirty) -ForegroundColor Green
} else {
    Write-Host ("RESULT: FAIL  (TOTAL={0} RETRIED={1} FLAKY_FAIL={2} BUILD_TARGET_DIR={3} BUILD_REUSED={4} EXE_BYTES={5} EXE_MTIME={6} GIT_DIRTY_COUNT={7}；存在 FAIL 项，详见上方明细)" -f $pyTotal, $pyRetried, $pyFlaky, $buildTarget, $(if ($BuildDir) { 'explicit' } else { $buildReused }), $exeBytes, $exeMtime, $dirty) -ForegroundColor Red
}
if ($bfNote -and $bfNote -ne '') {
    if ($bfFail) {
        Write-Host ("BACKFILL_RESULT: FAIL$bfNote" ) -ForegroundColor Red
    } else {
        Write-Host ("BACKFILL_RESULT: PASS$bfNote") -ForegroundColor Green
    }
}

# -UiProbe 的结论单独一行：三条判据（请求条数/aria 翻转/panic）与 HTTP 断言无关，
# 混进 e2e 的 TOTAL 会让人误以为「多跑了几条 HTTP 断言」。
if ($uiNote -and $uiNote -ne '') {
    if ($uiFail) {
        Write-Host ("UIPROBE_RESULT: FAIL$uiNote") -ForegroundColor Red
    } else {
        Write-Host ("UIPROBE_RESULT: PASS$uiNote") -ForegroundColor Green
    }
}

# 任一附加闸门失败都让整轮非零退出（CI 才能拦住），但 RESULT 行仍只描述 e2e 矩阵。
if ($bfFail -or $uiFail -or $purityFail) { if ($exitCode -eq 0) { $exitCode = 1 } }
exit $exitCode
