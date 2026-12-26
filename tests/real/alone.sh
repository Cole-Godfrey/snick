#!/bin/bash
set -eu
mkdir -p pictures; rm -rf /tmp/try && mkdir /tmp/try
export XDG_RUNTIME_DIR=${XDG_RUNTIME_DIR:-$(mktemp -d)}
echo 'output HEADLESS-1 resolution 1280x800' > /tmp/try/sway
WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 sway -c /tmp/try/sway 2> /dev/null &
sleep 3
WAYLAND_DISPLAY=$(basename "$(ls "$XDG_RUNTIME_DIR"/wayland-? | head -1)")
export WAYLAND_DISPLAY XDG_CURRENT_DESKTOP=sway
mkdir -p ~/.config/xdg-desktop-portal
printf '[preferred]\ndefault=gtk\n' > ~/.config/xdg-desktop-portal/portals.conf
dbus-update-activation-environment --all
gdbus call --session --dest org.freedesktop.portal.Desktop --object-path /org/freedesktop/portal/desktop --method org.freedesktop.portal.FileChooser.SaveFile "" "save" "{'current_name': <'a.mp3'>}"
sleep 4
grim pictures/alone-1.png
wtype -s 400 -d 30 /tmp/try/x -s 1000
wtype -s 400 -k Return -s 1500
grim pictures/alone-2.png
wtype -s 400 -k KP_Enter -s 1500
grim pictures/alone-3.png
wtype -s 400 -k Tab -s 1500
grim pictures/alone-4.png
wtype -s 400 -k Escape -s 1500
grim pictures/alone-5.png
kill $(jobs -p) 2> /dev/null || true
