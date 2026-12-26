# uses the real window with the keyboard: tests/real/windows.ps1 path/to/snick.exe name
param($exe, $name)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
mkdir pictures, C:\try -Force | Out-Null
Set-DisplayResolution -Width 1600 -Height 900 -Force -ErrorAction Continue

function look($what) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $p = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  [System.Drawing.Graphics]::FromImage($p).CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $p.Save("$pwd\pictures\$name-$what.png")
}
Add-Type -Name Keys -Namespace Win -MemberDefinition '[DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, int extra);'
function press($keys) {
  [System.Windows.Forms.SendKeys]::SendWait($keys)
  sleep 2
}
function ctrl($letter) {
  $key = [byte][char]$letter
  foreach ($step in (17, 0), ($key, 0), ($key, 2), (17, 2)) {
    [Win.Keys]::keybd_event($step[0], 0, $step[1], 0)
    sleep -Milliseconds 100
  }
  sleep 2
}

# slow enough for the suggestions that windows makes while someone types
function spell($text) {
  foreach ($c in $text.ToCharArray()) {
    [System.Windows.Forms.SendKeys]::SendWait($c)
    sleep -Milliseconds 80
  }
}
function await($title) {
  foreach ($i in 1..20) {
    sleep 1
    if ($shell.AppActivate($title)) { sleep 1; return }
  }
  throw "$title did not come up"
}

$shell = New-Object -ComObject WScript.Shell
$app = Start-Process $exe assets/moon.opus -PassThru
sleep 8
look 1-start
if ($name -eq "windows") {
  $shell.AppActivate($app.Id)
  press " "
  look 2-play
  press "r"
  look 3-record
  ctrl S
  look 4-save
  press "{ENTER}"
  await "Save As"
  look 5-save-dialog
  ctrl A
  spell "C:\try\saved.opus"
  press "{ENTER}"
  look 6-saved
  ls C:\try
  $shell.AppActivate($app.Id)
  ctrl O
  await "Open"
  # to the field for the file name
  press "%n"
  spell "C:\try\saved.opus"
  look 7-open-dialog
  press "{ENTER}"
  look 8-opened
  if ($app.HasExited) { throw "it stopped" }
  Stop-Process $app
  $app = Start-Process $exe assets/hammer.mp4 -PassThru
  sleep 8
  $shell.AppActivate($app.Id)
  look 9-video
  press " "
  look 10-video-playing
  if ($app.HasExited) { throw "it stopped" }
}
Stop-Process $app -ErrorAction Continue
