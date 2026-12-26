#!/bin/bash
# uses the real window with the keyboard, on x11 or wayland.
# run it as: dbus-run-session -- tests/real/linux.sh x11|wayland path/to/snick
set -eu
on=$1 snick=$2
mkdir -p pictures
rm -rf /tmp/try && mkdir /tmp/try
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-$(mktemp -d)}

if [ "$on" = wayland ]; then
  echo 'output HEADLESS-1 resolution 1280x800' > /tmp/try/sway
  WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 sway -c /tmp/try/sway 2> /dev/null &
  sleep 3
  WAYLAND_DISPLAY=$(basename "$(ls "$XDG_RUNTIME_DIR"/wayland-? | head -1)")
  export WAYLAND_DISPLAY XDG_CURRENT_DESKTOP=sway
  SWAYSOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc.*.sock)
  export SWAYSOCK
  # the window needs a moment to get to know a new keyboard
  press() { [ "$1" = ctrl ] && wtype -s 400 -M ctrl -k "$2" -m ctrl -s 100 || wtype -s 400 -k "$1" -s 100; sleep 2; }
  # the button at the top right of a file dialog, which does not listen to this keyboard's enter key
  confirm() { swaymsg "seat - cursor set 1138 22, seat - cursor press button1, seat - cursor release button1"; sleep 2; }
  write() { wtype -s 400 -d 30 "$1"; sleep 1; }
  look() { grim "pictures/$on-$1.png"; }
else
  openbox 2> /dev/null &
  export XDG_CURRENT_DESKTOP=openbox
  press() { xdotool key "$(echo "$*" | tr ' ' +)"; sleep 2; }
  confirm() { press Return; }
  write() { xdotool type --delay 30 "$1"; sleep 1; }
  look() { import -window root "pictures/$on-$1.png"; }
fi

# the file dialogs
mkdir -p ~/.config/xdg-desktop-portal
printf '[preferred]\ndefault=gtk\n' > ~/.config/xdg-desktop-portal/portals.conf
dbus-update-activation-environment --all

# speakers and a microphone made of software. whatever plays in the room gets into the microphone.
for p in pipewire wireplumber pipewire-pulse; do $p 2> /dev/null & sleep 1; done
pactl load-module module-null-sink sink_name=speakers > /dev/null
pw-loopback --capture-props='media.class=Audio/Sink node.name=room' --playback-props='media.class=Audio/Source node.name=mic' &
sleep 1
pactl set-default-sink speakers
pactl set-default-source mic
opusdec --quiet assets/moon.opus /tmp/try/voice.wav

$snick & app=$!
sleep 5
look 1-start

press r
paplay --device=room /tmp/try/voice.wav & sleep 5
look 2-recording
press space
look 3-recorded

press Home
parec --device=speakers.monitor --format=s16le --channels=1 --rate=48000 > /tmp/try/heard.raw & rec=$!
sleep 1
press space
look 4-playing
sleep 2
kill $rec
python3 -c 'import array; a = array.array("h", open("/tmp/try/heard.raw", "rb").read()); print("loudest sample heard:", max(map(abs, a)))'

press ctrl s
press Return
sleep 2
look 5-save-dialog
# only the name without its ending is selected
write /tmp/try/saved
confirm
look 6-saved
file /tmp/try/saved.mp3

press ctrl o
sleep 1
# the slash opens a field for the rest
write /
write tmp/try/voice.wav
look 7-open-dialog
confirm
look 8-opened
kill $app
echo "it ran until the end"
kill $(jobs -p) 2> /dev/null || true
