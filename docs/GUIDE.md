# Archive Video Editor: full guide

Plays every video of a folder, oldest first, one at a time, and lets you trim
or exclude each one. The videos are never modified: your choices are saved in
a small text file (`.ave`) next to them. When you are done, export the result
as one video file. The interface is drawn in ASCII, in colors you choose.

## Running it

```sh
cargo run --release -- ~/Desktop/test     # a folder, a .ave file, or any video in the folder
```

With no argument, it opens the project that sits next to the application (a
`.ave` file in the same folder), or shows a welcome screen: press enter (or
click `[ OPEN A FOLDER ]`), or drop a folder onto the window.

Everything can be done from the keyboard: in every list and window, the
arrows move, enter chooses, esc goes back.

Folders are chosen in the editor itself, not in the system's window:

```
 OPEN A FOLDER :: choose the folder of your videos

 /Users/me/Movies/summer 2003
 12 videos :: 2 folders :: has edits (.ave)

+------------------------------------------------------------------------------+
| > [ open "summer 2003" ]                                                     |
|   ..   up to Movies                                                          |
|   [ drives and places ]   other disks, USB drives, home, the finder window   |
|   day1/                                                                      |
|   day2/                                                                      |
+------------------------------------------------------------------------------+
 up down: move   enter: choose   right: go in   left: go up   esc: cancel

           [ CANCEL ]   [ FINDER WINDOW... ]   [ OPEN "summer 2003" ]
```

Enter on a folder goes into it, enter on `..` goes up, enter on the first line
opens the folder shown (going in puts the cursor there, so enter twice opens a
folder). Right and left go in and up directly; page up / down, home and end
move faster. It starts next to the project open, on it (cmd+o, or
`[ OPEN ]`, opens it from the editor). With the mouse, a click puts the
cursor on a line, a second click (or a double-click) chooses it.

The other disks and USB drives are on the `[ drives and places ]` line (going
up from the top of a disk leads there too):

```
 OPEN A FOLDER :: choose the folder of your videos

 drives and places
 the home folder and the drives

+------------------------------------------------------------------------------+
| > home   /Users/me                                                           |
|   Macintosh HD   /                                                           |
|   Backup   /Volumes/Backup                                                   |
|   [ finder window... ]   choose the folder the usual way                     |
+------------------------------------------------------------------------------+
 up down: move   enter: choose   right: go in   left: go up   esc: cancel

                       [ CANCEL ]   [ FINDER WINDOW... ]
```

`[ FINDER WINDOW... ]` (the explorer window on Windows) opens the system's own
window, to choose the folder the usual way; if it is closed without choosing,
the browser is still there.

The first time a folder with videos in sub-folders is opened (it has no `.ave`
file yet), the editor shows its folders as a tree, with how many videos each
holds, and asks how many levels down to look: `<` and `>` (or the arrow keys)
go from "this folder only" to "all levels", dimming the folders left out; `↑`
`↓` or the mouse wheel scroll a long tree; Enter opens, Escape cancels. The
project file is written right away, so the question is asked only once.
Edits saved in sub-folders (their own `.ave` files) are read too, for the
levels included; the tree marks those folders `(has edits)`.

