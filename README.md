# snick

a small audio editor for mac, linux, windows and the browser. you can [try it in a tab](https://cole-godfrey.github.io/snick/) first, nothing gets uploaded.

it works on videos too. when you cut the sound, the picture is cut along with it and doesn't get encoded again, so an hour of video is done in about ten seconds on my mac and looks the same as before.

![an astronaut on the moon explains what he's about to drop. the hiss goes away, the long pauses are cut out of the sound and the picture, and it's saved as a video again](.github/demo.webp)

it's for when audacity is too much and the websites are full of ads. open a file, cut out what's wrong, make the voice clearer, save it.

## get it

| | |
| --- | --- |
| mac | [snick-mac.zip](https://github.com/Cole-Godfrey/snick/releases/latest/download/snick-mac.zip). it isn't signed, so the first time you have to allow it in system settings, under privacy & security |
| windows | [snick-windows-x86_64.zip](https://github.com/Cole-Godfrey/snick/releases/latest/download/snick-windows-x86_64.zip). it isn't signed either, so windows may warn you the first time |
| linux | [x86_64](https://github.com/Cole-Godfrey/snick/releases/latest/download/snick-linux-x86_64.tar.gz) or [arm](https://github.com/Cole-Godfrey/snick/releases/latest/download/snick-linux-aarch64.tar.gz) |
| arch | `curl -O https://raw.githubusercontent.com/Cole-Godfrey/snick/main/package/PKGBUILD && makepkg -si` |
| rust | `cargo install --git https://github.com/Cole-Godfrey/snick`. on debian and ubuntu it needs `libasound2-dev` |

## what it does

- **cut, copy, paste.** edits take no time, even in an hour of sound, and can all be undone. joints get blended, so they don't click
- **clean voice** takes hiss, hum and traffic out of speech
- **shorten pauses** marks what it's going to take out while you move the slider
- **loudness** for podcasts (-16 lufs), music (-14) or tv (-23)
- **videos** show their picture while you work, and it follows every cut. ones without sound can be cut too. [how that works](#cutting-videos)
- volume, fades, silence, reverse, tone, pitch, and speed with or without changing the pitch
- records from your microphone
- colors show how high the sound is, from red for bass to turquoise for hiss. `s` shows the whole spectrum
- on [omarchy](https://omarchy.org) it takes the colors of your theme ([eight of them](.github/themes.webp)) and changes along with it

it opens wav, mp3, flac, ogg, opus, m4a, aiff and caf, and mp4, mov, mkv and webm videos. it saves mp3, m4a, wav, flac and opus, and videos as mp4 or mov. mp3, m4a and flac files keep their title, artist and cover.

## keys

| | |
| --- | --- |
| drag, double click | select, select a whole phrase |
| scroll, swipe sideways | zoom, move along |
| `space` `l` `r` | play, loop, record |
| `del` `k` `m` | delete, keep only this, silence |
| `i` `o` | fade in, fade out |
| `+` `-` `0` `z` | zoom in, out, to everything, to the selection |
| `s` `?` | spectrum, all keys |

the usual ones for undo, cut, copy, paste, open and save work too.

## without a window

the main things work from a terminal too, so you can put them in a script:

```sh
snick talk.mp4 -o short.mp4 --clean --pauses
```

`snick --help` has the rest. on a mac the program is inside the app, at `snick.app/Contents/MacOS/snick`.

## cutting videos

most frames of a video only say what changed since the one before, so after a cut a player still needs everything since the last complete frame. that's why most tools encode the picture again, or only cut where there's a complete frame. snick leaves the needed frames in the file and lets them last a few millionths of a second, so they get decoded but you don't see them.

this means some of what you cut out is still in there, hidden. if it's something nobody may see, encode the video once more, for example with [handbrake](https://handbrake.fr). some players also change the picture one frame early at a cut.

mkv and webm files become an mp4 with the same picture when you save them. older formats like vp8 don't fit into one, so there it only takes the sound. the desktop version doesn't show the picture of av1 and vp9 videos yet, but it cuts them all the same. the browser version only reads the sound into memory, so it can open videos of several gigabytes too.

## how it works

a file is read once and never changed after that. what you edit is a list of pieces that point into it, so a cut is a new list with one more piece, and undo is the old list. it's written in rust with [egui](https://github.com/emilk/egui), and the browser version is the same code. the voice cleaning is a rust version of [rnnoise](https://jmvalin.ca/demo/rnnoise/), a small neural network that runs on your computer.

to build it, run `cargo run --release`, or `trunk serve --release` for the browser.

## license

mit. the parts it's made of are listed in `licenses.txt` in every download. the demo is david scott with a hammer and a feather on the moon in 1971, and the sample in the app is neil armstrong. both are from nasa.
