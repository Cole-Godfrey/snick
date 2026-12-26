# snick

a small audio editor for mac, linux, windows and the browser. you can [try it in a tab](https://cole-godfrey.github.io/snick/) first, nothing gets uploaded.

![neil armstrong's first words on the moon. the hiss goes away, the long pauses get shorter, the last phrase is cut and put back, and then the spectrum comes up](.github/demo.webp)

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
- **videos** keep their picture. open an mp4 or mov, fix the sound and save it as a video again. only the sound is encoded, so it's quick and the picture loses nothing
- volume, fades, silence, reverse, tone, pitch, and speed with or without changing the pitch
- records from your microphone
- colors show how high the sound is, from red for bass to turquoise for hiss. `s` shows the whole spectrum
- on [omarchy](https://omarchy.org) it takes the colors of your theme ([eight of them](.github/themes.webp)) and changes along with it

it opens wav, mp3, flac, ogg, opus, m4a, aiff and caf, and the sound of mp4, mov, mkv and webm videos. it saves mp3, m4a, wav, flac, opus and mp4 or mov videos. mp3, m4a and flac files keep their title, artist and cover.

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

## how it works

a file is read once and never changed after that. what you edit is a list of pieces that point into it, so a cut is a new list with one more piece, and undo is the old list. it's written in rust with [egui](https://github.com/emilk/egui), and the browser version is the same code. the voice cleaning is a rust version of [rnnoise](https://jmvalin.ca/demo/rnnoise/), a small neural network that runs on your computer.

to build it, run `cargo run --release`, or `trunk serve --release` for the browser.

## license

mit. the parts it's made of are listed in `licenses.txt` in every download. the voice in the demo is neil armstrong's, from nasa.