It needs `ffmpeg` and `ffprobe`. It looks for them next to the application
first, then in an `ffmpeg/` folder next to it, then on the `PATH` (and in
Homebrew's folders).

## Using it

```
 ARCHIVE VIDEO EDITOR :: holidays  clip 3/42 :: 38 included :: 1:02:03  [ EXPORT ] [ OPEN ]
--[ folder_one/video.mp4 ]--------------------------------------------[ 2003-07-14 15:32 ]--
                                         the video
--[ EXCLUDED ]-[ Start set at 00:12.00 (section 1/2) ]-----------[ dvvideo 720x576 25fps ]--
 in 00:12.00   out 03:45.00   kept 02:48.00   2 sections      jump 4s   01:02.33 / 05:12.00
 ...[=============|---]............[-----------------------------].........................
 [ |< PREV ]  [ >  PLAY  ]  [ NEXT >| ]  [ x EXCLUDE ]  [ FULLSCREEN ]                [ ? ]
```

The video takes the whole width of the window, between two edges that carry
its labels. Messages (and MUTED) appear on the bottom edge.

The bar is the whole video: `=` and `-` are what is kept (already played,
still to play), `.` what is cut. Drag `[` and `]` to trim it; click or drag
elsewhere on it to move the playhead. The playhead can also go into the parts
that were cut, to watch them and set a trim point again: playing from a cut
part goes on to the end of the next section kept, playing from after the last
section goes on to the end of the video.

A clip can keep several sections of its video. `i` sets the start at the
playhead and `o` the end (playing or paused). Pressed after the last section,
`i` starts a new section there, which runs to the end of the video; pressed
before the first section, `o` adds a new section from the start of the video
to there. Anywhere else they move the nearest point: `i` the start of the
section the playhead is in (or of the next one), `o` the end of the section it
is in (or of the previous one), so `o` after the end moves the end. For
example, in a 10 s clip, `o` at 2 s keeps 0 to 2 s; `i` at 5 s then adds a
second section, 5 to 10 s. What lies between sections is skipped when the clip
plays and left out of the export. Each section has its own `[` and `]` on the
bar; sections that meet are joined. `kept` counts every section and the times
row says how many there are. `c` (or delete, or backspace) removes the section
at the playhead: with three sections, go into the second and press `c` to keep
only the first and the third. In a part that was cut, it keeps that part
again, joining the sections around it. The last section of a clip stays (`x`
excludes the whole clip). `r` keeps the whole video again; undo works too.

The arrows jump back and forward by the jump size, shown on the times row: 4 s
at first. `q` sets it to 0.5 s, `s` to 1 s, `d` to 2 s and `f` to 4 s (the
left of the middle row of an AZERTY keyboard). It stays until another of them
is pressed.

To play a part of a video twice, or parts that overlap, press `b` (bis): a
second read of the video is added right after it, with its own sections. The
frame then says which read it is, as in `video.mp4 (2/2)`. Undo removes it;
`x` excludes it like any clip.

The first video plays as soon as it is read: the others are read in the
background, with a small `reading [###.....] 12/42` loader at the top of the
window until they all are. Clips move to their place in the chronological
order as their dates are read; a clip not read yet shows "reading this
video..." and plays as soon as it is. Exporting waits until every video is
read.

While the next video starts, and while playback jumps from one section of a
clip to the next, the picture is replaced by ASCII noise. While a
folder opens, `[ CANCEL ]` (or esc) goes back to the project that was open.

Excluded clips are skipped during playback; previous/next still visit them so
that you can include them again. Every change is saved at once and can be
undone.

| Keys | |
|---|---|
| space | play / pause |
| left / right (j / l) | back / forward by the jump size |
| q s d f | jump size: 0.5 / 1 / 2 / 4 s |
| shift+left / right | previous / next clip |
| , / . | previous / next frame |
| up / down (p / n, page up / page down) | previous / next clip |
| x | exclude the clip, or include it again (while playing: skips it) |
| b | bis: read the video again, to keep another part of it |
| e | export the project as one video file |
| i / o | set the start / the end at the playhead; `i` after the last section, or `o` before the first, adds a section |
| c (delete, backspace) | remove the section at the playhead; in a cut part, keep it again |
| r | remove the trim: keep the whole video |
| home | back to the start point |
| enter / esc | fullscreen (only the video) / leave it; F11 and double-click work too |
| m, -, + | sound on / off, volume |
| h, ? | all keys |
| cmd+z, cmd+shift+z | undo, redo (ctrl on Windows and Linux) |
| cmd+o / cmd+r | open another folder / scan the folder again |

## Exporting

`[ EXPORT ]` (or `e`) writes the sections kept of every clip that plays, one
after the other, into one video file. Choose:

- the **folder** (your Movies folder at first, then the last one used): enter
  or right on its line opens the folder browser, starting there;
- the **name** of the file: type it (backspace erases, delete empties it). Until
  you do, it is the project's name, or `project-subfolder` when only one
  sub-folder is exported. An existing file is never overwritten: ` (2)` is
  added to the name;
- the **videos**, when the project's videos are in several sub-folders:
  `[ CHOOSE... ]` lists the sub-folders (and the videos directly in the
  project folder), with how many clips play in each. Enter or right on the
  line opens it; space or a click exports one or leaves it out, `a` takes all
  or none, enter goes back. A sub-folder includes everything below it;
- the **format**: MP4 H.264 (plays everywhere), MP4 H.265 (smaller files) or
  MOV ProRes (for editing software);
- the **ratio**: 16:9, 4:3, 3:2, 1:1, 4:5 or 9:16. It starts at the one closest
  to most of your footage; clips of other proportions are shown whole, with
  black bars;
- the **size** (480p to 4K, starting at one that keeps all the lines of your
  clips) and the **quality**.

Up and down move between the choices, left and right change them, enter
exports (on the folder and videos lines, it opens their choice; once chosen,
the cursor moves on, so enter again exports). The bottom line of the window
says what the keys do on the line chosen. Once the video is ready, left and
right choose between `[ SHOW IN FINDER ]` and `[ CLOSE ]`, enter presses it. The frame rate is the one of most of the footage. Each clip is
encoded on its own in a hidden folder next to the result, then the parts are
joined; cancelling removes everything. Exporting into the project folder would
add the result to the project, which the window warns about.

## The project files

Every video in the folder and its sub-folders (as many levels down as chosen
on opening) is part of the project, even when no file lists it. The edits of
a video are written in the `.ave` file of **the video's own folder**, so they
are found whichever folder is opened: the video's own folder, or any folder
above it.

```
holidays/holidays.ave        subfolders 2, and the videos of holidays/ itself
holidays/day1/day1.ave       the videos of day1/
holidays/day1/raw/raw.ave    the videos of day1/raw/
```

A sub-folder gets its file only once one of its clips is edited (trimmed,
excluded or duplicated); from then on it is kept up to date. Opening
a folder reads its file and those of its sub-folders, down to the levels
included. If several files describe the same video (a project made with an
earlier version listed everything in the top file), the one nearest to the
video wins, and the next save moves the line next to the video. Each file
holds how deep to look from its folder, then one line per video, its path
relative to that folder:

```
subfolders 1
video "video.mov" from 3.4s to 3m45s
video "clip.avi" from 7s to 4m24s excluded
video "long.mp4" from 0s to 1m from 1m30s to 4m10s from 5m to 9m
```

You may edit them by hand, even while the editor is open: it reads them again
when one changes. Times can be written `7s`, `3.4s`, `3m45s`, `1h02m03.5s` or
`01:02:03.5`; the leading `video` may also be written `-video`. Several
`from <start> to <end>` pairs keep several sections of the video, in order:
what lies between them is skipped. The `mask <start>-<end>` written by
earlier versions is still read: the masked part is cut out of the sections.
Lines of videos that are missing (unplugged drive, renamed file) are kept. A video listed on
several lines is played several times, one part per line, in the order of the
lines.

`subfolders 0` opens only the folder's own videos, `subfolders 2` goes two
levels of sub-folders down, `subfolders all` (the default when the line is
missing) goes all the way; it is read from the opened folder's file only. A
sub-folder's new file gets the depth seen from above (`subfolders 1` for
`day1/` when the top says 2), so that opening it alone shows the same videos.
Lowering the depth later does not drop videos a file already lists: remove
their lines too.

