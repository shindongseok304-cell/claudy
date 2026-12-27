# 시험용 창. 글자를 받는 입력란 하나와, 들어온 글자를 파일로 남기는 일만 한다
param([string]$Out)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$f = New-Object Windows.Forms.Form
$f.FormBorderStyle = 'None'; $f.StartPosition = 'Manual'; $f.TopMost = $true
$f.Location = New-Object Drawing.Point 100, 100; $f.Size = New-Object Drawing.Size 600, 300
$t = New-Object Windows.Forms.TextBox
$t.Multiline = $true; $t.Dock = 'Fill'; $f.Controls.Add($t)
$t.Add_TextChanged({ [IO.File]::WriteAllText("$Out\text.txt", $t.Text) })
$f.Add_Shown({ $f.Activate(); [IO.File]::WriteAllText("$Out\ready", '1') })
[Windows.Forms.Application]::Run($f)
