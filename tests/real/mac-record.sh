#!/bin/bash
# records with the app like somebody who just downloaded it: tests/real/mac-record.sh path/to/snick
# there is no microphone here, so blackhole is one: it hears everything that is played
set -eu
mkdir -p pictures
rm -rf /tmp/record && mkdir /tmp/record
look() { screencapture -x "pictures/mac-record-$1.png"; }
press() { osascript -e "tell application \"System Events\" to $1"; sleep 2; }

brew install --quiet --cask blackhole-2ch
sudo killall coreaudiod
sleep 5
system_profiler SPAudioDataType

app=/tmp/record/snick.app
mkdir -p $app/Contents/MacOS $app/Contents/Resources
cp "$1" $app/Contents/MacOS/snick
sed "s/VERSION/0.0.0/" package/Info.plist > $app/Contents/Info.plist
cp assets/icon.icns $app/Contents/Resources
codesign --force --sign - $app
python3 - <<'PY'
import math, struct, wave
w = wave.open("/tmp/record/tone.wav", "wb")
w.setparams((1, 2, 48000, 0, "NONE", ""))
w.writeframes(b"".join(struct.pack("<h", int(16000 * math.sin(i * 2 * math.pi * 440 / 48000))) for i in range(48000 * 8)))
PY

open $app
sleep 6
press 'keystroke "r"'
sleep 3
look 1-asked
osascript -e 'tell application "System Events" to tell process "UserNotificationCenter" to click button "Allow" of window 1' || echo "nobody asked"
sleep 3
look 2-allowed
osascript -e 'tell application "snick" to activate' || true
# if the first try was over before it was allowed
if [ "${AGAIN:-}" ]; then press 'keystroke "r"'; fi
afplay /tmp/record/tone.wav & tone=$!
sleep 5
look 3-recording
press 'keystroke " "'
look 4-recorded
wait $tone
press 'keystroke return'
press 'keystroke "s" using command down'
press 'keystroke return'
sleep 4
press 'keystroke "/"'
press 'keystroke "tmp/record"'
press 'keystroke return'
press 'keystroke return'
sleep 2
look 5-saved
ls -la /tmp/record
saved=$(ls -t /tmp/record/*.* | grep -v tone.wav | head -1)
"$1" "$saved" -o /tmp/record/check.wav --force
python3 - <<'PY'
import struct, wave
w = wave.open("/tmp/record/check.wav")
n, c, b = w.getnframes(), w.getnchannels(), w.getsampwidth()
d = w.readframes(n)
x = [int.from_bytes(d[i:i + b], "little", signed=True) / (1 << (8 * b - 1)) for i in range(0, len(d), b * c)]
ups = sum(a < 0 <= z for a, z in zip(x, x[1:]))
loud = [v for v in x if abs(v) > 0.05]
print(f"{n / w.getframerate():.2f} s, highest {max(x):.3f}, {ups} waves, {len(loud) / len(x):.0%} loud")
assert max(x) > 0.2 and ups > 440 * 2
PY
pkill -x snick || true