Playback order is the recording date found in the file's metadata, or else
the file's modification date.

## Settings: colors and font

`archive_video_editor.toml` is created next to the application on first start
(its path is shown on the welcome and help screens). Change the colors
(`#RRGGBB`), the font size, the playback resolution or the video extensions:
the editor applies the changes as soon as the file is saved. The default
palette is "cinnamon". Delete the file to get the defaults back.

## Carrying it on a drive

```sh
scripts/package.sh /path/to/static/ffmpeg-folder
```

builds `dist/ArchiveVideoEditor/` with the editor, `ffmpeg` and `ffprobe`. Copy
it onto the drive, next to a project file if you want it to open by itself.
The editor is a single executable with no dependency; ffmpeg must be a
**static** build (the Homebrew one needs Homebrew's libraries, and the script
warns about it). A build only runs on the system and processor it was made for
(build on an Intel Mac, or with `rustup target add x86_64-apple-darwin`, for
older Macs).

## Development

```sh
cargo test                       # unit tests, and end-to-end tests with ffmpeg when installed
cargo run --example screenshots -- <copy of a project folder> <output folder>
```

The screenshots example plays a scripted session (keys, two sections, one
removed with `c` and undone, a drag on the bar, the folder browser and its
drives, the export window, fullscreen) and saves what the window shows. It edits the project: use a copy.

Layers, from the bottom up: `timecode` and `project_file` (text formats),
`media` (ffprobe, finding ffmpeg), `scan`, `project`, `loader` (the project),
`playback` (ffmpeg pipes, sound card clock), `editor` (what actions do,
without any interface), `ui` (the ASCII screens, drawn as text and then
painted with egui).
