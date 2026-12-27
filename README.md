# snick

a small audio and video editor for mac, linux, windows and the browser. you can [try it in a tab](https://cole-godfrey.github.io/snick/) first, with a video from the moon or your own. nothing gets uploaded.

it can write down what's said, and when you delete words from that text they're gone from the sound, like in descript. one click cuts out filler words like um and uh. if it's a video, its picture is cut along with the sound and doesn't get encoded again, so an hour of video is done in about ten seconds on my mac and looks the same as before.

![an astronaut on the moon explains what he's about to drop. what he says gets written down, the ums and a sentence are deleted from the text and gone from the video, then the long pauses go too](.github/demo.webp)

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
- **words** writes down what's said. you can cut by deleting words, cut out the ums with one click, click a word to go there, and save it all as subtitles or plain text. [how that works](#writing-down-whats-said)
- **clean voice** takes hiss, hum and traffic out of speech
- **shorten pauses** marks what it's going to take out while you move the slider
- **loudness** for podcasts (-16 lufs), music (-14) or tv (-23)
- **videos** show their picture while you work, and it follows every cut. ones without sound can be cut too. [how that works](#cutting-videos)
- volume, fades, silence, reverse, tone, pitch, and speed with or without changing the pitch
- records from your microphone
- colors show how high the sound is, from red for bass to turquoise for hiss. `s` shows the whole spectrum
- on [omarchy](https://omarchy.org) it takes the colors of your theme ([eight of them](.github/themes.webp)) and changes along with it

it opens wav, mp3, flac, ogg, opus, m4a, aiff and caf, and mp4, mov, mkv and webm videos. it saves mp3, m4a, wav, flac and opus, videos as mp4 or mov, and text as srt, vtt or txt. mp3, m4a and flac files keep their title, artist and cover.

## keys

| | |
| --- | --- |
| drag, double click | select, select a whole phrase |
| scroll, swipe sideways | zoom, move along |
| `space` `l` `r` | play, loop, record |
| `del` `k` `m` | delete, keep only this, silence |
| `i` `o` | fade in, fade out |
| `w` | write down what's said |
| `+` `-` `0` `z` | zoom in, out, to everything, to the selection |
| `s` `?` | spectrum, all keys |

the usual ones for undo, cut, copy, paste, open and save work too.

## without a window

the main things work from a terminal too, so you can put them in a script:

```sh
snick talk.mp4 -o short.mp4 --clean --pauses
snick talk.mp4 -o short.mp4 --ums --english
snick short.mp4 -o short.srt --english
```

`snick --help` has the rest. on a mac the program is inside the app, at `snick.app/Contents/MacOS/snick`.

## writing down what's said

this is done by [whisper](https://github.com/openai/whisper), a speech model by openai that knows 99 languages. it runs on your computer, in the browser too. the first time, snick gets the model from hugging face. there's a quick one (60 mb) and a more exact one (190 mb).

an hour of talking takes about a minute on my mac, or three in the browser. in a [nasa podcast](https://www.nasa.gov/podcasts/houston-we-have-a-podcast/chapea-2-back-on-earth/) with five people, 95 of 100 words from the quick model were the same as in nasa's own transcript, and 97 from the more exact one.

whisper likes to leave out ums. for english, snick makes it believe that the text before was full of them, and then it writes most of them down too. in that podcast it found 267, and cutting them out made it 1 minute and 43 seconds shorter.

whisper only knows roughly when a word was said, which isn't enough to cut there. so snick has a small part of its own that finds where words begin and end. in a test with 559 recordings it didn't learn from it was off by 17 thousandths of a second on average. it also notices when nobody talks, because whisper would write "thanks for watching" under music.

## cutting videos

most frames of a video only say what changed since the one before, so after a cut a player still needs everything since the last complete frame. that's why most tools encode the picture again, or only cut where there's a complete frame. snick leaves the needed frames in the file and lets them last a few millionths of a second, so they get decoded but you don't see them.

this means some of what you cut out is still in there, hidden. if it's something nobody may see, encode the video once more, for example with [handbrake](https://handbrake.fr). some players also change the picture one frame early at a cut.

mkv and webm files become an mp4 with the same picture when you save them. older formats like vp8 don't fit into one, so there it only takes the sound. the desktop version doesn't show the picture of av1 and vp9 videos yet, but it cuts them all the same. the browser version only reads the sound into memory, so it can open videos of several gigabytes too.

## how it works

a file is read once and never changed after that. what you edit is a list of pieces that point into it, so a cut is a new list with one more piece, and undo is the old list. it's written in rust with [egui](https://github.com/emilk/egui), and the browser version is the same code. the voice cleaning is a rust version of [rnnoise](https://jmvalin.ca/demo/rnnoise/), a small neural network. whisper is written in rust here too, about 1000 lines without any machine learning library, so it also runs in a browser tab.

to build it, run `cargo run --release`, or `trunk serve --release` for the browser.

## license

mit. the parts it's made of are listed in `licenses.txt` in every download. the two samples in the app were recorded on the moon and are from nasa. one is neil armstrong in 1969, the other is david scott with a hammer and a feather in 1971, who is also in the demo. the part that finds where words begin and end learned that from [librispeech](https://www.openslr.org/12), and where ums do from the [ami meetings](https://groups.inf.ed.ac.uk/ami/corpus/) (both cc by 4.0).
