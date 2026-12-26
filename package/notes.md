it edits videos now, from mp4, mov, mkv and webm files. when you cut the sound, the picture is cut along with it and doesn't get encoded again, so an hour of video is done in about ten seconds on my mac and looks the same as before. you see the picture while you work.

also new:

- it works from a terminal without a window, for example `snick talk.mp4 -o short.mp4 --clean --pauses`
- it saves m4a too, and mp3, m4a and flac files keep their title, artist and cover
- it opens he-aac and surround sound, and in the browser videos of several gigabytes
- file dialogs don't freeze the window on linux any more, and an unsaved recording can't get lost by accident

| | |
| --- | --- |
| mac | `snick-mac.zip`. it isn't signed, so the first time you have to allow it in system settings, under privacy & security |
| windows | `snick-windows-x86_64.zip`. it isn't signed either, so windows may warn you the first time |
| linux | `snick-linux-x86_64.tar.gz` or `snick-linux-aarch64.tar.gz` |

or [use it in the browser](https://cole-godfrey.github.io/snick/).
