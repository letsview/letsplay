# 설치한 앱으로 온통 빨간 영상을 틀어 화면에 나오는지 본다. 화면을 찍어 -Shot 에 남긴다
param([string]$App, [string]$Video, [string]$Shot = "shot.png")
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$env:LETSPLAY_LOG = "1"
$log = Join-Path $env:TEMP "letsplay.log"; $err = Join-Path $env:TEMP "letsplay.err"
$began = Get-Date
$p = Start-Process $App -ArgumentList "`"$Video`"" -PassThru -RedirectStandardOutput $log -RedirectStandardError $err
$area = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
function Look {
  $b = New-Object System.Drawing.Bitmap $area.Width, $area.Height
  $g = [System.Drawing.Graphics]::FromImage($b); $g.CopyFromScreen($area.Location, [System.Drawing.Point]::Empty, $area.Size); $g.Dispose()
  $b.Save($Shot); $n = 0; $script:seen = @{}
  for ($x = 0; $x -lt 32; $x++) { for ($y = 0; $y -lt 20; $y++) {
    $c = $b.GetPixel([int](($x + .5) * $area.Width / 32), [int](($y + .5) * $area.Height / 20))
    $script:seen["{0:x2}{1:x2}{2:x2}" -f $c.R, $c.G, $c.B]++
    if ($c.R -gt 180 -and $c.G -lt 70 -and $c.B -lt 70) { $n++ }
  } }
  $b.Dispose(); $n
}
try {
  for ($i = 0; $i -lt 40; $i++) {
    Start-Sleep 1
    if ($p.HasExited) { throw "앱이 꺼짐($($p.ExitCode))" }
    $n = Look
    if ($n -gt 100) { "영상이 나옴($($area.Width)x$($area.Height), 640칸 가운데 $n 칸)"; Start-Sleep 5; $null = Look; exit 0 }
  }
  $most = ($seen.GetEnumerator() | Sort-Object Value -Descending | Select-Object -First 6 | ForEach-Object { "$($_.Key)=$($_.Value)" }) -join " "
  throw "영상이 나오지 않음(빨간 칸 $n, 화면 $($area.Width)x$($area.Height) 의 색 $most)"
} catch {
  # 까닭을 실행 결과의 첫 화면에도 남긴다. 앱이 죽었으면 어디서 죽었는지는 Windows 가 적어 둔다
  $why = @("$_") + @(Get-Content $log, $err -Tail 25 -ErrorAction SilentlyContinue)
  try {
    Start-Sleep 3
    $why += Get-WinEvent -FilterHashtable @{ LogName = "Application"; ProviderName = "Application Error", "Windows Error Reporting"; StartTime = $began } -MaxEvents 3 | ForEach-Object Message
  } catch { $why += "충돌 기록 없음: $_" }
  "::error::" + (($why -join "`n") -replace "%", "%25" -replace "`r", "" -replace "`n", "%0A")
  exit 1
} finally {
  Get-Content $log, $err -Tail 40 -ErrorAction SilentlyContinue
  if (-not $p.HasExited) { $p.Kill() }
}
