# Subagent Gateway: Windows tray controller.
# Zero external dependencies: built-in .NET WinForms NotifyIcon with a themed menu
# that follows the Windows light/dark setting and uses Windows 11 rounded corners.
#
# Launch silently:
#   wscript.exe scripts\start_subagent_gateway.vbs
# Or from PowerShell:
#   powershell.exe -NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File scripts\subagent_gateway_tray.ps1
# Render the menu and icons to a PNG without touching the gateway (for checks):
#   powershell.exe -NoProfile -File scripts\subagent_gateway_tray.ps1 -PreviewPath out.png [-PreviewTheme dark|light]
# Open the dashboard window on a page the way the menu does, then exit (for checks):
#   powershell.exe -NoProfile -File scripts\subagent_gateway_tray.ps1 -Open reviews

param(
    [string]$RepoRoot = (Split-Path -Parent $PSScriptRoot),
    [int]$PollIntervalMs = 3000,
    [string]$PreviewPath = "",
    [ValidateSet("", "dark", "light")][string]$PreviewTheme = "",
    [string]$Open = ""
)

$Preview = [bool]$PreviewPath
$OpenOnly = $PSBoundParameters.ContainsKey("Open")
# A tray must never die on a hiccup; a preview is a check, so it must fail loudly.
$ErrorActionPreference = if ($Preview) { "Stop" } else { "SilentlyContinue" }

Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()

Add-Type -ReferencedAssemblies System.Windows.Forms, System.Drawing -TypeDefinition @"
using System;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.IO;
using System.Runtime.InteropServices;
using System.Windows.Forms;

public static class TrayNative {
    [DllImport("user32.dll", CharSet = CharSet.Auto)]
    public static extern bool DestroyIcon(IntPtr handle);

    [DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attribute, ref int value, int size);

    /// Ask Windows 11 for rounded corners and its own shadow; older Windows ignores it.
    public static void RoundCorners(IntPtr hwnd) {
        try { int round = 2; DwmSetWindowAttribute(hwnd, 33, ref round, sizeof(int)); } catch {}
    }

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

public class TrayTheme {
    public Color Back, Hover, Text, Muted, Border, Separator;
    public static TrayTheme Make(bool dark) {
        var t = new TrayTheme();
        if (dark) {
            t.Back = Color.FromArgb(35, 39, 47);   t.Hover = Color.FromArgb(62, 68, 80);
            t.Text = Color.FromArgb(238, 240, 245); t.Muted = Color.FromArgb(162, 171, 188);
            t.Border = Color.FromArgb(57, 62, 73);  t.Separator = Color.FromArgb(57, 62, 73);
        } else {
            t.Back = Color.FromArgb(246, 248, 251); t.Hover = Color.FromArgb(227, 232, 240);
            t.Text = Color.FromArgb(26, 32, 48);    t.Muted = Color.FromArgb(92, 102, 124);
            t.Border = Color.FromArgb(225, 230, 238); t.Separator = Color.FromArgb(225, 230, 238);
        }
        return t;
    }
}

public class TrayRenderer : ToolStripProfessionalRenderer {
    private readonly TrayTheme t;
    public TrayRenderer(TrayTheme theme) : base() { t = theme; RoundedEdges = false; }

    private static GraphicsPath Rounded(Rectangle r, int radius) {
        var p = new GraphicsPath(); int d = radius * 2;
        p.AddArc(r.X, r.Y, d, d, 180, 90); p.AddArc(r.Right - d, r.Y, d, d, 270, 90);
        p.AddArc(r.Right - d, r.Bottom - d, d, d, 0, 90); p.AddArc(r.X, r.Bottom - d, d, d, 90, 90);
        p.CloseFigure(); return p;
    }

