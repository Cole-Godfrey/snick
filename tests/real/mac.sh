#!/bin/bash
# uses the real window with the keyboard: tests/real/mac.sh path/to/snick
set -eu
mkdir -p pictures
rm -rf /tmp/try && mkdir /tmp/try
look() { screencapture -x "pictures/mac-$1.png"; }
press() { osascript -e "tell application \"System Events\" to $1"; sleep 2; }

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
look 5-save-dialog
press 'keystroke "g" using {command down, shift down}'
press 'keystroke "/tmp/try"'
press 'keystroke return'
look 6-save-there
press 'keystroke return'
look 7-saved
ls -la /tmp/try
press 'keystroke "o" using command down'
press 'keystroke "g" using {command down, shift down}'
press 'keystroke "/tmp/try/moon.opus"'
press 'keystroke return'
look 8-open-dialog
press 'keystroke return'
look 9-opened
kill $app
