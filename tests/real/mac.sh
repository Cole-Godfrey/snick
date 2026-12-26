#!/bin/bash
# uses the real window with the keyboard: tests/real/mac.sh path/to/snick
set -eu
mkdir -p pictures
rm -rf /tmp/try && mkdir /tmp/try
look() { screencapture -x "pictures/mac-$1.png"; }
press() { osascript -e "tell application \"System Events\" to $1"; sleep 2; }
# until the dialog of the system is there
dialog() {
  for _ in {1..60}; do
    if [ "$(osascript -e 'tell application "System Events" to exists sheet 1 of window 1 of process "snick"')" = true ]; then
      sleep 2
      return
    fi
    sleep 0.5
  done
  echo "no dialog came up"
}

"$1" assets/moon.opus & app=$!
sleep 6
look 1-start
press 'keystroke " "'
look 2-play
press 'keystroke "r"'
look 3-record
press 'keystroke " "'
look 4-recorded
press 'keystroke return'
press 'keystroke "s" using command down'
press 'keystroke return'
dialog
look 5-save-dialog
# the slash opens a field for the rest
press 'keystroke "/"'
press 'keystroke "tmp/try"'
press 'keystroke return'
look 6-save-there
press 'keystroke return'
look 7-saved
ls -la /tmp/try
press 'keystroke "o" using command down'
dialog
press 'keystroke "/"'
press 'keystroke "tmp/try/moon.opus"'
press 'keystroke return'
look 8-open-dialog
press 'keystroke return'
look 9-opened
press 'keystroke return'
press 'keystroke "q" using command down'
look 10-quit
if ! kill -0 $app 2> /dev/null; then
  wait $app && code=0 || code=$?
  echo "it is gone, with $code, instead of asking first"
  exit 1
fi
# keeps editing, takes the change back, and then there is nothing to ask
press 'keystroke return'
press 'keystroke "z" using command down'
press 'keystroke "q" using command down'
sleep 2
if kill -0 $app 2> /dev/null; then
  echo "it did not quit"
  exit 1
fi

"$1" assets/hammer.mp4 & app=$!
sleep 6
look 11-video
press 'keystroke " "'
look 12-video-playing
kill $app