    protected override void OnRenderToolStripBackground(ToolStripRenderEventArgs e) {
        e.Graphics.Clear(t.Back);
    }
    protected override void OnRenderToolStripBorder(ToolStripRenderEventArgs e) {
        using (var pen = new Pen(t.Border))
            e.Graphics.DrawRectangle(pen, 0, 0, e.ToolStrip.Width - 1, e.ToolStrip.Height - 1);
    }
    protected override void OnRenderImageMargin(ToolStripRenderEventArgs e) { }
    protected override void OnRenderMenuItemBackground(ToolStripItemRenderEventArgs e) {
        if (!e.Item.Selected || !e.Item.Enabled) return;
        // Inset from the menu edges, not the item edges: items can be wider than the menu shows.
        int width = Math.Min(e.Item.Width, e.ToolStrip.Width - e.Item.Bounds.Left) - 8;
        var r = new Rectangle(4, 1, width, e.Item.Height - 2);
        e.Graphics.SmoothingMode = SmoothingMode.AntiAlias;
        using (var brush = new SolidBrush(t.Hover)) using (var path = Rounded(r, 4))
            e.Graphics.FillPath(brush, path);
    }
    protected override void OnRenderItemText(ToolStripItemTextRenderEventArgs e) {
        string tag = e.Item.Tag as string;
        e.TextColor = (tag == "header") ? t.Text : (tag == "muted" || !e.Item.Enabled) ? t.Muted : t.Text;
        base.OnRenderItemText(e);
    }
    protected override void OnRenderSeparator(ToolStripSeparatorRenderEventArgs e) {
        int y = e.Item.Height / 2;
        using (var pen = new Pen(t.Separator)) e.Graphics.DrawLine(pen, 12, y, e.Item.Width - 12, y);
    }
    protected override void OnRenderArrow(ToolStripArrowRenderEventArgs e) {
        e.ArrowColor = t.Muted; base.OnRenderArrow(e);
    }
}
"@

# --------------------------------------------------------------------- config

function Read-DotEnv([string]$path) {
    $map = @{}
    if (-not (Test-Path $path)) { return $map }
    foreach ($line in (Get-Content $path -Encoding UTF8)) {
        $t = $line.Trim()
        if ($t -eq "" -or $t.StartsWith("#")) { continue }
        $idx = $t.IndexOf("=")
        if ($idx -lt 1) { continue }
        $map[$t.Substring(0, $idx).Trim()] = $t.Substring($idx + 1).Trim().Trim('"').Trim("'")
    }
    return $map
}

$EnvMap   = Read-DotEnv (Join-Path $RepoRoot ".env")
$BindAddr = if ($EnvMap["SUBAGENT_BIND"]) { $EnvMap["SUBAGENT_BIND"] } elseif ($env:SUBAGENT_BIND) { $env:SUBAGENT_BIND } else { "127.0.0.1:8077" }
$Token    = if ($EnvMap["GATEWAY_TOKEN"]) { $EnvMap["GATEWAY_TOKEN"] } elseif ($env:GATEWAY_TOKEN) { $env:GATEWAY_TOKEN } else { "" }
$BindPort = [int]($BindAddr.Split(":")[-1])
$BaseUrl  = "http://$BindAddr"
$DataDir  = Join-Path $RepoRoot "data"
$LogFile  = Join-Path $DataDir "gateway.log"
$Launcher = Join-Path $PSScriptRoot "start_subagent_gateway.vbs"
$RunKey   = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run"
$RunName  = "SubagentGateway"

if (-not $Preview -and -not $OpenOnly) {
    # One tray per user session.
    $createdNew = $false
    $mutex = New-Object System.Threading.Mutex($true, "Global\SubagentGateway_TrayController", [ref]$createdNew)
    if (-not $createdNew) { exit 0 }
    New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
}

function Test-DarkTheme {
    if ($PreviewTheme) { return $PreviewTheme -eq "dark" }
    $v = Get-ItemPropertyValue "HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize" "SystemUsesLightTheme" -ErrorAction SilentlyContinue
    return ($v -ne 1)
}

function Resolve-GatewayExe {
    foreach ($candidate in @(
        (Join-Path $env:USERPROFILE ".cargo\bin\subagent-gateway.exe"),
        (Join-Path $RepoRoot "target\release\subagent-gateway.exe"),
        (Join-Path $RepoRoot "target\debug\subagent-gateway.exe"))) {
        if (Test-Path $candidate) { return $candidate }
    }
    $cmd = Get-Command subagent-gateway -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    return $null
}

function Resolve-AppExe {
    foreach ($candidate in @(
        (Join-Path $env:USERPROFILE ".cargo\bin\subagent-app.exe"),
        (Join-Path $RepoRoot "target\release\subagent-app.exe"),
        (Join-Path $RepoRoot "target\debug\subagent-app.exe"))) {
        if (Test-Path $candidate) { return $candidate }
    }
    $cmd = Get-Command subagent-app -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    return $null
}

# Show the dashboard in its own app window (subagent-app) on a page such as
# "reviews" or "settings/providers". The app keeps one window per gateway, so
# this focuses an open one and moves it to the page. Every menu row, the icon
# and the notifications come through here. Without the app, use the browser.
# No route only brings the window forward; "jobs" goes to the jobs view.
# Returns whether the app window handled it.
function Open-Dashboard([string]$route = "") {
    $exe = Resolve-AppExe
    if ($exe) {
        try {
            $psi = New-Object System.Diagnostics.ProcessStartInfo
            $psi.FileName = $exe
            $psi.WorkingDirectory = $RepoRoot
            $psi.UseShellExecute = $false
            $psi.Arguments = "--url `"$BaseUrl`"" + $(if ($route) { " `"$route`"" } else { "" })
            # The token rides in the environment, not on a command line other processes can read.
            if ($Token) { $psi.EnvironmentVariables["SUBAGENT_TOKEN"] = $Token }
            [void][System.Diagnostics.Process]::Start($psi)
            return $true
        } catch {}
    }
    Start-Process $(if ($route -and $route -ne "jobs") { "$BaseUrl/#$route" } else { $BaseUrl })
    return $false
}

if ($OpenOnly) {
    # A check must fail loudly: exit 2 when the app window could not be used.
    if (Open-Dashboard $Open) { exit 0 } else { exit 2 }
}

# ---------------------------------------------------------------------- icons
# A diamond brand mark with a status dot (green idle, amber running with a
# count, gold review waiting, red stopped).
$script:IconHandles = New-Object System.Collections.Generic.List[IntPtr]

function New-GatewayIcon([System.Drawing.Color]$mark, [System.Drawing.Color]$dot, [string]$badge = "") {
    $size = 32
    $bmp = New-Object System.Drawing.Bitmap($size, $size)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    $g.Clear([System.Drawing.Color]::Transparent)

    $outer = @(
        (New-Object System.Drawing.PointF(15, 3)), (New-Object System.Drawing.PointF(27, 15)),
        (New-Object System.Drawing.PointF(15, 27)), (New-Object System.Drawing.PointF(3, 15)))
    $pen = New-Object System.Drawing.Pen($mark, 2.6)
    $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
    $g.DrawPolygon($pen, $outer)
    $inner = @(
        (New-Object System.Drawing.PointF(15, 10.5)), (New-Object System.Drawing.PointF(19.5, 15)),
        (New-Object System.Drawing.PointF(15, 19.5)), (New-Object System.Drawing.PointF(10.5, 15)))
    $core = New-Object System.Drawing.SolidBrush($mark)
    $g.FillPolygon($core, $inner)

    $ring = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(235, 18, 18, 22), 2.0)
    $fill = New-Object System.Drawing.SolidBrush($dot)
    if ($badge) {
        $g.FillEllipse($fill, 15, 15, 16, 16); $g.DrawEllipse($ring, 15, 15, 16, 16)
        $font = New-Object System.Drawing.Font("Segoe UI", 8.5, [System.Drawing.FontStyle]::Bold)
        $ink = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 12, 12, 14))
        $sf = New-Object System.Drawing.StringFormat
        $sf.Alignment = [System.Drawing.StringAlignment]::Center
        $sf.LineAlignment = [System.Drawing.StringAlignment]::Center
        $g.DrawString($badge, $font, $ink, (New-Object System.Drawing.RectangleF(15, 15.5, 16, 16)), $sf)
        $font.Dispose(); $ink.Dispose(); $sf.Dispose()
    } else {
        $g.FillEllipse($fill, 20, 20, 10, 10); $g.DrawEllipse($ring, 20, 20, 10, 10)
    }
    $fill.Dispose(); $ring.Dispose(); $pen.Dispose(); $core.Dispose(); $g.Dispose()
    $h = $bmp.GetHicon(); $bmp.Dispose()
    $script:IconHandles.Add($h)
    return [System.Drawing.Icon]::FromHandle($h)
}

