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
function press($keys) {
  [System.Windows.Forms.SendKeys]::SendWait($keys)
  sleep 2
}

$app = Start-Process $exe assets/moon.opus -PassThru
sleep 8
look 1-start
if ($name -eq "windows") {
  (New-Object -ComObject WScript.Shell).AppActivate($app.Id)
  press " "
  look 2-play
  press "r"
  look 3-record
  press "^s"
  look 4-save
  press "{ENTER}"
  look 5-save-dialog
  press "^a"
  press "C:\try\saved.opus{ENTER}"
  look 6-saved
  ls C:\try
  press "^o"
  # it is still in the same folder
  press "saved.opus"
  look 7-open-dialog
  press "{ENTER}"
  look 8-opened
  if ($app.HasExited) { throw "it stopped" }
}
Stop-Process $app -ErrorAction Continue
