it can write down what's said now, and when you delete words from that text they're gone from the sound. one click cuts out all the ums it found. if it's a video, the picture is cut along. the text can also be saved, as subtitles (srt or vtt) or plain.

this is done by [whisper](https://github.com/openai/whisper), a speech model by openai. it runs on your computer, in the browser too. the first time, snick gets the model from hugging face (60 mb, or 190 mb for the more exact one). after that, an hour of talking takes about a minute on my mac.

it works from a terminal as well, for example `snick talk.mp4 -o short.mp4 --ums --english` or `snick talk.mp4 -o talk.srt --english`.

| | |
| --- | --- |
| mac | `snick-mac.zip`. it isn't signed, so the first time you have to allow it in system settings, under privacy & security |
| windows | `snick-windows-x86_64.zip`. it isn't signed either, so windows may warn you the first time |
| linux | `snick-linux-x86_64.tar.gz` or `snick-linux-aarch64.tar.gz` |

or [use it in the browser](https://cole-godfrey.github.io/snick/).