# A small round status dot for menu rows.
function New-Dot([System.Drawing.Color]$color) {
    $bmp = New-Object System.Drawing.Bitmap(16, 16)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $b = New-Object System.Drawing.SolidBrush($color)
    $g.FillEllipse($b, 4, 4, 8, 8)
    $b.Dispose(); $g.Dispose()
    return $bmp
}

# A check mark drawn in the theme's text color.
function New-Check([System.Drawing.Color]$color) {
    $bmp = New-Object System.Drawing.Bitmap(16, 16)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $p = New-Object System.Drawing.Pen($color, 1.6)
    $p.StartCap = [System.Drawing.Drawing2D.LineCap]::Round; $p.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
    $g.DrawLines($p, @((New-Object System.Drawing.PointF(3.5, 8.5)), (New-Object System.Drawing.PointF(6.5, 11.5)), (New-Object System.Drawing.PointF(12.5, 4.5))))
    $p.Dispose(); $g.Dispose()
    return $bmp
}

$C = @{
    Brand = [System.Drawing.Color]::FromArgb(255, 147, 197, 253)
    Muted = [System.Drawing.Color]::FromArgb(255, 148, 163, 184)
    Green = [System.Drawing.Color]::FromArgb(255, 34, 197, 94)
    Amber = [System.Drawing.Color]::FromArgb(255, 245, 158, 11)
    Gold  = [System.Drawing.Color]::FromArgb(255, 234, 179, 8)
    Red   = [System.Drawing.Color]::FromArgb(255, 239, 68, 68)
}
$IconIdle    = New-GatewayIcon $C.Brand $C.Green
$IconReview  = New-GatewayIcon $C.Brand $C.Gold
$IconStopped = New-GatewayIcon $C.Muted $C.Red
$script:RunningIcons = @{}
function Get-RunningIcon([int]$count) {
    $label = if ($count -gt 9) { "+" } else { [string]$count }
    if (-not $script:RunningIcons.ContainsKey($label)) { $script:RunningIcons[$label] = New-GatewayIcon $C.Brand $C.Amber $label }
    return $script:RunningIcons[$label]
}
$Dot = @{ Green = New-Dot $C.Green; Amber = New-Dot $C.Amber; Gold = New-Dot $C.Gold; Red = New-Dot $C.Red; Gray = New-Dot $C.Muted }

