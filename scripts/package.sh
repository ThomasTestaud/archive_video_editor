#!/bin/sh
# Builds the editor and puts it, with ffmpeg and ffprobe, in dist/ArchiveVideoEditor:
# a folder to copy onto a drive and run from there.
#
#   scripts/package.sh [folder with static ffmpeg and ffprobe]
#
# ffmpeg must be a *static* build to run on other computers (macOS: evermeet.cx
# or osxexperts.net; Windows/Linux: BtbN or johnvansickle builds). The Homebrew
# ffmpeg needs Homebrew's libraries and only works on this computer.
set -eu

cd "$(dirname "$0")/.."
cargo build --release

dist=dist/ArchiveVideoEditor
rm -rf "$dist"
mkdir -p "$dist"
cp target/release/archive_video_editor "$dist/"

if [ $# -ge 1 ]; then
    for tool in ffmpeg ffprobe; do
        cp "$1/$tool" "$dist/$tool"
        chmod +x "$dist/$tool"
        # Libraries outside of the system are a sign of a non-static build.
        if command -v otool >/dev/null && otool -L "$dist/$tool" | tail -n +2 | grep -qv -e /usr/lib/ -e /System/; then
            echo "warning: $tool uses libraries that other computers will not have:" >&2
            otool -L "$dist/$tool" | tail -n +2 | grep -v -e /usr/lib/ -e /System/ >&2
        fi
    done
else
    echo "note: no ffmpeg copied; the editor will use the one installed on the computer." >&2
fi

echo "ready: $dist"
echo "Copy it onto the drive. A project file (.ave) next to the editor opens on start."
