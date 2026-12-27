# Resizes the real settings window on Windows and checks the minimum size and that size and position are remembered.
# ASCII only: Windows PowerShell 5 reads files without BOM as ANSI
$ErrorActionPreference = 'Stop'
$out = Join-Path (Get-Location) 'dist\window-test'; New-Item -ItemType Directory -Force $out | Out-Null
Push-Location manager; cargo build --release; if ($LASTEXITCODE) { throw 'build' }; Pop-Location
$exe = Join-Path (Get-Location) 'manager\target\release\ClaudyManager.exe'
$env:USERPROFILE = Join-Path $env:RUNNER_TEMP 'claudy-home'; New-Item -ItemType Directory -Force $env:USERPROFILE | Out-Null
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System; using System.Text; using System.Collections.Generic; using System.Drawing; using System.Runtime.InteropServices;
public static class W {
  public struct R { public int L, T, Rt, B; }
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out R r);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out R r);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int t, uint f);
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int i);
  [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
  public delegate bool P(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(P p, IntPtr l);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  public static string List(uint pid) { var o = new StringBuilder(); EnumWindows((h, l) => { uint q; GetWindowThreadProcessId(h, out q); if (q == pid) { var t = new StringBuilder(200); GetWindowText(h, t, 200); o.AppendLine(h + " visible=" + IsWindowVisible(h) + " [" + t + "] " + Rect(h)); } return true; }, IntPtr.Zero); return o.ToString(); }
  // the settings window: visible, titled "Claudy ..."
  public static IntPtr Find(uint pid) { IntPtr f = IntPtr.Zero; EnumWindows((h, l) => { uint q; GetWindowThreadProcessId(h, out q); if (q == pid && IsWindowVisible(h)) { var t = new StringBuilder(200); GetWindowText(h, t, 200); if (t.ToString().StartsWith("Claudy")) { f = h; return false; } } return true; }, IntPtr.Zero); return f; }
  [StructLayout(LayoutKind.Sequential)] public struct M { public int rx, ry, mx, my, px, py, minX, minY, maxX, maxY; }
  [DllImport("user32.dll", EntryPoint = "SendMessageW")] static extern IntPtr SendMinMax(IntPtr h, uint m, IntPtr w, ref M l);
  // the smallest size Windows lets the user drag this window to
  public static string MinTrack(IntPtr h) { var m = new M(); SendMinMax(h, 0x24, IntPtr.Zero, ref m); return m.minX + "," + m.minY; }
  public static string Rect(IntPtr h) { R r; GetWindowRect(h, out r); return r.L + "," + r.T + "," + (r.Rt - r.L) + "," + (r.B - r.T); }
  public static string Client(IntPtr h) { R r; GetClientRect(h, out r); return r.Rt + "," + r.B; }
  public static void Shot(IntPtr h, string p) { R r; GetWindowRect(h, out r); using (var b = new Bitmap(r.Rt - r.L, r.B - r.T)) { using (var g = Graphics.FromImage(b)) { var d = g.GetHdc(); PrintWindow(h, d, 2); g.ReleaseHdc(d); } b.Save(p); } }
}
'@
[void][W]::SetProcessDPIAware()
function Start-App {
  $p = Start-Process $exe -PassThru -RedirectStandardError "$out\err.txt" -RedirectStandardOutput "$out\out.txt"; $null = $p.Handle; $h = [IntPtr]::Zero
  for ($i = 0; $i -lt 60 -and $h -eq [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 500; $h = [W]::Find($p.Id) }
  Start-Sleep 5; $h = [W]::Find($p.Id)
  if ($p.HasExited) { [Console]::WriteLine((Get-Content "$out\err.txt" -Raw)); throw "app exited $($p.ExitCode)" }
  if ($h -eq [IntPtr]::Zero) { [Console]::WriteLine([W]::List($p.Id)); throw 'no window' }
  $script:h = $h; $script:p = $p
}
$env:RUST_BACKTRACE = '1'
Start-App
"first  $([W]::Rect($h)) client $([W]::Client($h))"
$style = [W]::GetWindowLong($h, -16)
if (-not ($style -band 0x40000)) { throw 'no sizing border' }
if (-not ($style -band 0x10000)) { throw 'no maximize box' }
[void][W]::SetWindowPos($h, 0, 60, 40, 940, 700, 0x14); Start-Sleep 2
"big    $([W]::Rect($h))"; if ([W]::Rect($h) -ne '60,40,940,700') { throw 'resize' }
[W]::Shot($h, "$out\windows-big.png")
# SetWindowPos is not limited by the minimum, dragging is. The frame is outer minus client
$o = [W]::Rect($h).Split(','); $c = [W]::Client($h).Split(',')
$want = "$(640 + [int]$o[2] - [int]$c[0]),$(440 + [int]$o[3] - [int]$c[1])"
"min    $([W]::MinTrack($h)) want $want"; if ([W]::MinTrack($h) -ne $want) { throw 'minimum' }
[void][W]::SetWindowPos($h, 0, 60, 40, 900, 660, 0x14); Start-Sleep 1
[void][W]::SendMessage($h, 0x10, 0, 0); Start-Sleep 2
Get-Content "$env:USERPROFILE\.claudy\window.json"
Stop-Process -Id $p.Id -Force; Start-Sleep 2
Start-App; "again  $([W]::Rect($h))"
if ([W]::Rect($h) -ne '60,40,900,660') { throw 'not remembered' }
Stop-Process -Id $p.Id -Force
'window test passed'
