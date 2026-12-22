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
    public bool Dark;
    /// Mark: the neutral parts of the tray icon.
    public Color Mark, Back, Hover, Text, Muted, Off, Border, Separator;
    public static TrayTheme Make(bool dark) {
        var t = new TrayTheme { Dark = dark, Mark = dark ? Color.White : Color.FromArgb(32, 32, 32) };
        if (dark) {
            t.Back = Color.FromArgb(18, 18, 18);   t.Hover = Color.FromArgb(42, 42, 42);
            t.Text = Color.FromArgb(230, 230, 230); t.Muted = Color.FromArgb(154, 154, 154); t.Off = Color.FromArgb(105, 105, 105);
            t.Border = Color.FromArgb(47, 47, 47);  t.Separator = Color.FromArgb(47, 47, 47);
        } else {
            t.Back = Color.FromArgb(255, 255, 255); t.Hover = Color.FromArgb(232, 232, 232);
            t.Text = Color.FromArgb(26, 26, 26);    t.Muted = Color.FromArgb(99, 99, 99); t.Off = Color.FromArgb(160, 160, 160);
            t.Border = Color.FromArgb(226, 226, 226); t.Separator = Color.FromArgb(226, 226, 226);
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
    // Icons and text are centred on the row by hand: WinForms places each from
    // its own padding, which leaves them a few pixels apart.
    protected override void OnRenderItemImage(ToolStripItemImageRenderEventArgs e) {
        if (e.Image == null) return;
        var at = new Rectangle(11, (e.Item.Height - 16) / 2, 16, 16);
        if (e.Item.Enabled) { e.Graphics.DrawImage(e.Image, at); return; }
        using (var faded = new System.Drawing.Imaging.ImageAttributes()) {
            faded.SetColorMatrix(new System.Drawing.Imaging.ColorMatrix { Matrix33 = 0.45f });
            e.Graphics.DrawImage(e.Image, at, 0, 0, e.Image.Width, e.Image.Height, GraphicsUnit.Pixel, faded);
        }
    }
    protected override void OnRenderItemText(ToolStripItemTextRenderEventArgs e) {
        var row = e.Item as ToolStripMenuItem;
        bool detail = row != null && (e.TextFormat & TextFormatFlags.Right) != 0;
        Color color = (detail || (e.Item.Tag as string) == "muted") ? t.Muted : t.Text;
        if (!e.Item.Enabled) color = t.Off;
        var box = new Rectangle(e.TextRectangle.X, 0, e.TextRectangle.Width, e.Item.Height);
        var how = TextFormatFlags.VerticalCenter | TextFormatFlags.SingleLine | TextFormatFlags.NoPrefix
            | (detail ? TextFormatFlags.Right : TextFormatFlags.Left);
        TextRenderer.DrawText(e.Graphics, e.Text, e.TextFont, box, color, how);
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
$Theme = [TrayTheme]::Make((Test-DarkTheme))

# The diamond mark, one shape per state so it reads without its colour:
#   idle     neutral outline and centre      working  solid blue, jobs running inside
#   results  outline with a blue centre      stopped  faint outline with a red slash
# Neutral parts follow the taskbar: white on dark, near black on light.
$script:IconHandles = New-Object System.Collections.Generic.List[IntPtr]

$C = @{
    Blue  = [System.Drawing.Color]::FromArgb(255, 26, 122, 240)
    Green = [System.Drawing.Color]::FromArgb(255, 52, 178, 108)
    Amber = [System.Drawing.Color]::FromArgb(255, 224, 146, 32)
    Gray  = [System.Drawing.Color]::FromArgb(255, 138, 138, 138)
    Red   = [System.Drawing.Color]::FromArgb(255, 240, 82, 70)
    White = [System.Drawing.Color]::White
}

function New-Canvas([int]$size) {
    $bmp = New-Object System.Drawing.Bitmap($size, $size)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    return @($bmp, $g)
}

function New-Diamond([single]$reach) {
    return [System.Drawing.PointF[]]@(
        (New-Object System.Drawing.PointF(16, (16 - $reach))), (New-Object System.Drawing.PointF((16 + $reach), 16)),
        (New-Object System.Drawing.PointF(16, (16 + $reach))), (New-Object System.Drawing.PointF((16 - $reach), 16)))
}

function New-Stroke([System.Drawing.Color]$color, [single]$width) {
    $pen = New-Object System.Drawing.Pen($color, $width)
    $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round
    $pen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round; $pen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
    return $pen
}

# Drawn at 32 px with heavy lines: Windows shows it at 16 to 24.
function New-GatewayIcon([string]$state, [string]$count = "") {
    $bmp, $g = New-Canvas 32
    $mark = $Theme.Mark
    if ($state -eq "working") {
        $fill = New-Object System.Drawing.SolidBrush($C.Blue); $edge = New-Stroke $C.Blue 4
        $g.FillPolygon($fill, (New-Diamond 13.5)); $g.DrawPolygon($edge, (New-Diamond 13.5))
        $font = New-Object System.Drawing.Font("Segoe UI", 17, [System.Drawing.FontStyle]::Bold, [System.Drawing.GraphicsUnit]::Pixel)
        # The digit's own outline is centred; a font's line box would sit it low.
        $path = New-Object System.Drawing.Drawing2D.GraphicsPath
        $path.AddString($count, $font.FontFamily, [int]$font.Style, 19, (New-Object System.Drawing.PointF(0, 0)), [System.Drawing.StringFormat]::GenericTypographic)
        $b = $path.GetBounds()
        $move = New-Object System.Drawing.Drawing2D.Matrix
        $move.Translate((16 - $b.X - $b.Width / 2), (16 - $b.Y - $b.Height / 2))
        $path.Transform($move)
        $ink = New-Object System.Drawing.SolidBrush($C.White)
        $g.FillPath($ink, $path)
        foreach ($d in @($fill, $edge, $font, $path, $move, $ink)) { $d.Dispose() }
    } else {
        $outline = if ($state -eq "stopped") { $C.Gray } else { $mark }
        $edge = New-Stroke $outline 3.4
        $g.DrawPolygon($edge, (New-Diamond 13))
        if ($state -eq "stopped") {
            $slash = New-Stroke $C.Red 4
            $g.DrawLine($slash, 7, 25, 25, 7); $slash.Dispose()
        } else {
            $core = New-Object System.Drawing.SolidBrush($(if ($state -eq "results") { $C.Blue } else { $mark }))
            $g.FillPolygon($core, (New-Diamond $(if ($state -eq "results") { 7.5 } else { 5.5 }))); $core.Dispose()
        }
        $edge.Dispose()
    }
    $g.Dispose()
    $h = $bmp.GetHicon(); $bmp.Dispose()
    $script:IconHandles.Add($h)
    return [System.Drawing.Icon]::FromHandle($h)
}

$script:Icons = @{}
function Get-GatewayIcon([string]$state, [int]$running = 0) {
    $count = if ($state -ne "working") { "" } elseif ($running -gt 9) { "+" } else { [string]$running }
    $key = "$($Theme.Dark)|$state|$count"
    if (-not $script:Icons.ContainsKey($key)) {
        $icon = New-GatewayIcon $state $count
        # Without an icon there is no way into the menu: keep the old one, try again next time.
        if (-not $icon) { return $tray.Icon }
        $script:Icons[$key] = $icon
    }
    return $script:Icons[$key]
}

# A small round status dot for menu rows.
function New-Dot([System.Drawing.Color]$color) {
    $bmp, $g = New-Canvas 16
    $b = New-Object System.Drawing.SolidBrush($color)
    $g.FillEllipse($b, 4, 4, 8, 8)
    $b.Dispose(); $g.Dispose()
    return $bmp
}
$Dot = @{ Green = New-Dot $C.Green; Blue = New-Dot $C.Blue; Amber = New-Dot $C.Amber; Red = New-Dot $C.Red; Gray = New-Dot $C.Gray }

# A menu row's icon, from the symbol font Windows 10 and 11 ship with.
function New-Glyph([int]$code, [System.Drawing.Color]$color) {
    $bmp, $g = New-Canvas 16
    $font = New-Object System.Drawing.Font("Segoe MDL2 Assets", 14, [System.Drawing.FontStyle]::Regular, [System.Drawing.GraphicsUnit]::Pixel)
    $b = New-Object System.Drawing.SolidBrush($color)
    $g.DrawString([string][char]$code, $font, $b, 1, 1, [System.Drawing.StringFormat]::GenericTypographic)
    $b.Dispose(); $font.Dispose(); $g.Dispose()
    return $bmp
}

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

$UiFont   = New-Object System.Drawing.Font("Segoe UI", 9.5)
$BoldFont = New-Object System.Drawing.Font("Segoe UI Semibold", 9.5)

$menu = New-Object System.Windows.Forms.ContextMenuStrip
$menu.ShowImageMargin = $true
$menu.ShowCheckMargin = $false
$menu.Padding = New-Object System.Windows.Forms.Padding(0, 6, 0, 6)
$menu.Font = $UiFont

$script:Glyphs = @{}   # row -> symbol, so a theme change can redraw them
function New-MenuRow([string]$text, [string]$tag = "", [int]$glyph = 0) {
    $item = New-Object System.Windows.Forms.ToolStripMenuItem($text)
    $item.Padding = New-Object System.Windows.Forms.Padding(2, 6, 12, 6)
    if ($glyph) { $script:Glyphs[$item] = $glyph }
    if ($tag) { $item.Tag = $tag }
    return $item
}
function Add-Separator($items) {
    $sep = New-Object System.Windows.Forms.ToolStripSeparator
    $sep.Margin = New-Object System.Windows.Forms.Padding(0, 3, 0, 3)
    [void]$items.Add($sep)
}

# Everyday rows first; what you set up once, and what stops things, one level down.
$miTitle  = New-MenuRow "Subagent Gateway" "header";  $miTitle.Font = $BoldFont
$miStatus = New-MenuRow "Starting…" "muted"
foreach ($i in @($miTitle, $miStatus)) { [void]$menu.Items.Add($i) }
Add-Separator $menu.Items
$miStart    = New-MenuRow "Start gateway" "" 0xE768;  $miStart.Font = $BoldFont
$miDash     = New-MenuRow "Open dashboard" "" 0xE80F
$miReview   = New-MenuRow "Results" "" 0xE73A
$miSettings = New-MenuRow "Settings" "" 0xE713
foreach ($i in @($miStart, $miDash, $miReview, $miSettings)) { [void]$menu.Items.Add($i) }
Add-Separator $menu.Items
$miProviders = New-MenuRow "Providers" "" 0xE950
$miConnect   = New-MenuRow "Connect agents" "" 0xE71B
$miGateway   = New-MenuRow "Gateway" "" 0xE7F4
foreach ($i in @($miProviders, $miConnect, $miGateway)) { [void]$menu.Items.Add($i) }
Add-Separator $menu.Items
$miExit = New-MenuRow "Quit and stop the gateway" "" 0xE7E8
[void]$menu.Items.Add($miExit)

$miCopyMcp = New-MenuRow "Copy MCP config" "" 0xE8C8
$miConnectPage = New-MenuRow "Skill, CLI and other ways…" "" 0xE8A7
foreach ($i in @($miCopyMcp, $miConnectPage)) { [void]$miConnect.DropDownItems.Add($i) }

$miAutostart = New-MenuRow "Start with Windows"
$miLog       = New-MenuRow "Open log" "" 0xE8A5
$miRestart   = New-MenuRow "Restart" "" 0xE72C
$miStop      = New-MenuRow "Stop" "" 0xE71A
foreach ($i in @($miAutostart, $miLog)) { [void]$miGateway.DropDownItems.Add($i) }
Add-Separator $miGateway.DropDownItems
foreach ($i in @($miRestart, $miStop)) { [void]$miGateway.DropDownItems.Add($i) }

# The title row opens the dashboard too, like other tray apps' headers.
$miTitle.Add_Click({ [void](Open-Dashboard) })

# Rounded corners on the menu and its submenus, every time they open.
$menu.Add_Opened({ [TrayNative]::RoundCorners($menu.Handle) })
foreach ($parent in @($miProviders, $miConnect, $miGateway)) {
    $parent.DropDown.Padding = New-Object System.Windows.Forms.Padding(0, 6, 0, 6)
    $parent.DropDown.Add_Opened({ param($s, $e) [TrayNative]::RoundCorners($s.Handle) })
}

# Paint the menu in the Windows theme; again when it changes, or a white icon
# would be lost on a taskbar that turned light.
function Set-MenuTheme {
    $renderer = New-Object TrayRenderer($Theme)
    foreach ($strip in @($menu, $miProviders.DropDown, $miConnect.DropDown, $miGateway.DropDown)) {
        $strip.Renderer = $renderer
        $strip.BackColor = $Theme.Back
    }
    foreach ($row in @($script:Glyphs.Keys)) { $row.Image = New-Glyph $script:Glyphs[$row] $Theme.Muted }
    $script:Check = New-Glyph 0xE73E $Theme.Text
}
Set-MenuTheme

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
$tray.Icon = Get-GatewayIcon "stopped"
$tray.Text = "Subagent Gateway"
$tray.ContextMenuStrip = $menu
$script:LastPending = -1
$script:BalloonTarget = ""   # the dashboard page a notification click opens

function Set-Tooltip([string]$text) {
    # NotifyIcon.Text throws past 63 characters.
    if ($text.Length -gt 63) { $text = $text.Substring(0, 62) + "…" }
    $tray.Text = $text
}

# Stopping loses running and waiting jobs, so the rows that do it say how many.
function Get-EndsNote([int]$jobs) {
    if ($jobs -eq 0) { return "" }
    return "ends $jobs job" + $(if ($jobs -eq 1) { "" } else { "s" })
}

# Which rows show. Never under an open menu: one late answer from the gateway
# would shrink it and slide Quit under the pointer.
$script:Alive = $false
function Set-Rows {
    $miStart.Visible = -not $script:Alive
    foreach ($i in @($miDash, $miReview, $miSettings)) { $i.Visible = $script:Alive }
}
$menu.Add_Opening({ Set-Rows })

function Show-State($state) {
    $miAutostart.Image = if ($state.autostart) { $script:Check } else { $null }
    $alive = [bool]$state.alive
    $script:Alive = $alive
    if (-not $menu.Visible) { Set-Rows }
    foreach ($i in @($miDash, $miReview, $miSettings, $miConnectPage, $miRestart, $miStop)) { $i.Enabled = $alive }
    if ($alive -or -not $menu.Visible) {
        $ends = Get-EndsNote $(if ($alive) { $state.running + $state.queued } else { 0 })
        foreach ($i in @($miRestart, $miStop, $miExit)) { $i.ShortcutKeyDisplayString = $ends }
    }
    if (-not $alive) {
        $tray.Icon = Get-GatewayIcon "stopped"
        Set-Tooltip "Subagent Gateway: stopped"
        $miStatus.Text  = "Stopped  ·  $BindAddr"
        $miStatus.Image = $Dot.Red
        Set-ProvidersMenu @() $false
        return
    }

    $running = $state.running; $queued = $state.queued; $pending = $state.pending
    $parts = @()
    if ($running -gt 0) { $parts += "$running working" }
    if ($queued -gt 0)  { $parts += "$queued waiting" }
    if ($pending -gt 0) { $parts += "$pending with the main agent" }
    if ($parts.Count -eq 0) { $parts += "Idle" }
    $miStatus.Text = ($parts -join "  ·  ")
    $miStatus.Image = if ($running -gt 0) { $Dot.Blue } else { $Dot.Green }
    $miReview.ShortcutKeyDisplayString = if ($pending -gt 0) { "$pending new" } else { "" }

    $n = $state.providers.Count
    Set-ProvidersMenu $state.providers $true

    if ($running -gt 0) {
        $tray.Icon = Get-GatewayIcon "working" $running
        Set-Tooltip ("Subagent Gateway: " + ($parts -join ", "))
    } elseif ($pending -gt 0) {
        $tray.Icon = Get-GatewayIcon "results"
        Set-Tooltip "Subagent Gateway: $pending with the main agent"
    } else {
        $tray.Icon = Get-GatewayIcon "idle"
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
    $dark = Test-DarkTheme
    if ($dark -ne $Theme.Dark -and -not $menu.Visible) {
        $script:Theme = [TrayTheme]::Make($dark)
        Set-MenuTheme
    }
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
        if ($state.alive) { foreach ($parent in @($miProviders, $miConnect, $miGateway)) {
            $parent.ShowDropDown(); [System.Windows.Forms.Application]::DoEvents()
            $dd = $parent.DropDown
            $sub = New-Object System.Drawing.Bitmap($dd.Width, $dd.Height)
            $dd.DrawToBitmap($sub, (New-Object System.Drawing.Rectangle(0, 0, $dd.Width, $dd.Height)))
            $shots += $sub
            $parent.HideDropDown()
        } }
        $menu.Close()
    }
    $icons = @((Get-GatewayIcon "idle"), (Get-GatewayIcon "working" 2), (Get-GatewayIcon "working" 12), (Get-GatewayIcon "results"), (Get-GatewayIcon "stopped"))
    $gap = 24
    $w = [int](($shots | Measure-Object -Property Width -Sum).Sum + $gap * ($shots.Count + 1))
    $h = [int]((($shots | Measure-Object -Property Height -Maximum).Maximum) + 2 * $gap + 48)
    $canvas = New-Object System.Drawing.Bitmap($w, $h)
    $g = [System.Drawing.Graphics]::FromImage($canvas)
    $g.Clear($(if ($Theme.Back.R -lt 128) { [System.Drawing.Color]::FromArgb(28, 28, 28) } else { [System.Drawing.Color]::FromArgb(222, 226, 232) }))
    $x = $gap
    foreach ($s in $shots) { $g.DrawImage($s, $x, $gap); $x += $s.Width + $gap }
    $x = $gap
    # Full size, then at the 20 and 16 px a taskbar really uses.
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    foreach ($px in @(32, 20, 16)) {
        foreach ($ic in $icons) { $pic = $ic.ToBitmap(); $g.DrawImage($pic, $x, ($h - 24 - $px / 2), $px, $px); $pic.Dispose(); $x += $px + 14 }
        $x += 24
    }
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

$miConnectPage.Add_Click({ [void](Open-Dashboard "settings/connect") })

$miStart.Add_Click({
    Start-Gateway | Out-Null
    Start-Sleep -Milliseconds 500
    Update-TrayState
})
$miStop.Add_Click({
    Stop-Gateway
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
    $miAutostart.Image = if (Test-Autostart) { $script:Check } else { $null }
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
