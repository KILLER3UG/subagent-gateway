# Subagent Gateway — Minimal, Informative Windows System Tray Controller
# Zero external dependencies: uses built-in .NET System.Windows.Forms.NotifyIcon.
#
# Launch silently:
#   wscript.exe scripts\start_subagent_gateway.vbs
# Or from PowerShell:
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File scripts\subagent_gateway_tray.ps1

param(
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot),
    [int]$PollIntervalMs = 3000
)

$ErrorActionPreference = "SilentlyContinue"

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

Add-Type @"
using System;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;

public static class TrayNative {
    [DllImport("user32.dll", CharSet = CharSet.Auto)]
    public static extern bool DestroyIcon(IntPtr handle);

    private static readonly object LogLock = new object();

    public static Process StartGatewayProcess(string exePath, string workDir, string logPath) {
        var psi = new ProcessStartInfo {
            FileName = exePath,
            WorkingDirectory = workDir,
            CreateNoWindow = true,
            UseShellExecute = false,
            RedirectStandardOutput = true,
            RedirectStandardError = true
        };
        var proc = new Process { StartInfo = psi, EnableRaisingEvents = true };
        DataReceivedEventHandler append = (sender, e) => {
            if (e.Data == null) return;
            lock (LogLock) {
                try { File.AppendAllText(logPath, e.Data + Environment.NewLine); } catch {}
            }
        };
        proc.OutputDataReceived += append;
        proc.ErrorDataReceived += append;
        if (!proc.Start()) return null;
        proc.BeginOutputReadLine();
        proc.BeginErrorReadLine();
        return proc;
    }
}
"@

# Prevent duplicate tray instances via a named mutex
$createdNew = $false
$mutex = New-Object System.Threading.Mutex($true, "Global\SubagentGateway_TrayController", [ref]$createdNew)
if (-not $createdNew) {
    exit 0
}

# Read simple KEY=VALUE pairs from .env without leaking secrets into logs
function Read-DotEnv([string]$path) {
    $map = @{}
    if (-not (Test-Path $path)) { return $map }
    foreach ($line in (Get-Content $path -Encoding UTF8)) {
        $t = $line.Trim()
        if ($t -eq "" -or $t.StartsWith("#")) { continue }
        $idx = $t.IndexOf("=")
        if ($idx -lt 1) { continue }
        $k = $t.Substring(0, $idx).Trim()
        $v = $t.Substring($idx + 1).Trim().Trim('"').Trim("'")
        $map[$k] = $v
    }
    return $map
}

$EnvMap    = Read-DotEnv (Join-Path $RepoRoot ".env")
$BindAddr  = if ($EnvMap["SUBAGENT_BIND"]) { $EnvMap["SUBAGENT_BIND"] } elseif ($env:SUBAGENT_BIND) { $env:SUBAGENT_BIND } else { "127.0.0.1:8077" }
$Token     = if ($EnvMap["GATEWAY_TOKEN"]) { $EnvMap["GATEWAY_TOKEN"] } elseif ($env:GATEWAY_TOKEN) { $env:GATEWAY_TOKEN } else { "" }
$BaseUrl   = "http://$BindAddr"
$DataDir   = Join-Path $RepoRoot "data"
$LogFile   = Join-Path $DataDir "gateway.log"

New-Item -ItemType Directory -Force -Path $DataDir | Out-Null

function Resolve-GatewayExe {
    $installed = Join-Path $env:USERPROFILE ".cargo\bin\subagent-gateway.exe"
    $release   = Join-Path $RepoRoot "target\release\subagent-gateway.exe"
    $debug     = Join-Path $RepoRoot "target\debug\subagent-gateway.exe"
    foreach ($candidate in @($installed, $release, $debug)) {
        if (Test-Path $candidate) { return $candidate }
    }
    $cmd = Get-Command subagent-gateway -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    return $null
}

# Minimal 32x32 vector-drawn diamond glyph (matching dashboard brand mark)
# with a crisp corner status dot (green=idle, amber=running, gold=review, red=stopped)
# and an optional minimal numeric badge when active jobs > 0.
$script:IconHandles = New-Object System.Collections.Generic.List[IntPtr]

