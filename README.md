# Archive Video Editor

A simple tool to go through a folder of old videos and keep only the good parts.

- It plays every video in a folder, one after the other, oldest first.
- For each clip, you can cut the start or the end, keep several parts, or leave it out.
- When you are done, it exports everything you kept as one video file.

Your original videos are never changed. Your choices are saved in a small text
file (`.ave`) next to them.

The interface is drawn in ASCII, and you can do everything from the keyboard.

## What you need

- [Rust](https://rustup.rs), to build it
- [ffmpeg](https://ffmpeg.org), with `ffprobe`

## Run it

```sh
cargo run --release -- /path/to/your/videos
```

You can also start it without a folder and choose one from the welcome screen.

## Main keys

| Key | What it does |
|---|---|
| space | play / pause |
| left / right | jump back / forward |
| up / down | previous / next clip |
| i / o | set the start / end of the part to keep |
| x | leave the clip out, or put it back |
| e | export |
| cmd+z | undo (ctrl+z on Windows and Linux) |
| h or ? | show all the keys |

## More

The [full guide](docs/GUIDE.md) covers all the keys, the export options, the
project file format, the settings, and how to carry the editor on a USB drive.
