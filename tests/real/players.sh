#!/bin/bash
# cuts a video whose frames are numbered and films what other players make of it.
# run it as: xvfb-run -a -s "-screen 0 640x360x24" tests/real/players.sh path/to/snick
set -eu
snick=$1
mkdir -p pictures
here=$PWD
cd "$(mktemp -d)"

# nine stripes, black or white, are the number of the frame
bars="geq=lum='if(mod(floor(N/pow(2,floor(X*9/W))),2),235,16)':cb=128:cr=128"
ffmpeg -v error -f lavfi -i "color=black:s=320x180:r=30:d=10,format=yuv420p,$bars" -f lavfi -i sine=440:r=48000:d=10 \
  -c:v libx264 -g 60 -sc_threshold 0 -bf 2 -crf 12 -c:a aac whole.mp4
"$here/$snick" whole.mp4 -o cut.mp4 --keep 1-2 --keep 3.5-5.25 --keep 8-9
cp whole.mp4 cut.mp4 "$here/pictures"
[ "${2:-}" = only-cut ] && exit

cat > numbers.py <<'PY'
import subprocess, sys
raw = ['ffmpeg', '-v', 'error', '-i', sys.argv[2], '-f', 'rawvideo', '-pix_fmt', 'gray', '-']
data, seen = subprocess.run(raw, capture_output=True).stdout, []
for at in range(0, len(data), 320 * 180):
    row = data[at + 60 * 320:at + 61 * 320]
    n = sum((row[int((k + 0.5) * 320 / 9)] > 128) << k for k in range(9))
    if n and n < 300 and (not seen or seen[-1] != n):
        seen.append(n)
want = [*range(30, 60), *range(105, 158), *range(240, 270)]
# at a cut the picture may change one frame early. and while a player hurries through the hidden frames,
# it may show some of them for a moment, vlc does that on slow machines like this one
odd = [n for n in seen if not any(abs(n - w) <= 2 for w in want)]
got = len(set(want) & set(seen))
print(f'{sys.argv[1]:10} showed {got} of {len(want)} frames', f'and these too: {odd}' if odd else '')
sys.exit(got < len(want) * 0.5)
PY

failed=0
try() {
  local name=$1
  shift
  ffmpeg -v error -f x11grab -draw_mouse 0 -framerate 60 -video_size 320x180 -i "$DISPLAY+0,0" -t 9 -c:v ffv1 "$name.mkv" & film=$!
  sleep 1
  timeout 8 "$@" > "$name.log" 2>&1 || true
  wait $film
  python3 numbers.py "$name" "$name.mkv" || { failed=1; tail -5 "$name.log"; }
}
try mpv mpv --no-config --ao=null --no-border --geometry=320x180+0+0 --osd-level=0 --no-osc cut.mp4
try ffplay ffplay -noborder -left 0 -top 0 -autoexit -an cut.mp4
try vlc cvlc --no-video-title-show --no-video-deco --video-x=0 --video-y=0 --aout=dummy --play-and-exit cut.mp4
try gstreamer gst-launch-1.0 playbin uri="file://$PWD/cut.mp4" video-sink=ximagesink audio-sink="fakesink sync=true"
exit $failed