function New-MinimalGatewayIcon(
    [System.Drawing.Color]$diamondColor,
    [System.Drawing.Color]$dotColor,
    [string]$badgeText = ""
) {
    $size = 32
    $bmp = New-Object System.Drawing.Bitmap($size, $size)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    $g.Clear([System.Drawing.Color]::Transparent)

    # Outer hollow diamond (minimal geometric brand mark)
    $outerPts = @(
        (New-Object System.Drawing.PointF(15, 3)),
        (New-Object System.Drawing.PointF(27, 15)),
        (New-Object System.Drawing.PointF(15, 27)),
        (New-Object System.Drawing.PointF(3, 15))
    )
    $pen = New-Object System.Drawing.Pen($diamondColor, 2.4)
    $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
    $g.DrawPolygon($pen, $outerPts)

    # Inner subtle core diamond
    $innerPts = @(
        (New-Object System.Drawing.PointF(15, 10.5)),
        (New-Object System.Drawing.PointF(19.5, 15)),
        (New-Object System.Drawing.PointF(15, 19.5)),
        (New-Object System.Drawing.PointF(10.5, 15))
    )
    $coreBrush = New-Object System.Drawing.SolidBrush($diamondColor)
    $g.FillPolygon($coreBrush, $innerPts)

    # Status dot or tiny active-count pill in bottom-right corner
    if ($badgeText) {
        $bgBrush = New-Object System.Drawing.SolidBrush($dotColor)
        $ringPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(235, 18, 18, 22), 2.0)
        $g.FillEllipse($bgBrush, 15, 15, 16, 16)
        $g.DrawEllipse($ringPen, 15, 15, 16, 16)
        $font = New-Object System.Drawing.Font("Segoe UI", 8.5, [System.Drawing.FontStyle]::Bold)
        $txtBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 12, 12, 14))
        $sf = New-Object System.Drawing.StringFormat
        $sf.Alignment = [System.Drawing.StringAlignment]::Center
        $sf.LineAlignment = [System.Drawing.StringAlignment]::Center
        $rect = New-Object System.Drawing.RectangleF(15, 15.5, 16, 16)
        $g.DrawString($badgeText, $font, $txtBrush, $rect, $sf)
        $font.Dispose(); $txtBrush.Dispose(); $sf.Dispose(); $bgBrush.Dispose(); $ringPen.Dispose()
    } else {
        $dotBrush = New-Object System.Drawing.SolidBrush($dotColor)
        $ringPen  = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(230, 18, 18, 22), 2.0)
        $g.FillEllipse($dotBrush, 20, 20, 10, 10)
        $g.DrawEllipse($ringPen, 20, 20, 10, 10)
        $dotBrush.Dispose(); $ringPen.Dispose()
    }

    $pen.Dispose(); $coreBrush.Dispose(); $g.Dispose()
    $hIcon = $bmp.GetHicon()
    $bmp.Dispose()
    $script:IconHandles.Add($hIcon)
    return [System.Drawing.Icon]::FromHandle($hIcon)
}

$ColBrand   = [System.Drawing.Color]::FromArgb(255, 147, 197, 253) # soft sky blue
$ColMuted   = [System.Drawing.Color]::FromArgb(255, 148, 163, 184) # slate
$ColGreen   = [System.Drawing.Color]::FromArgb(255, 34, 197, 94)   # healthy idle
$ColAmber   = [System.Drawing.Color]::FromArgb(255, 245, 158, 11)  # running jobs
$ColGold    = [System.Drawing.Color]::FromArgb(255, 234, 179, 8)   # pending review
$ColRed     = [System.Drawing.Color]::FromArgb(255, 239, 68, 68)   # offline/stopped

$IconIdle    = New-MinimalGatewayIcon $ColBrand $ColGreen ""
$IconReview  = New-MinimalGatewayIcon $ColBrand $ColGold  ""
$IconStopped = New-MinimalGatewayIcon $ColMuted $ColRed   ""
$script:RunningIconCache = @{}

function Get-RunningIcon([int]$count) {
    $label = if ($count -gt 9) { "+" } else { [string]$count }
    if (-not $script:RunningIconCache.ContainsKey($label)) {
        $script:RunningIconCache[$label] = New-MinimalGatewayIcon $ColBrand $ColAmber $label
    }
    return $script:RunningIconCache[$label]
}

# HTTP helper using .NET WebClient / HttpClient (fast, non-blocking timeout)
Add-Type -AssemblyName System.Net.Http
$script:Http = New-Object System.Net.Http.HttpClient
$script:Http.Timeout = [TimeSpan]::FromMilliseconds(1500)
if ($Token) {
    $script:Http.DefaultRequestHeaders.Authorization = New-Object System.Net.Http.Headers.AuthenticationHeaderValue("Bearer", $Token)
}