# ----------------------------------------------------------------- gateway io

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
        return ($resp.Content.ReadAsStringAsync().GetAwaiter().GetResult() | ConvertFrom-Json)
    } catch { return $null }
}

function Test-GatewayAlive {
    $h = Invoke-ApiJson "/health"
    return ($null -ne $h -and $h.status -eq "ok")
}

$script:GatewayProc = $null

function Start-Gateway {
    if (Test-GatewayAlive) { return $true }
    $exe = Resolve-GatewayExe
    if (-not $exe) { return $false }
    if ((Test-Path $LogFile) -and ((Get-Item $LogFile).Length -gt 5MB)) {
        "" | Set-Content -Path $LogFile -Encoding UTF8
    }
    try {
        $proc = [TrayNative]::StartGatewayProcess($exe, $RepoRoot, $LogFile)
        if ($null -ne $proc) { $script:GatewayProc = $proc; return $true }
    } catch {}
    return $false
}

# Stop only the gateway this tray controls: the process it started, or the one
# listening on this tray's port. Other gateways on other ports keep running.
function Stop-Gateway {
    if ($null -ne $script:GatewayProc) {
        try {
            if (-not $script:GatewayProc.HasExited) {
                $script:GatewayProc.Kill()
                $script:GatewayProc.WaitForExit(3000) | Out-Null
            }
        } catch {}
        $script:GatewayProc = $null
    }
    $owners = Get-NetTCPConnection -LocalPort $BindPort -State Listen -ErrorAction SilentlyContinue |
        Select-Object -ExpandProperty OwningProcess -Unique
    foreach ($procId in $owners) {
        $p = Get-Process -Id $procId -ErrorAction SilentlyContinue
        if ($p -and $p.ProcessName -eq "subagent-gateway") {
            try { Stop-Process -Id $procId -Force -ErrorAction SilentlyContinue } catch {}
        }
    }
}

