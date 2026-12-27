# Resizes the real settings window on Windows and checks the minimum size and that size and position are remembered.
# ASCII only: Windows PowerShell 5 reads files without BOM as ANSI
$ErrorActionPreference = 'Stop'
$out = Join-Path (Get-Location) 'dist\window-test'; New-Item -ItemType Directory -Force $out | Out-Null
Push-Location manager; cargo build --release; if ($LASTEXITCODE) { throw 'build' }; Pop-Location
$exe = Join-Path (Get-Location) 'manager\target\release\ClaudyManager.exe'
$env:USERPROFILE = Join-Path $env:RUNNER_TEMP 'claudy-home'; New-Item -ItemType Directory -Force $env:USERPROFILE | Out-Null
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System; using System.Drawing; using System.Runtime.InteropServices;
public static class W {
  public struct R { public int L, T, Rt, B; }
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out R r);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out R r);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr a, int x, int y, int w, int t, uint f);
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr h, int i);
  [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
  public static string Rect(IntPtr h) { R r; GetWindowRect(h, out r); return r.L + "," + r.T + "," + (r.Rt - r.L) + "," + (r.B - r.T); }
  public static string Client(IntPtr h) { R r; GetClientRect(h, out r); return r.Rt + "," + r.B; }
  public static void Shot(IntPtr h, string p) { R r; GetWindowRect(h, out r); using (var b = new Bitmap(r.Rt - r.L, r.B - r.T)) { using (var g = Graphics.FromImage(b)) { var d = g.GetHdc(); PrintWindow(h, d, 2); g.ReleaseHdc(d); } b.Save(p); } }
}
'@
[void][W]::SetProcessDPIAware()
function Start-App { $p = Start-Process $exe -PassThru; for ($i = 0; $i -lt 60; $i++) { Start-Sleep -Milliseconds 500; $p.Refresh(); if ($p.MainWindowHandle -ne 0) { break } }; if ($p.MainWindowHandle -eq 0) { throw 'no window' }; Start-Sleep 5; $p }
$p = Start-App; $h = $p.MainWindowHandle
"first  $([W]::Rect($h)) client $([W]::Client($h))"
$style = [W]::GetWindowLong($h, -16)
if (-not ($style -band 0x40000)) { throw 'no sizing border' }
if (-not ($style -band 0x10000)) { throw 'no maximize box' }
[void][W]::SetWindowPos($h, 0, 60, 40, 940, 700, 0x14); Start-Sleep 2
"big    $([W]::Rect($h))"; if ([W]::Rect($h) -ne '60,40,940,700') { throw 'resize' }
[W]::Shot($h, "$out\windows-big.png")
[void][W]::SetWindowPos($h, 0, 60, 40, 300, 200, 0x14); Start-Sleep 1
"min    $([W]::Rect($h)) client $([W]::Client($h))"; if ([W]::Client($h) -ne '640,440') { throw 'minimum' }
[void][W]::SetWindowPos($h, 0, 60, 40, 900, 660, 0x14); Start-Sleep 1
[void][W]::SendMessage($h, 0x10, 0, 0); Start-Sleep 2
Get-Content "$env:USERPROFILE\.claudy\window.json"
Stop-Process -Id $p.Id -Force; Start-Sleep 2
$p = Start-App; "again  $([W]::Rect($p.MainWindowHandle))"
if ([W]::Rect($p.MainWindowHandle) -ne '60,40,900,660') { throw 'not remembered' }
Stop-Process -Id $p.Id -Force
'window test passed'