function Invoke-ApiJson([string]$path) {
    try {
        $resp = $script:Http.GetAsync("$BaseUrl$path").GetAwaiter().GetResult()
        if (-not $resp.IsSuccessStatusCode) { return $null }
        $raw = $resp.Content.ReadAsStringAsync().GetAwaiter().GetResult()
        return ($raw | ConvertFrom-Json)
    } catch {
        return $null
    }
}

$script:GatewayProc = $null
$script:OwnedProc   = $false

function Test-GatewayAlive {
    $h = Invoke-ApiJson "/health"
    return ($null -ne $h -and $h.status -eq "ok")
}

function Start-Gateway {
    if (Test-GatewayAlive) { return $true }
    $exe = Resolve-GatewayExe
    if (-not $exe) { return $false }

    # Trim oversized log file on startup (> 5 MB)
    if ((Test-Path $LogFile) -and ((Get-Item $LogFile).Length -gt 5MB)) {
        "" | Set-Content -Path $LogFile -Encoding UTF8
    }

    try {
        $proc = [TrayNative]::StartGatewayProcess($exe, $RepoRoot, $LogFile)
        if ($null -ne $proc) {
            $script:GatewayProc = $proc
            $script:OwnedProc   = $true
            return $true
        }
    } catch {
        return $false
    }
    return $false
}

function Stop-Gateway {
    if ($null -ne $script:GatewayProc) {
        try {
            if (-not $script:GatewayProc.HasExited) {
                $script:GatewayProc.Kill()
                $script:GatewayProc.WaitForExit(3000) | Out-Null
            }
        } catch {}
        $script:GatewayProc = $null
        $script:OwnedProc   = $false
    }
    # Also stop any standalone subagent-gateway process bound to this machine if user explicitly clicks Stop
    Get-Process -Name "subagent-gateway" -ErrorAction SilentlyContinue | ForEach-Object {
        try { Stop-Process -Id $_.Id -Force -ErrorAction SilentlyContinue } catch {}
    }
}

# Build minimal, informative context menu
$tray = New-Object System.Windows.Forms.NotifyIcon
$tray.Icon = $IconStopped
$tray.Text = "Subagent Gateway · starting..."
$tray.Visible = $true

$menu = New-Object System.Windows.Forms.ContextMenuStrip
$menu.ShowImageMargin = $false

$miState     = $menu.Items.Add("● Starting gateway...")
$miState.Enabled = $false
$miJobs      = $menu.Items.Add("Jobs: —")
$miJobs.Enabled = $false
$miProviders = $menu.Items.Add("Providers: —")
$miProviders.Enabled = $false
[void]$menu.Items.Add("-")
$miDash      = $menu.Items.Add("Open Dashboard")
$miDash.Font = New-Object System.Drawing.Font($miDash.Font, [System.Drawing.FontStyle]::Bold)
$miReview    = $menu.Items.Add("Open Review Queue")
[void]$menu.Items.Add("-")
$miToggle    = $menu.Items.Add("Stop Gateway")
$miRestart   = $menu.Items.Add("Restart Gateway")
$miCopyMcp   = $menu.Items.Add("Copy MCP Config JSON")
$miLog       = $menu.Items.Add("Open Gateway Log")
[void]$menu.Items.Add("-")
$miExit      = $menu.Items.Add("Exit")

$tray.ContextMenuStrip = $menu

function Set-Tooltip([string]$text) {
    # NotifyIcon.Text throws if > 63 chars
    if ($text.Length -gt 63) {
        $text = $text.Substring(0, 62) + "…"
    }
    $tray.Text = $text
}