function Test-Autostart {
    return [bool](Get-ItemProperty -Path $RunKey -Name $RunName -ErrorAction SilentlyContinue)
}

function Set-Autostart([bool]$on) {
    if ($on) {
        $cmd = "wscript.exe `"$Launcher`""
        New-ItemProperty -Path $RunKey -Name $RunName -Value $cmd -PropertyType String -Force | Out-Null
    } else {
        Remove-ItemProperty -Path $RunKey -Name $RunName -ErrorAction SilentlyContinue
    }
}

# ----------------------------------------------------------------------- menu

$Theme = [TrayTheme]::Make((Test-DarkTheme))
$Check = New-Check $Theme.Text
$UiFont   = New-Object System.Drawing.Font("Segoe UI", 9.5)
$BoldFont = New-Object System.Drawing.Font("Segoe UI Semibold", 9.5)

$menu = New-Object System.Windows.Forms.ContextMenuStrip
$menu.Renderer = New-Object TrayRenderer($Theme)
$menu.ShowImageMargin = $true
$menu.ShowCheckMargin = $false
$menu.Padding = New-Object System.Windows.Forms.Padding(0, 6, 0, 6)
$menu.Font = $UiFont
$menu.BackColor = $Theme.Back

function New-MenuRow([string]$text, [string]$tag = "") {
    $item = New-Object System.Windows.Forms.ToolStripMenuItem($text)
    $item.Padding = New-Object System.Windows.Forms.Padding(2, 5, 12, 5)
    if ($tag) { $item.Tag = $tag }
    return $item
}
function Add-Separator($items) {
    $sep = New-Object System.Windows.Forms.ToolStripSeparator
    $sep.Margin = New-Object System.Windows.Forms.Padding(0, 3, 0, 3)
    [void]$items.Add($sep)
}

$miTitle  = New-MenuRow "Subagent Gateway" "header";  $miTitle.Font = $BoldFont
$miStatus = New-MenuRow "Starting…" "muted"
$miTitle.Enabled = $true
foreach ($i in @($miTitle, $miStatus)) { [void]$menu.Items.Add($i) }
Add-Separator $menu.Items
$miDash      = New-MenuRow "Open dashboard";  $miDash.Font = $BoldFont
$miReview    = New-MenuRow "Results"
$miSettings  = New-MenuRow "Settings…"
$miProviders = New-MenuRow "Providers"
foreach ($i in @($miDash, $miReview, $miSettings, $miProviders)) { [void]$menu.Items.Add($i) }
$miProviders.DropDown.Renderer = $menu.Renderer
$miProviders.DropDown.BackColor = $Theme.Back
$miProviders.DropDown.Padding = New-Object System.Windows.Forms.Padding(0, 6, 0, 6)
Add-Separator $menu.Items
$miToggle  = New-MenuRow "Stop gateway"
$miRestart = New-MenuRow "Restart gateway"
foreach ($i in @($miToggle, $miRestart)) { [void]$menu.Items.Add($i) }
Add-Separator $menu.Items
$miCopyMcp   = New-MenuRow "Copy MCP config"
$miLog       = New-MenuRow "Open log"
$miAutostart = New-MenuRow "Start with Windows"
foreach ($i in @($miCopyMcp, $miLog, $miAutostart)) { [void]$menu.Items.Add($i) }
Add-Separator $menu.Items
$miExit = New-MenuRow "Quit"
[void]$menu.Items.Add($miExit)

# The title row opens the dashboard too, like other tray apps' headers.
$miTitle.Add_Click({ [void](Open-Dashboard) })

# Rounded corners on the menu and its submenu, every time they open.
$menu.Add_Opened({ [TrayNative]::RoundCorners($menu.Handle) })
$miProviders.DropDown.Add_Opened({ [TrayNative]::RoundCorners($miProviders.DropDown.Handle) })

$script:ProvidersSignature = $null
function Set-ProvidersMenu($providers, [bool]$alive) {
    # Rebuild only when something shown changed, and never under an open menu:
    # clearing it there would pull the row from under the pointer.
    $signature = "$alive|" + (($providers | ForEach-Object {
        "$($_.name):$($_.default_model):$(@($_.models).Count):$([bool]$_.api_key_warning)"
    }) -join ";")
    if ($signature -eq $script:ProvidersSignature -or $miProviders.DropDown.Visible) { return }
    $script:ProvidersSignature = $signature
    $items = $miProviders.DropDownItems
    $items.Clear()
    foreach ($p in $providers) {
        $isCli = $p.protocol -eq "cli"
        $detail = if ($p.api_key_warning) { "check key" }
                  elseif ($isCli) { "CLI" }
                  elseif ($p.models.Count -eq 0) { "no models" }
                  elseif ($p.default_model) { [string]$p.default_model } else { "$($p.models.Count) models" }
        if ($detail.Length -gt 28) { $detail = $detail.Substring(0, 27) + "…" }
        $row = New-MenuRow $p.name
        $row.ShortcutKeyDisplayString = $detail
        $row.Image = if ($p.api_key_warning) { $Dot.Amber } elseif (-not $isCli -and $p.models.Count -eq 0) { $Dot.Gray } else { $Dot.Green }
        $row.Add_Click({ [void](Open-Dashboard "settings/providers") })
        [void]$items.Add($row)
    }
    if ($providers.Count -gt 0) { Add-Separator $items }
    $add = New-MenuRow ($(if ($providers.Count -eq 0) { "Add your first provider…" } else { "Manage providers…" }))
    $add.Enabled = $alive
    $add.Add_Click({ [void](Open-Dashboard "settings/providers") })
    [void]$items.Add($add)
}

# ----------------------------------------------------------------------- tray

$tray = New-Object System.Windows.Forms.NotifyIcon
$tray.Icon = $IconStopped
$tray.Text = "Subagent Gateway"
$tray.ContextMenuStrip = $menu
$script:LastPending = -1
$script:BalloonTarget = ""   # the dashboard page a notification click opens

function Set-Tooltip([string]$text) {
    # NotifyIcon.Text throws past 63 characters.
    if ($text.Length -gt 63) { $text = $text.Substring(0, 62) + "…" }
    $tray.Text = $text
}

function Show-State($state) {
    $miAutostart.Image = if ($state.autostart) { $Check } else { $null }
    if (-not $state.alive) {
        $tray.Icon = $IconStopped
        Set-Tooltip "Subagent Gateway: stopped"
        $miStatus.Text  = "Stopped  ·  $BindAddr"
        $miStatus.Image = $Dot.Red
        foreach ($i in @($miDash, $miReview, $miSettings)) { $i.Enabled = $false }
        $miReview.Text  = "Results"
        $miToggle.Text  = "Start gateway"
        $miToggle.Font  = $BoldFont
        $miRestart.Enabled = $false
        $miProviders.Text = "Providers"
        Set-ProvidersMenu @() $false
        return
    }
    foreach ($i in @($miDash, $miReview, $miSettings, $miRestart)) { $i.Enabled = $true }
    $miToggle.Text = "Stop gateway"
    $miToggle.Font = $UiFont

    $running = $state.running; $queued = $state.queued; $pending = $state.pending
    $parts = @()
    if ($running -gt 0) { $parts += "$running running" }
    if ($queued -gt 0)  { $parts += "$queued queued" }
    if ($pending -gt 0) { $parts += "$pending with the main agent" }
    if ($parts.Count -eq 0) { $parts += "Idle" }
    $miStatus.Text = ($parts -join "  ·  ")
    $miStatus.Image = if ($running -gt 0) { $Dot.Amber } elseif ($pending -gt 0) { $Dot.Gold } else { $Dot.Green }
    $miReview.Text = if ($pending -gt 0) { "Results  ($pending with the main agent)" } else { "Results" }

    $n = $state.providers.Count
    $miProviders.Text = if ($n -eq 0) { "Providers  (none yet)" } else { "Providers  ($n)" }
    Set-ProvidersMenu $state.providers $true

    if ($running -gt 0) {
        $tray.Icon = Get-RunningIcon $running
        Set-Tooltip ("Subagent Gateway: " + ($parts -join ", "))
    } elseif ($pending -gt 0) {
        $tray.Icon = $IconReview
        Set-Tooltip "Subagent Gateway: $pending with the main agent"
    } else {
        $tray.Icon = $IconIdle
        Set-Tooltip ("Subagent Gateway: idle, $n provider" + $(if ($n -eq 1) { "" } else { "s" }))
    }
}

function Get-State {
    $state = @{ alive = (Test-GatewayAlive); autostart = (Test-Autostart); running = 0; queued = 0; pending = 0; providers = @() }
    if (-not $state.alive) { return $state }
    # A failed call returns $null, and @($null) counts as one row: drop it.
    $jobs      = @(Invoke-ApiJson "/jobs?limit=100" | Where-Object { $_ })
    $reviews   = @(Invoke-ApiJson "/reviews?state=pending&limit=100" | Where-Object { $_ })
    $state.providers = @(Invoke-ApiJson "/providers" | Where-Object { $_ })
    $state.running = @($jobs | Where-Object { $_.status -eq "running" }).Count
    $state.queued  = @($jobs | Where-Object { $_.status -eq "queued" }).Count
    $state.pending = @($reviews | Where-Object { $_.job.review -eq "pending" -and $_.job.status -notin @("running", "queued") }).Count
    return $state
}

function Update-TrayState {
    $state = Get-State
    Show-State $state
    # Say so once when new work lands in the review queue (not on startup).
    if ($state.alive -and $script:LastPending -ge 0 -and $state.pending -gt $script:LastPending) {
        $new = $state.pending - $script:LastPending
        $script:BalloonTarget = "reviews"
        $tray.ShowBalloonTip(4000, "Subagent finished",
            ("{0} result{1} with the main agent. Click to look." -f $new, $(if ($new -eq 1) { "" } else { "s" })),
            [System.Windows.Forms.ToolTipIcon]::Info)
    }
    $script:LastPending = if ($state.alive) { $state.pending } else { -1 }
}

# -------------------------------------------------------------------- preview
# Draw the menu in a sample state, plus every icon, into one PNG.
if ($Preview) {
    $sample = @{
        alive = $true; autostart = $true; running = 2; queued = 1; pending = 3
        providers = @(
            [pscustomobject]@{ name = "tokenrouter"; protocol = "auto"; models = @("a", "b", "c"); default_model = "glm-5.3-flash"; api_key_warning = $null },
            [pscustomobject]@{ name = "subquant"; protocol = "auto"; models = @("x"); default_model = "subq-savant-1.4"; api_key_warning = $null },
            [pscustomobject]@{ name = "openrouter"; protocol = "auto"; models = @(); default_model = $null; api_key_warning = "OPENROUTER_API_KEY is not set" },
            [pscustomobject]@{ name = "claude-sub"; protocol = "cli"; models = @(); default_model = $null; api_key_warning = $null })
    }
    $shots = @()
    foreach ($state in @($sample, @{ alive = $false; autostart = $false; providers = @() })) {
        Show-State $state
        $menu.Show(-4000, -4000)
        if ($state.alive) { $miDash.Select() }
        [System.Windows.Forms.Application]::DoEvents()
        $bmp = New-Object System.Drawing.Bitmap($menu.Width, $menu.Height)
        $menu.DrawToBitmap($bmp, (New-Object System.Drawing.Rectangle(0, 0, $menu.Width, $menu.Height)))
        $shots += $bmp
        if ($state.alive) {
            $miProviders.ShowDropDown(); [System.Windows.Forms.Application]::DoEvents()
            $dd = $miProviders.DropDown
            $sub = New-Object System.Drawing.Bitmap($dd.Width, $dd.Height)
            $dd.DrawToBitmap($sub, (New-Object System.Drawing.Rectangle(0, 0, $dd.Width, $dd.Height)))
            $shots += $sub
            $miProviders.HideDropDown()
        }
        $menu.Close()
    }
    $icons = @($IconIdle, (Get-RunningIcon 2), $IconReview, $IconStopped)
    $gap = 24
    $w = [int](($shots | Measure-Object -Property Width -Sum).Sum + $gap * ($shots.Count + 1))
    $h = [int]((($shots | Measure-Object -Property Height -Maximum).Maximum) + 2 * $gap + 48)
    $canvas = New-Object System.Drawing.Bitmap($w, $h)
    $g = [System.Drawing.Graphics]::FromImage($canvas)
    $g.Clear($(if ($Theme.Back.R -lt 128) { [System.Drawing.Color]::FromArgb(14, 14, 16) } else { [System.Drawing.Color]::FromArgb(222, 226, 232) }))
    $x = $gap
    foreach ($s in $shots) { $g.DrawImage($s, $x, $gap); $x += $s.Width + $gap }
    $x = $gap
    foreach ($ic in $icons) { $g.DrawIcon($ic, (New-Object System.Drawing.Rectangle($x, ($h - 40), 32, 32))); $x += 48 }
    $g.Dispose()
    $canvas.Save($PreviewPath, [System.Drawing.Imaging.ImageFormat]::Png)
    Write-Output "preview written: $PreviewPath ($w x $h)"
    exit 0
}

# --------------------------------------------------------------------- events

$tray.Add_MouseClick({
    param($s, $e)
    if ($e.Button -eq [System.Windows.Forms.MouseButtons]::Left) { [void](Open-Dashboard) }
})
$tray.Add_BalloonTipClicked({ [void](Open-Dashboard $script:BalloonTarget) })
$miDash.Add_Click({ [void](Open-Dashboard) })
$miReview.Add_Click({ [void](Open-Dashboard "reviews") })
$miSettings.Add_Click({ [void](Open-Dashboard "settings/providers") })

$miToggle.Add_Click({
    if (Test-GatewayAlive) { Stop-Gateway } else { Start-Gateway | Out-Null; Start-Sleep -Milliseconds 500 }
    Update-TrayState
})
$miRestart.Add_Click({
    Stop-Gateway
    Start-Sleep -Milliseconds 300
    Start-Gateway | Out-Null
    Start-Sleep -Milliseconds 500
    Update-TrayState
})
$miCopyMcp.Add_Click({
    $snippet = @"
{
  "mcpServers": {
    "subagent-gateway": {
      "command": "subagent",
      "args": ["mcp"],
      "env": { "SUBAGENT_URL": "$BaseUrl" }
    }
  }
}
"@
    [System.Windows.Forms.Clipboard]::SetText($snippet)
    $script:BalloonTarget = "settings/connect"
    $tray.ShowBalloonTip(2500, "MCP config copied", "Paste it into your agent's MCP settings.", [System.Windows.Forms.ToolTipIcon]::Info)
})
$miLog.Add_Click({
    if (-not (Test-Path $LogFile)) { "" | Set-Content -Path $LogFile -Encoding UTF8 }
    Start-Process notepad.exe $LogFile
})
$miAutostart.Add_Click({
    Set-Autostart (-not (Test-Autostart))
    $miAutostart.Image = if (Test-Autostart) { $Check } else { $null }
})
$miExit.Add_Click({
    $timer.Stop()
    Stop-Gateway
    $tray.Visible = $false
    $tray.Dispose()
    foreach ($h in $script:IconHandles) { try { [TrayNative]::DestroyIcon($h) | Out-Null } catch {} }
    try { $script:Http.Dispose() } catch {}
    try { $mutex.ReleaseMutex(); $mutex.Dispose() } catch {}
    [System.Windows.Forms.Application]::Exit()
})

$tray.Visible = $true
Start-Gateway | Out-Null
Start-Sleep -Milliseconds 500
Update-TrayState

$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = $PollIntervalMs
$timer.Add_Tick({ Update-TrayState })
$timer.Start()

[System.Windows.Forms.Application]::Run()