function Update-TrayState {
    $alive = Test-GatewayAlive
    if (-not $alive) {
        $tray.Icon = $IconStopped
        Set-Tooltip "Subagent Gateway · stopped ($BindAddr)"
        $miState.Text     = "○ Stopped ($BindAddr)"
        $miJobs.Text      = "Jobs: gateway offline"
        $miProviders.Text = "Providers: —"
        $miReview.Text    = "Open Review Queue"
        $miToggle.Text    = "Start Gateway"
        return
    }

    $jobs = @(Invoke-ApiJson "/jobs?limit=100")
    $reviews = @(Invoke-ApiJson "/reviews?state=pending&limit=100")
    $providers = @(Invoke-ApiJson "/providers")

    $running = @($jobs | Where-Object { $_.status -eq "running" }).Count
    $queued  = @($jobs | Where-Object { $_.status -eq "queued" }).Count
    $pending = @($reviews | Where-Object { $_.job.review -eq "pending" -and $_.job.status -notin @("running", "queued") }).Count
    $provCount = $providers.Count
    $provNames = ($providers | ForEach-Object { $_.name }) -join ", "
    $keyWarns  = @($providers | Where-Object { $_.api_key_warning }).Count

    if ($running -gt 0) {
        $tray.Icon = Get-RunningIcon $running
        $qPart = if ($queued -gt 0) { "+${queued}q" } else { "" }
        $rPart = if ($pending -gt 0) { " · $pending review" } else { "" }
        Set-Tooltip "Subagent Gateway · ${running}${qPart} active$rPart"
    } elseif ($pending -gt 0) {
        $tray.Icon = $IconReview
        Set-Tooltip "Subagent Gateway · $pending pending review ($provCount prov)"
    } else {
        $tray.Icon = $IconIdle
        Set-Tooltip "Subagent Gateway · live ($provCount prov · $BindAddr)"
    }

    $miState.Text = "● Live on $BindAddr"
    $miJobs.Text  = "Jobs: $running running · $queued queued · $pending review"
    if ($provCount -eq 0) {
        $miProviders.Text = "Providers: none registered"
    } else {
        $warnSuffix = if ($keyWarns -gt 0) { " ($keyWarns key warning)" } else { "" }
        $label = if ($provNames.Length -gt 32) { $provNames.Substring(0, 31) + "…" } else { $provNames }
        $miProviders.Text = "Providers ($provCount): $label$warnSuffix"
    }
    $miReview.Text = if ($pending -gt 0) { "Open Review Queue ($pending)" } else { "Open Review Queue" }
    $miToggle.Text = "Stop Gateway"
}

# Left-click opens dashboard directly; right-click shows context menu
$tray.Add_MouseClick({
    param($s, $e)
    if ($e.Button -eq [System.Windows.Forms.MouseButtons]::Left) {
        Start-Process $BaseUrl
    }
})

$miDash.Add_Click({ Start-Process $BaseUrl })
$miReview.Add_Click({ Start-Process "$BaseUrl/#reviews" })

$miToggle.Add_Click({
    if (Test-GatewayAlive) {
        Stop-Gateway
    } else {
        Start-Gateway | Out-Null
        Start-Sleep -Milliseconds 400
    }
    Update-TrayState
})

$miRestart.Add_Click({
    Stop-Gateway
    Start-Sleep -Milliseconds 300
    Start-Gateway | Out-Null
    Start-Sleep -Milliseconds 400
    Update-TrayState
})

$miCopyMcp.Add_Click({
    $snippet = @"
{
  "mcpServers": {
    "subagent-gateway": {
      "command": "subagent",
      "args": ["mcp"],
      "env": {
        "SUBAGENT_URL": "$BaseUrl"
      }
    }
  }
}
"@
    [System.Windows.Forms.Clipboard]::SetText($snippet)
    $tray.ShowBalloonTip(2000, "Subagent Gateway", "Copied MCP server config JSON to clipboard.", [System.Windows.Forms.ToolTipIcon]::Info)
})

$miLog.Add_Click({
    if (-not (Test-Path $LogFile)) { "" | Set-Content -Path $LogFile -Encoding UTF8 }
    Start-Process notepad.exe $LogFile
})

$miExit.Add_Click({
    $timer.Stop()
    Stop-Gateway
    $tray.Visible = $false
    $tray.Dispose()
    foreach ($h in $script:IconHandles) {
        try { [TrayNative]::DestroyIcon($h) | Out-Null } catch {}
    }
    try { $script:Http.Dispose() } catch {}
    try { $mutex.ReleaseMutex(); $mutex.Dispose() } catch {}
    [System.Windows.Forms.Application]::Exit()
})

# Start the gateway immediately on tray launch
Start-Gateway | Out-Null
Start-Sleep -Milliseconds 500
Update-TrayState

# Periodic live telemetry poll
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = $PollIntervalMs
$timer.Add_Tick({ Update-TrayState })
$timer.Start()

[System.Windows.Forms.Application]::Run()
