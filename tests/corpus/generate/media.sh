#!/usr/bin/env bash
# FFmpeg-made media; `generate.sh media` passes the corpus directory.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
cd "${1:?usage: media.sh <corpus directory>}"

# This `-fflags +bitexact` is an input option. Matroska/WebM outputs and each encoder need their
# own, or the file embeds a random UID or FFmpeg's version.
FFMPEG=(ffmpeg -hide_banner -loglevel error -y -fflags +bitexact)

"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=30000/1001:duration=0.4 \
  -an -c:v mpeg4 -pix_fmt yuv420p -g 12 -bf 2 -movflags +write_colr \
  -color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv cfr-bt709-limited.mp4

"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=30:duration=0.5 \
  -vf "select='eq(n,0)+eq(n,1)+eq(n,3)+eq(n,6)+eq(n,10)'" \
  -fps_mode vfr -an -c:v mpeg4 -pix_fmt yuv420p vfr.mp4

"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=30:duration=1.1 \
  -an -c:v mpeg4 -pix_fmt yuv420p -g 30 -bf 2 long-gop.mp4

for codec in mpeg4 mpeg2video; do
  "${FFMPEG[@]}" -f lavfi -i "nullsrc=s=64x48:r=30,format=yuv420p,geq=lum='16+14*N':cb=128:cr=128" \
    -frames:v 15 -an -c:v "$codec" -q:v 1 -g 8 -bf 2 -flags:v +bitexact -fflags +bitexact "$codec-b-frames.avi"
done

# Frame times off the tick grid (90 fps in 1/90000) and rounded by Matroska's milliseconds.
"${FFMPEG[@]}" -f lavfi -i "nullsrc=s=64x48:r=90,format=yuv420p,geq=lum='16+6*N':cb=128:cr=128" \
  -frames:v 30 -an -c:v mpeg4 -q:v 1 -g 1 -video_track_timescale 90000 frame-index-90fps.mov
"${FFMPEG[@]}" -f lavfi -i "nullsrc=s=64x48:r=30000/1001,format=yuv420p,geq=lum='16+6*N':cb=128:cr=128" \
  -frames:v 30 -an -c:v mpeg4 -q:v 1 -g 1 -fflags +bitexact frame-index-2997.mkv

"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=24:duration=0.4 \
  -an -c:v mpeg4 -pix_fmt yuv420p .rotation-base.mp4
"${FFMPEG[@]}" -display_rotation:v:0 90 -i .rotation-base.mp4 -c copy rotation.mp4
rm -f .rotation-base.mp4
# FFmpeg's autorotate applies the display matrix, giving the picture a player shows.
"${FFMPEG[@]}" -i rotation.mp4 -frames:v 1 -pix_fmt rgb24 -bitexact rotation-autorotate.png

# One picture stored eight ways, each tagged with the Exif Orientation that displays it upright.
# 4:4:4 at a multiple of 8x8 so each stored transform codes alike.
for entry in 1: 2:hflip 3:hflip,vflip 4:vflip 5:transpose=cclock_flip 6:transpose=cclock 7:transpose=clock_flip 8:transpose=clock; do
  orientation="${entry%%:*}"
  filter="${entry#*:}"
  "${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=1 -frames:v 1 -vf "${filter:+$filter,}format=yuvj444p" \
    -q:v 2 -flags:v +bitexact ".exif-${orientation}.jpg"
done
# A still with an embedded Display P3 ICC profile, which both hosts read as sRGB code values.
"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=1 -frames:v 1 -vf format=yuvj444p \
  -q:v 2 -flags:v +bitexact .icc.jpg
python3 - <<'TAG'
import struct

def segment(marker, payload):
    return b"\xff" + bytes([marker]) + struct.pack(">H", len(payload) + 2) + payload

def tagged(source, target, *segments):
    data = open(source, "rb").read()
    assert data[:2] == b"\xff\xd8"
    open(target, "wb").write(data[:2] + b"".join(segments) + data[2:])

# One IFD entry: Orientation (0x0112), SHORT, count 1, little-endian TIFF.
for orientation in range(1, 9):
    tiff = b"II*\x00" + struct.pack("<IHHHIHHI", 8, 1, 0x0112, 3, 1, orientation, 0, 0)
    tagged(f".exif-{orientation}.jpg", f"exif-orientation-{orientation}.jpg", segment(0xE1, b"Exif\x00\x00" + tiff))

def s15f16(value):
    return struct.pack(">i", round(value * 65536))

def xyz(x, y, z):
    return b"XYZ \x00\x00\x00\x00" + s15f16(x) + s15f16(y) + s15f16(z)

def text(value):
    return b"desc\x00\x00\x00\x00" + struct.pack(">I", len(value) + 1) + value + b"\x00" + b"\x00" * 79

curve = b"curv\x00\x00\x00\x00" + struct.pack(">IH", 1, 0x0233) + b"\x00\x00"
tags = [
    (b"desc", text(b"Display P3 (gamma 2.2)")),
    (b"cprt", b"text\x00\x00\x00\x00" + b"CC0\x00"),
    (b"wtpt", xyz(0.9642, 1.0, 0.8249)),
    (b"rXYZ", xyz(0.515121, 0.241196, -0.001053)),
    (b"gXYZ", xyz(0.291977, 0.692245, 0.041885)),
    (b"bXYZ", xyz(0.157104, 0.066574, 0.784073)),
    (b"rTRC", curve),
    (b"gTRC", curve),
    (b"bTRC", curve),
]
offset = 128 + 4 + 12 * len(tags)
table = b""
body = b""
for signature, data in tags:
    data += b"\x00" * (-len(data) % 4)
    table += signature + struct.pack(">II", offset + len(body), len(data))
    body += data
size = offset + len(body)
header = struct.pack(">I", size) + b"\x00\x00\x00\x00" + b"\x02\x10\x00\x00" + b"mntrRGB XYZ "
header += struct.pack(">6H", 2026, 1, 1, 0, 0, 0) + b"acsp" + b"\x00" * 24
header += struct.pack(">I", 0) + s15f16(0.9642) + s15f16(1.0) + s15f16(0.8249)
header += b"\x00" * (128 - len(header))
profile = header + struct.pack(">I", len(tags)) + table + body
assert len(profile) == size
tagged(".icc.jpg", "icc-display-p3.jpg", segment(0xE2, b"ICC_PROFILE\x00\x01\x01" + profile))
TAG
rm -f .exif-?.jpg .icc.jpg

"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=25:duration=0.5 \
  -itsoffset 0.125 -f lavfi -i sine=frequency=440:sample_rate=48000:duration=0.375 \
  -map 0:v -map 1:a -c:v mpeg4 -pix_fmt yuv420p -c:a aac -shortest edit-list.mp4

# MPEG-TS starts its streams at the 1.4 s mux delay, not at zero.
"${FFMPEG[@]}" -f lavfi -i sine=frequency=440:sample_rate=48000:duration=0.4 \
  -c:a aac -b:a 96k -f mpegts audio-mpegts.ts

# A stream starting at 12345 s, where a WAV from time zero would hold 4.7 GB of silence.
"${FFMPEG[@]}" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=0.2" -ac 2 \
  -c:a aac -b:a 96k -flags:a +bitexact -output_ts_offset 12345 -f mpegts audio-late-start.ts

# A raw elementary stream, whose demuxer can only seek within the index it has built so far.
"${FFMPEG[@]}" -f lavfi -i sine=frequency=440:sample_rate=48000:duration=0.4 \
  -c:a aac -b:a 96k -flags:a +bitexact -f adts audio-adts.aac

# A raw ADTS stream changing from 44.1 to 48 kHz; FFmpeg times every packet at the first rate.
"${FFMPEG[@]}" -f lavfi -i sine=frequency=440:sample_rate=44100:duration=0.5 \
  -c:a aac -b:a 96k -flags:a +bitexact -f adts .rate-change-a.aac
"${FFMPEG[@]}" -f lavfi -i sine=frequency=440:sample_rate=48000:duration=0.5 \
  -c:a aac -b:a 96k -flags:a +bitexact -f adts .rate-change-b.aac
cat .rate-change-a.aac .rate-change-b.aac > audio-adts-rate-change.aac
rm -f .rate-change-a.aac .rate-change-b.aac

"${FFMPEG[@]}" -f lavfi -i sine=frequency=997:sample_rate=44100:duration=0.4 \
  -vn -c:a aac -b:a 96k audio-only-aac-priming.m4a

"${FFMPEG[@]}" -f lavfi -i sine=frequency=440:sample_rate=44100:duration=1 \
  -f lavfi -i sine=frequency=660:sample_rate=44100:duration=1 \
  -filter_complex '[0][1]join=inputs=2:channel_layout=stereo,atrim=end_sample=44032' \
  -c:a aac -b:a 96k -flags:a +bitexact -movie_timescale 44100 aac-joined-first.m4a
"${FFMPEG[@]}" -f lavfi -i sine=frequency=880:sample_rate=48000:duration=1 \
  -c:a aac -b:a 64k -flags:a +bitexact aac-joined-second.m4a
python3 "$here/join-sound-mp4.py" aac-joined-first.m4a aac-joined-second.m4a aac-joined.m4a
sound_part() {
  local out="$1" rate="$2" left="0.12*sin(2*PI*$4*t)" right="0.12*sin(2*PI*($4+220)*t)"
  local source="$left|$right"
  if [[ "$3" == mono ]]; then source="$left"; fi
  shift 4
  "${FFMPEG[@]}" -f lavfi -i "aevalsrc=$source:s=$rate:d=0.5" "$@" \
    -flags:a +bitexact -movie_timescale "$rate" -f mp4 "$out"
}
join_parts() {
  python3 "$here/join-sound-mp4.py" .part-a.m4a .part-b.m4a "$1"
  rm .part-a.m4a .part-b.m4a
}
sound_part .part-a.m4a 44100 stereo 440 -c:a alac -sample_fmt s16p
sound_part .part-b.m4a 48000 stereo 880 -c:a alac -sample_fmt s16p
join_parts joined-alac-rates.m4a
sound_part .part-a.m4a 44100 stereo 440 -c:a alac -sample_fmt s16p
sound_part .part-b.m4a 48000 mono 880 -c:a alac -sample_fmt s16p
join_parts joined-alac-stereo-mono.m4a
sound_part .part-a.m4a 48000 stereo 440 -c:a alac -sample_fmt s16p
sound_part .part-b.m4a 48000 stereo 880 -c:a alac -sample_fmt s32p
join_parts joined-alac-depths.m4a
sound_part .part-a.m4a 48000 stereo 440 -c:a flac -sample_fmt s16
sound_part .part-b.m4a 48000 stereo 880 -c:a flac -sample_fmt s32 -strict -2
join_parts joined-flac-depths.mp4
sound_part .part-a.m4a 48000 stereo 440 -c:a aac
sound_part .part-b.m4a 48000 stereo 880 -c:a alac -sample_fmt s16p
join_parts joined-aac-alac.m4a
sound_part .part-a.m4a 48000 mono 440 -c:a aac
sound_part .part-b.m4a 48000 stereo 880 -c:a aac
join_parts joined-aac-mono-stereo.m4a
sound_part .part-a.m4a 48000 stereo 440 -c:a aac
sound_part .part-b.m4a 48000 stereo 880 -c:a aac -b:a 96k
join_parts joined-aac-equal.m4a

# Clean audio timestamp gaps: frames in [1 s, 2 s) dropped before encoding.
"${FFMPEG[@]}" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=3,asetnsamples=n=960:p=0,aselect='not(between(t,1,1.999))'" \
  -c:a pcm_s16le -fflags +bitexact -flags:a +bitexact audio-gap.mkv
"${FFMPEG[@]}" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=3,asetnsamples=n=1024:p=0,aselect='not(between(t,1,1.999))'" \
  -c:a aac -b:a 96k -flags:a +bitexact -f mpegts audio-gap.ts

# Audio timestamps that overflow a 64-bit sample index, ahead and behind.
python3 "$here/audio-pts.py" audio-pts-ahead.mkv audio-pts-behind.mkv

# First-order ambisonics declared by a QuickTime `SA3D` box, read by FFmpeg as `ambisonic 1`.
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=0.4|0.3|0.2|0.1:c=4.0:s=48000:d=0.1" \
  -c:a pcm_s16le -fflags +bitexact -flags:a +bitexact .ambisonic.mov
python3 - <<'PATCH'
import struct
data = bytearray(open(".ambisonic.mov", "rb").read())
assert data.find(b"mdat") < data.find(b"moov")
path, start, end = [], 0, len(data)
for name in [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd", b"sowt"]:
    at = start
    while data[at + 4 : at + 8] != name:
        at += struct.unpack_from(">I", data, at)[0]
        assert at < end, name
    path.append(at)
    start, end = at + (16 if name == b"stsd" else 8), at + struct.unpack_from(">I", data, at)[0]
payload = struct.pack(">BBIBBI", 0, 0, 1, 0, 0, 4) + b"".join(struct.pack(">I", channel) for channel in range(4))
box = struct.pack(">I4s", 8 + len(payload), b"SA3D") + payload
data[end:end] = box
for at in path:
    struct.pack_into(">I", data, at, struct.unpack_from(">I", data, at)[0] + len(box))
open("audio-ambisonic.mov", "wb").write(data)
PATCH
rm -f .ambisonic.mov

# Stream selection: a subtitle stream first, cover art as the only video, and an undecodable AC-4
# track (the `mp4a` entry renamed).
printf '1\n00:00:00,000 --> 00:00:00,200\nalpha2\n' >.subtitle.srt
"${FFMPEG[@]}" -i .subtitle.srt -f lavfi -i testsrc2=size=64x48:rate=25:duration=0.2 \
  -f lavfi -i sine=frequency=440:sample_rate=48000:duration=0.2 \
  -map 0:s -map 1:v -map 2:a -c:s srt -c:v mpeg4 -c:a aac -b:a 64k \
  -fflags +bitexact -flags:v +bitexact -flags:a +bitexact subtitle-first.mkv
rm -f .subtitle.srt
"${FFMPEG[@]}" -f lavfi -i sine=frequency=440:sample_rate=44100:duration=0.2 \
  -f lavfi -i color=red:size=64x48:rate=1 -map 0:a -map 1:v -frames:v 1 \
  -c:a aac -b:a 64k -c:v png -disposition:v attached_pic \
  -fflags +bitexact -flags:a +bitexact -flags:v +bitexact cover-art.m4a
"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=25:duration=0.2 \
  -f lavfi -i sine=frequency=440:sample_rate=48000:duration=0.2 \
  -c:v mpeg4 -c:a aac -b:a 64k -fflags +bitexact -flags:v +bitexact -flags:a +bitexact .undecodable.mp4
python3 - <<'PATCH'
data = bytearray(open(".undecodable.mp4", "rb").read())
entry = data.find(b"mp4a")
assert entry > 0 and data.find(b"mp4a", entry + 1) == -1
descriptor = data.find(b"esds", entry)
data[entry : entry + 4] = b"ac-4"
data[descriptor : descriptor + 4] = b"skip"
open("audio-undecodable.mp4", "wb").write(data)
PATCH
rm -f .undecodable.mp4

# 6 s at 30 fps then 1 s at 60 fps, so FFmpeg guesses 30 fps for the whole stream.
"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=30:duration=6 -an -c:v mpeg4 \
  -enc_time_base 1/60 -g 30 -bf 0 -flags:v +bitexact .vfr-30.mp4
"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=60:duration=1 -an -c:v mpeg4 \
  -enc_time_base 1/60 -g 30 -bf 0 -flags:v +bitexact .vfr-60.mp4
printf 'file .vfr-30.mp4\nfile .vfr-60.mp4\n' >.vfr.txt
"${FFMPEG[@]}" -f concat -safe 0 -i .vfr.txt -c copy -fflags +bitexact vfr-rising.mp4
rm -f .vfr-30.mp4 .vfr-60.mp4 .vfr.txt

# One video frame then ten seconds of audio, which a video decoder must read past.
"${FFMPEG[@]}" -f lavfi -i color=red:size=64x48:rate=25:duration=0.04 -f lavfi -i anullsrc=r=48000:cl=mono \
  -t 10 -c:v mpeg4 -c:a aac -b:a 16k -fflags +bitexact -flags:v +bitexact -flags:a +bitexact video-short-audio-long.mkv

# Opus needs 80 ms of pre-roll after a seek; MP4 keeps timestamps sample-exact.
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=0.3*sin(2*PI*440*t)+0.2*sin(2*PI*3000*t):s=48000:d=0.6" \
  -c:a opus -strict experimental -b:a 96k -fflags +bitexact -flags:a +bitexact audio-opus.mp4
# The same Opus in Ogg, on one page and on pages of three packets.
"${FFMPEG[@]}" -i audio-opus.mp4 -c copy -fflags +bitexact audio-opus.ogg
"${FFMPEG[@]}" -i audio-opus.mp4 -c copy -fflags +bitexact -oggpagesize 500 audio-opus-pages.ogg

# Audio seek versus straight decode. Matroska and WebM round timestamps to the millisecond.
SEEK_TONES="aevalsrc=0.25*sin(2*PI*440*t)+0.2*sin(2*PI*1234.5*t)+0.15*sin(2*PI*3100*t):d=1.6"
for rate in 48000 44100; do
  suffix=$([[ $rate == 48000 ]] && echo "" || echo "-$rate")
  "${FFMPEG[@]}" -f lavfi -i "$SEEK_TONES:s=$rate" -c:a aac -b:a 96k -fflags +bitexact \
    -flags:a +bitexact "audio-seek-aac$suffix.mkv"
done
"${FFMPEG[@]}" -f lavfi -i "$SEEK_TONES:s=48000" -c:a aac -b:a 96k -fflags +bitexact -flags:a +bitexact \
  audio-seek-aac.mp4
"${FFMPEG[@]}" -i audio-seek-aac.mkv -c copy -fflags +bitexact audio-seek-aac-remux.mp4
for container in webm mp4; do
  "${FFMPEG[@]}" -f lavfi -i "$SEEK_TONES:s=48000" -c:a opus -strict experimental -b:a 96k \
    -fflags +bitexact -flags:a +bitexact "audio-seek-opus.$container"
done

"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=24:duration=0.4 \
  -an -c:v mpeg4 -pix_fmt yuv420p video-only.mp4

# 5.1 PCM at fixed speaker levels with a 50 ms offset, in QuickTime to keep the 1/48000 sample grid.
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=0.1|0.2|0.3|0.4|0.5|0.6:c=5.1:s=48000:d=0.1" \
  -c:a pcm_s16le -output_ts_offset 0.05 -fflags +bitexact -flags:a +bitexact \
  audio-surround-offset.mov

# Container-declared speaker layouts (WAVE channel masks, QuickTime `chan`), one level per speaker.
for entry in "audio-3.0.wav:3.0:0.1|0.2|0.3" "audio-quad.wav:quad:0.1|0.2|0.3|0.4" \
  "audio-lcr.mov:FC+FL+FR:0.3|0.1|0.2" "audio-quad.mov:quad:0.1|0.2|0.3|0.4" \
  "audio-5.1.4.wav:5.1.4:0.05|0.1|0.15|0.2|0.25|0.3|0.35|0.4|0.45|0.5"; do
  IFS=: read -r name layout levels <<<"$entry"
  "${FFMPEG[@]}" -f lavfi -i "aevalsrc=${levels}:c=${layout}:s=48000:d=0.1" \
    -c:a pcm_s16le -flags:a +bitexact "$name"
done
# Float WAVE with a LIST chunk before its data; 8-bit WAVE whose odd data chunk is padded.
"${FFMPEG[@]}" -f lavfi -i sine=frequency=440:sample_rate=8000:duration=0.05 -c:a pcm_f32le \
  -flags:a +bitexact -metadata title=Tone audio-f32-list.wav
"${FFMPEG[@]}" -f lavfi -i sine=frequency=440:sample_rate=8000 -af atrim=end_sample=101 \
  -c:a pcm_u8 -flags:a +bitexact -metadata title=Tone audio-u8-odd.wav
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=0.3*sin(2*PI*300*t)|0.2*sin(2*PI*500*t):c=stereo:s=48000:d=0.1" \
  -c:a pcm_s16le -flags:a +bitexact audio-stereo-pcm.wav
"${FFMPEG[@]}" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=1" \
  -c:a alac -fflags +bitexact -flags:a +bitexact audio-alac.m4a
# Two audio streams, stereo then quad, for clip stream and channel selection.
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=0.1|0.2:c=stereo:s=48000:d=0.1" \
  -f lavfi -i "aevalsrc=0.3|0.4|0.5|0.6:c=quad:s=48000:d=0.1" -map 0:a -map 1:a \
  -metadata:s:a:1 language=eng \
  -c:a pcm_s16le -fflags +bitexact -flags:a +bitexact audio-two-streams.mov
"${FFMPEG[@]}" -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=2" \
  -f lavfi -i "sine=frequency=660:sample_rate=48000:duration=2" -map 0:a -map 1:a \
  -c:a:0 adpcm_ima_qt -c:a:1 aac -b:a:1 64k -flags:a +bitexact audio-disallowed-first.mov
for entry in audio-default-second:0 audio-two-defaults:default; do
  "${FFMPEG[@]}" -f lavfi -i "sine=frequency=440:sample_rate=8000:duration=1" \
    -f lavfi -i "sine=frequency=880:sample_rate=12000:duration=1" -map 0:a -map 1:a \
    -disposition:a:0 "${entry#*:}" -disposition:a:1 default \
    -c:a pcm_s16le -fflags +bitexact -flags:a +bitexact "${entry%%:*}.mov"
done
# Codec-declared AAC layouts. Each speaker has its own tone so a decoded plane identifies it.
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=0.3*sin(2*PI*300*t)|0.3*sin(2*PI*500*t)|0.3*sin(2*PI*700*t):c=3.0:s=48000:d=0.5" \
  -c:a aac -b:a 192k -flags:a +bitexact audio-aac-3.0.mp4
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=0.3*sin(2*PI*300*t)|0.3*sin(2*PI*500*t)|0.3*sin(2*PI*700*t)|0.3*sin(2*PI*60*t)|0.3*sin(2*PI*900*t)|0.3*sin(2*PI*1100*t):c=5.1:s=48000:d=0.5" \
  -c:a aac -b:a 320k -flags:a +bitexact audio-aac-5.1.mp4
# Layouts declared outside an AAC channel configuration and unlike the count's default.
tones() {
  local speaker expression=""
  for speaker in "$@"; do
    case "$speaker" in
      FL) frequency=300 ;; FR) frequency=500 ;; FC) frequency=700 ;; LFE) frequency=60 ;;
      BL) frequency=900 ;; BR) frequency=1100 ;; SL) frequency=1300 ;; SR) frequency=1500 ;;
      BC) frequency=1700 ;;
    esac
    expression+="${expression:+|}0.3*sin(2*PI*${frequency}*t)"
  done
  echo "$expression"
}
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=$(tones FL FR BL BR):c=quad:s=48000:d=0.5" \
  -c:a aac -b:a 256k -flags:a +bitexact audio-aac-quad.mp4
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=$(tones FL FR FC LFE BL BR SL SR):c=7.1:s=48000:d=0.5" \
  -c:a aac -b:a 448k -flags:a +bitexact audio-aac-7.1.mp4
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=$(tones FL FR FC):c=3.0:s=48000:d=0.5" \
  -c:a aac -b:a 192k -flags:a +bitexact -f adts audio-adts-3.0.aac
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=$(tones FL FR FC LFE SL SR):c=5.1(side):s=48000:d=0.5" \
  -c:a ac3 -b:a 384k -flags:a +bitexact audio-ac3-5.1.mp4
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=$(tones FL FR FC SL SR):c=5.0(side):s=48000:d=0.5" \
  -c:a eac3 -b:a 256k -flags:a +bitexact audio-eac3-5.0.mp4
# At this bit rate the encoder writes syncframes of three blocks, and the muxer puts two in a packet.
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=$(tones FL FR FC SL SR):c=5.0(side):s=48000:d=0.5" \
  -c:a eac3 -b:a 1536k -flags:a +bitexact audio-eac3-three-blocks.mp4
python3 "$here/stereo-entry.py" audio-ac3-5.1.mp4 audio-ac3-5.1-stereo-entry.mp4
"${FFMPEG[@]}" -f lavfi -i sine=frequency=440:sample_rate=48000:duration=0.5 \
  -c:a eac3 -b:a 96k -flags:a +bitexact .mono.mp4
python3 "$here/stereo-entry.py" .mono.mp4 audio-eac3-mono-stereo-entry.mp4
rm -f .mono.mp4
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=$(tones FL FR FC LFE SL SR):c=5.1(side):s=48000:d=0.3" \
  -c:a dca -strict -2 -flags:a +bitexact -fflags +bitexact audio-dts-5.1.mkv
# FFmpeg warns that FLAC names no 4.0; the muxer declares it in the comment.
for name in audio-flac-4.0.flac audio-flac-4.0.mkv; do
  "${FFMPEG[@]}" -f lavfi -i "aevalsrc=$(tones FL FR FC BC):c=4.0:s=48000:d=0.3" \
    -loglevel fatal -c:a flac -flags:a +bitexact -fflags +bitexact "$name"
done
"${FFMPEG[@]}" -f lavfi -i sine=frequency=440:sample_rate=48000:duration=0.1 -c:a flac \
  -flags:a +bitexact -fflags +bitexact audio-flac.ogg
"${FFMPEG[@]}" -f lavfi -i sine=frequency=440:sample_rate=48000:duration=2 -c:a flac \
  -flags:a +bitexact -fflags +bitexact whole.ogg
python3 "$here/ogg-empty-last.py" whole.ogg audio-flac-pages.ogg
rm whole.ogg
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=0.3*sin(2*PI*(100*t+30*t*t))+0.005*(2*random(0)-1):s=8000:d=6" \
  -c:a flac -flags:a +bitexact -fflags +bitexact audio-flac-sweep-loud.ogg
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=0.01*sin(2*PI*(100*t+30*t*t)):s=8000:d=6" \
  -c:a flac -flags:a +bitexact -fflags +bitexact audio-flac-sweep-quiet.ogg
# PCM in MP4 with an ISO/IEC 23001-8 `chnl` box: a channel configuration and explicit positions.
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=0.3|0.1|0.2:c=FC+FL+FR:s=48000:d=0.1" \
  -c:a pcm_s16le -flags:a +bitexact -f mp4 audio-ipcm-lcr.mp4
"${FFMPEG[@]}" -f lavfi -i "aevalsrc=0.1|0.2|0.3|0.4:c=quad:s=48000:d=0.1" \
  -c:a pcm_s16le -flags:a +bitexact -f mp4 audio-ipcm-quad.mp4

"${FFMPEG[@]}" -f lavfi -i testsrc=size=65x49:rate=12:duration=0.4 \
  -an -c:v ffv1 -pix_fmt yuv444p odd-dimensions.avi

"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=25:duration=0.4 \
  -an -c:v mpeg4 -pix_fmt yuv420p -movflags +write_colr \
  -color_primaries smpte170m -color_trc smpte170m -colorspace smpte170m -color_range pc bt601-full.mp4

"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=25:duration=0.4 \
  -an -c:v mpeg4 -pix_fmt yuv420p missing-color-metadata.mp4

# ProRes 4444 PQ BT.2020 with and without alpha, a layout the renderer must convert.
for alpha in alpha: opaque:; do
  name="${alpha%%:*}"
  "${FFMPEG[@]}" -f lavfi -i "color=black:size=64x48:rate=30:duration=0.1,format=yuva444p10le,geq=\
lum='if(lt(Y,32),64+876*X/63,if(lt(X,16),300,if(lt(X,32),500,if(lt(X,48),650,800))))':\
cb='if(lt(Y,32),512,if(lt(X,16),420,if(lt(X,32),600,if(lt(X,48),460,560))))':\
cr='if(lt(Y,32),512,if(lt(X,16),620,if(lt(X,32),430,if(lt(X,48),560,480))))':\
a='if(lt(Y,32),1023,if(lt(X,32),512,1023))',\
setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc:range=tv" \
    -an -c:v prores_ks -profile:v 4444 \
    $([[ "$name" == alpha ]] && echo "-pix_fmt yuva444p10le -alpha_bits 16" || echo "-pix_fmt yuv444p10le") \
    -flags:v +bitexact "prores-pq-${name}.mov"
done

green_bands="color=c=0x00ff00:s=64x48:r=30:d=0.4,format=rgba,\
geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='if(lt(X,16),0,if(lt(X,32),128,255))'"
"${FFMPEG[@]}" -f lavfi -i "$green_bands" -an -c:v qtrle -pix_fmt argb -flags:v +bitexact qtrle-alpha.mov
"${FFMPEG[@]}" -f lavfi -i "$green_bands" -an -c:v png -pix_fmt rgba -flags:v +bitexact png-alpha.mov
"${FFMPEG[@]}" -f lavfi -i "$green_bands" -t 0.1 -an -c:v rawvideo -pix_fmt rgba \
  -flags:v +bitexact rawvideo-alpha.mov
"${FFMPEG[@]}" -f lavfi -i "color=c=0x00ff00:s=64x48:r=30:d=0.4,format=yuva420p,\
geq=lum='lum(X,Y)':cb='cb(X,Y)':cr='cr(X,Y)':a='if(lt(X,16),0,if(lt(X,32),128,255))'" \
  -an -c:v ffv1 -pix_fmt yuva420p -threads 1 -fflags +bitexact -flags:v +bitexact ffv1-alpha.mkv
# GIF89a marks at most one palette index transparent, so its alpha is 0 or 255.
"${FFMPEG[@]}" -f lavfi -i "color=c=0x00ff00:s=64x48:r=30:d=0.4,format=rgba,\
geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='if(lt(X,32),0,255)'" -an \
  -vf "split[a][b];[a]palettegen=reserve_transparent=1:max_colors=4[p];[b][p]paletteuse=alpha_threshold=128" \
  -c:v gif -flags:v +bitexact gif-alpha.gif

# ProRes 422 HQ, which declares no chroma siting, with a blue-difference step halfway across.
"${FFMPEG[@]}" -f lavfi -i "color=black:size=64x48:rate=30:duration=0.1,format=yuv422p10le,\
geq=lum='512':cb='if(lt(X,W/2),300,700)':cr='512',\
setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv" \
  -an -c:v prores_ks -profile:v 3 -pix_fmt yuv422p10le -flags:v +bitexact prores-422-unsited.mov

# Host parity uses identical pixels: PNG frames for the browser and QuickTime containing those
# frames for native decoding.
mkdir -p parity-frames
"${FFMPEG[@]}" -f lavfi -i testsrc2=size=96x64:rate=12:duration=1 \
  -pix_fmt rgb24 -flags:v +bitexact -start_number 0 parity-frames/%02d.png
"${FFMPEG[@]}" -framerate 12 -start_number 0 -i parity-frames/%02d.png \
  -c:v png -pix_fmt rgb24 -fflags +bitexact -flags:v +bitexact parity-rgb.mov
"${FFMPEG[@]}" -f lavfi -i rgbtestsrc=size=96x64 -frames:v 1 \
  -pix_fmt rgb24 -flags:v +bitexact parity-image.png
# The effects parity project's 3D LUT, 5^3 entries, red fastest.
python3 - <<'LUT'
lines = ['TITLE "alpha2 parity grade"', "LUT_3D_SIZE 5"]
for b in range(5):
    for g in range(5):
        for r in range(5):
            red, green, blue = r / 4, g / 4, b / 4
            grade = (
                min(1, red * 0.9 + 0.08 + 0.1 * green * blue),
                green**1.3 * 0.95 + 0.03,
                blue * 0.8 + 0.12 * red,
            )
            lines.append(" ".join(f"{value:.6f}" for value in grade))
open("parity-grade.cube", "w").write("\n".join(lines) + "\n")
LUT

# RGB outside BT.709's gamut, which `transcode` must not encode as YUV. Tagged with `setparams`
# because output options alone leave the primaries unwritten in some versions.
for entry in rgb-bt2020:gbrp:bt2020 rgb-smpte170m:gbrp:smpte170m rgb10-bt2020:gbrp10le:bt2020; do
  IFS=: read -r name format primaries <<<"$entry"
  "${FFMPEG[@]}" -f lavfi -i color=c=red:size=64x48:rate=25:duration=0.2 \
    -vf "format=$format,setparams=color_primaries=$primaries:color_trc=bt709:colorspace=gbr:range=pc" \
    -an -c:v ffv1 -fflags +bitexact -flags:v +bitexact "$name.mkv"
done

# Wide-gamut SDR, lossless 10-bit, so the conversion is checked from exact codes.
"${FFMPEG[@]}" -f lavfi -i "color=black:size=64x48:rate=25:duration=0.2,format=yuv420p10le,geq=\
lum='if(lt(Y,24),if(lt(X,32),470,520),if(lt(X,32),658,600))':\
cb='if(lt(Y,12),if(lt(X,16),512,470),if(lt(X,16),189,430))':\
cr='if(lt(Y,12),if(lt(X,16),512,440),if(lt(X,16),100,600))',\
setparams=color_primaries=bt2020:color_trc=bt2020-10:colorspace=bt2020nc:range=tv" \
  -an -c:v ffv1 -fflags +bitexact -flags:v +bitexact bt2020-sdr.mkv

# Rates an MPEG-4 Part 2 time base (16-bit denominator) cannot hold exactly.
for rate in 120000 240000; do
  "${FFMPEG[@]}" -f lavfi -i "testsrc2=size=64x48:rate=$rate/1001" -frames:v 30 \
    -an -c:v mpeg4 -video_track_timescale "$rate" -fflags +bitexact -flags:v +bitexact \
    "rate-$((rate / 1000))-1001.mp4"
done
"${FFMPEG[@]}" -f lavfi -i testsrc2=size=64x48:rate=30 -frames:v 12 \
  -vf "settb=1/60000,setpts='N*N*439+N*1337'" -fps_mode passthrough -enc_time_base 1/60000 \
  -an -c:v mpeg4 -video_track_timescale 60000 -fflags +bitexact -flags:v +bitexact vfr-average.mp4

# Non-square pixels, with and without a 90-degree display matrix.
"${FFMPEG[@]}" -f lavfi -i testsrc2=size=60x48:rate=25:duration=0.2 -vf setsar=16/15 \
  -an -c:v mpeg4 -pix_fmt yuv420p -fflags +bitexact -flags:v +bitexact sar-16-15.mp4
"${FFMPEG[@]}" -display_rotation:v:0 90 -i sar-16-15.mp4 -c copy -fflags +bitexact sar-16-15-rotation.mp4

# A clock starting at 101.4 s (100 s offset plus the 1.4 s mux delay).
"${FFMPEG[@]}" -f lavfi -i "nullsrc=s=64x48:r=25,format=yuv420p,geq=lum='16+N':cb=128:cr=128" \
  -frames:v 150 -an -c:v mpeg2video -q:v 1 -g 1 -output_ts_offset 100 -fflags +bitexact \
  -flags:v +bitexact ts-offset-100.ts

# Matroska block layouts FFmpeg's muxer never writes: lacing, BlockGroups, unknown sizes.
python3 "$here/matroska-blocks.py" audio-seek-opus.webm subtitle-first.mkv matroska-laced.mkv \
  matroska-groups.mkv

# These need encoders the LGPL SDK does not ship: point FFMPEG_ENCODERS at an FFmpeg with libx264
# and libvpx.
if [[ -n "${FFMPEG_ENCODERS:-}" ]]; then
  ENCODE=("$FFMPEG_ENCODERS" -hide_banner -loglevel error -y -fflags +bitexact)
  # Decodable by every desktop hardware decoder.
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=128x96:rate=30:duration=1 \
    -an -c:v libx264 -profile:v high -pix_fmt yuv420p -g 30 -bf 2 -refs 4 \
    -x264-params threads=1:sliced-threads=0 h264-long-gop.mp4
  # Large enough that browsers pick a hardware decoder.
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=1920x1080:rate=30:duration=0.5 \
    -an -c:v libx264 -profile:v high -pix_fmt yuv420p -crf 30 \
    -x264-params threads=1:sliced-threads=0 -flags:v +bitexact h264-1080p.mp4
  # NVDEC accepts High 10 at open, then fails on the first packet.
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=128x96:rate=30:duration=0.5 \
    -an -c:v libx264 -profile:v high10 -pix_fmt yuv420p10le \
    -x264-params threads=1:sliced-threads=0 h264-high10.mp4
  # Below some decoders' VP9 minimum height, which fails on the first packet, not at open.
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=128x96:rate=30:duration=0.5 \
    -an -c:v libvpx-vp9 -b:v 200k -pix_fmt yuv420p -threads 1 \
    -fflags +bitexact -flags:v +bitexact vp9.webm
  # VP9 within every hardware decoder's minimum size.
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=192x128:rate=30:duration=1 \
    -an -c:v libvpx-vp9 -b:v 300k -pix_fmt yuv420p -threads 1 \
    -fflags +bitexact -flags:v +bitexact vp9-128.webm
  printf "file vp9-128.webm\nfile vp9.webm\n" > .vp9-res-change.txt
  "${FFMPEG[@]}" -f concat -safe 0 -i .vp9-res-change.txt -map 0:v -c copy -fflags +bitexact vp9-res-change.webm
  rm -f .vp9-res-change.txt
  for size in 320x180 180x320; do
    "${ENCODE[@]}" -f lavfi -i testsrc2=size="$size":rate=30:duration=0.5 \
      -an -c:v libvpx -b:v 300k -pix_fmt yuv420p -threads 1 \
      -fflags +bitexact -flags:v +bitexact ".vp8-$size.webm"
    echo "file .vp8-$size.webm"
  done > .vp8-turned.txt
  "${FFMPEG[@]}" -f concat -safe 0 -i .vp8-turned.txt -map 0:v -c copy -fflags +bitexact vp8-turned.webm
  rm -f .vp8-turned.txt .vp8-320x180.webm .vp8-180x320.webm
  # Lossless VP9 with alpha bands 0, 128 and 255.
  "${ENCODE[@]}" -f lavfi -i "color=c=0x00ff00:s=64x48:r=30:d=0.4,format=yuva420p,\
geq=lum='lum(X,Y)':cb='cb(X,Y)':cr='cr(X,Y)':a='if(lt(X,16),0,if(lt(X,32),128,255))'" \
    -an -c:v libvpx-vp9 -pix_fmt yuva420p -lossless 1 -threads 1 \
    -fflags +bitexact -flags:v +bitexact vp9-alpha.webm
  # Lossless VP9 with alpha in three 10-frame GOPs; luma and alpha both step with the frame number.
  "${ENCODE[@]}" -f lavfi -i "nullsrc=s=192x128:r=30,format=yuva420p,\
geq=lum='40+6*N':cb=128:cr=128:a='250-8*N'" \
    -frames:v 30 -an -c:v libvpx-vp9 -pix_fmt yuva420p -lossless 1 -g 10 -threads 1 \
    -fflags +bitexact -flags:v +bitexact vp9-alpha-gop.webm
  "${ENCODE[@]}" -f lavfi -i "color=c=0x00ff00:s=64x48:r=30:d=0.4,format=yuva420p,\
geq=lum='lum(X,Y)':cb='cb(X,Y)':cr='cr(X,Y)':a='if(lt(X,16),0,if(lt(X,32),128,255))'" \
    -an -c:v libvpx -pix_fmt yuva420p -auto-alt-ref 0 -b:v 4M -threads 1 \
    -fflags +bitexact -flags:v +bitexact vp8-alpha.webm
  "${ENCODE[@]}" -f lavfi -i "nullsrc=s=192x128:r=30,format=yuva420p,\
geq=lum='40+6*N':cb=128:cr=128:a='250-8*N'" \
    -frames:v 30 -an -c:v libvpx -pix_fmt yuva420p -auto-alt-ref 0 -b:v 4M -g 10 -threads 1 \
    -fflags +bitexact -flags:v +bitexact vp8-alpha-gop.webm
  # Lossless BT.709 limited, so a browser's conversion can be compared with the frame's planes.
  "${ENCODE[@]}" -f lavfi -i "color=gray:size=256x64:rate=30:duration=0.5,format=yuv420p,geq=\
lum='if(lt(Y,32),16+219*X/255,if(lt(X,64),110,if(lt(X,128),145,if(lt(X,192),80,170))))':\
cb='if(lt(Y,16),128,if(lt(X,32),100,if(lt(X,64),160,if(lt(X,96),150,120))))':\
cr='if(lt(Y,16),128,if(lt(X,32),170,if(lt(X,64),100,if(lt(X,96),120,140))))'" \
    -an -c:v libvpx-vp9 -lossless 1 -pix_fmt yuv420p -threads 1 \
    -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv \
    -fflags +bitexact -flags:v +bitexact vp9-color.webm
  # Packet copy source: closed 30-frame GOPs plus AAC.
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=128x96:rate=30:duration=2 \
    -f lavfi -i sine=frequency=440:sample_rate=48000:duration=2 \
    -c:v libx264 -profile:v high -pix_fmt yuv420p -g 30 -keyint_min 30 -sc_threshold 0 -bf 2 \
    -x264-params threads=1:sliced-threads=0 \
    -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv \
    -c:a aac -ac 2 -b:a 96k -shortest h264-bt709-copy.mp4
  # Packet copy refusals: a mirroring display matrix, and 4:3 pixels declared only in the SPS VUI.
  "${FFMPEG[@]}" -display_hflip -i h264-bt709-copy.mp4 -c copy h264-bt709-hflip.mp4
  # Mirroring display matrices, with FFmpeg's autorotated pictures as references.
  "${FFMPEG[@]}" -display_vflip -i h264-bt709-copy.mp4 -c copy h264-bt709-vflip.mp4
  "${FFMPEG[@]}" -display_rotation 90 -display_hflip -i h264-bt709-copy.mp4 -c copy h264-bt709-transverse.mp4
  # Matroska expresses the same as a projection pose (roll, and a 180-degree yaw for the mirror).
  "${FFMPEG[@]}" -i h264-bt709-transverse.mp4 -map 0:v -c copy -fflags +bitexact h264-bt709-transverse.mkv
  for mirrored in hflip vflip transverse; do
    "${FFMPEG[@]}" -i "h264-bt709-${mirrored}.mp4" -frames:v 1 -pix_fmt rgb24 -bitexact "h264-bt709-${mirrored}-autorotate.png"
  done
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -c copy -bsf:v h264_metadata=sample_aspect_ratio=4/3 .vui-sar.mp4
  python3 - <<'PATCH'
data = bytearray(open(".vui-sar.mp4", "rb").read())
box = data.find(b"pasp")
assert box > 0 and data.find(b"pasp", box + 1) == -1
data[box : box + 4] = b"free"
open("h264-bt709-vui-sar.mp4", "wb").write(data)
PATCH
  rm -f .vui-sar.mp4
  # Pixel aspect ratio sources: VUI only, a `pasp` box overriding the SPS, and a mid-stream change.
  "${FFMPEG[@]}" -i h264-bt709-vui-sar.mp4 -map 0:v -c copy -f mpegts h264-bt709-vui-sar.ts
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0:v -c copy -aspect 16:9 h264-bt709-pasp.mp4
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0:v -c copy -frames:v 30 -bsf:v h264_metadata=sample_aspect_ratio=4/3 .sar-first.mp4
  "${FFMPEG[@]}" -ss 1 -i h264-bt709-copy.mp4 -map 0:v -c copy .sar-second.mp4
  printf "file .sar-first.mp4\nfile .sar-second.mp4\n" > .sar-change.txt
  "${FFMPEG[@]}" -f concat -safe 0 -i .sar-change.txt -c copy -f mpegts h264-bt709-sar-change.ts
  rm -f .sar-first.mp4 .sar-second.mp4 .sar-change.txt
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 \
    -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=2" \
    -f lavfi -i "anoisesrc=amplitude=0.3:sample_rate=48000:duration=2:seed=1" \
    -map 0:v -map 1:a -map 2:a -c:v copy -c:a aac -b:a 64k \
    -disposition:a:0 0 -disposition:a:1 default \
    -metadata:s:a:0 title=Tone -metadata:s:a:0 language=eng \
    -metadata:s:a:1 title=Noise -metadata:s:a:1 language=kor \
    -fflags +bitexact -flags:a +bitexact h264-two-sounds.mp4
  # Inexact demuxer seeks: MPEG-TS marks every packet a keyframe; Matroska rounds to milliseconds.
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0:v -c copy -f mpegts h264-bt709-copy.ts
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0:v -c copy -fflags +bitexact h264-bt709-copy.mkv
  # MPEG-TS times have 33 bits at 90 kHz (ISO/IEC 13818-1, 2.4.3.7), which wrap at 95 443.717689 s.
  for start in wraps:95441.3 before-wrap:95041.3; do
    "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -f lavfi -i sine=frequency=440:sample_rate=48000:duration=2 \
      -map 0:v -map 1:a -c:v copy -c:a aac -b:a 64k -flags:a +bitexact \
      -output_ts_offset "${start#*:}" -f mpegts "clock-${start%%:*}.ts"
  done
  # A left crop below FFmpeg's alignment, and no VUI (chroma siting inferred, reported unspecified).
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0:v -c copy -bsf:v h264_metadata=crop_left=8 h264-bt709-crop-left.mp4
  # A bottom crop, so a hardware surface is taller than the picture.
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0:v -c copy -bsf:v h264_metadata=crop_bottom=6 h264-bt709-crop-bottom.mp4
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0:v -c copy .whole.mp4
  python3 "$here/container-crop.py" .whole.mp4 h264-clap.mp4 8 16 10 20
  "${FFMPEG[@]}" -i h264-clap.mp4 -map 0:v -c copy h264-pixel-crop.mkv
  "${FFMPEG[@]}" -display_rotation:v 90 -i h264-bt709-crop-left.mp4 -map 0:v -c copy -aspect 5:3 .whole.mp4
  python3 "$here/container-crop.py" .whole.mp4 h264-clap-turned.mp4 8 16 10 20
  rm -f .whole.mp4
  # Unspecified colour a copy must not assume is BT.709 (`colr` renamed `free`).
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0:v -c copy \
    -bsf:v h264_metadata=colour_primaries=2:transfer_characteristics=2:matrix_coefficients=2 .range-only.mp4
  python3 - <<'PATCH'
data = bytearray(open(".range-only.mp4", "rb").read())
box = data.find(b"colr")
assert box > 0 and data.find(b"colr", box + 1) == -1
data[box : box + 4] = b"free"
open("h264-bt709-range-only.mp4", "wb").write(data)
PATCH
  rm -f .range-only.mp4
  # Audio that outlasts the video.
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -f lavfi -i sine=frequency=440:sample_rate=48000:duration=2.5 \
    -map 0:v -map 1:a -c:v copy -c:a aac -ac 2 -b:a 96k -flags:a +bitexact h264-bt709-audio-longer.mp4
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 \
    -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=0.6" -map 0:v -map 1:a -t 0.5 \
    -c:v copy -c:a adpcm_ima_qt -fflags +bitexact -flags:a +bitexact video-ima4.mov
  "${FFMPEG[@]}" -itsoffset 0.5 -i h264-bt709-copy.mp4 \
    -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=2.5" -map 0:v -map 1:a \
    -c:v copy -c:a aac -b:a 32k -fflags +bitexact -flags:a +bitexact late-video.mp4
  # The same pictures at another level, then two sample descriptions (`two-stsd.py`).
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0:v -c copy -bsf:v h264_metadata=level=4.1 h264-bt709-level.mp4
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0:v -c copy .first.mp4
  python3 "$here/two-stsd.py" .first.mp4 h264-bt709-level.mp4 h264-bt709-two-stsd.mp4
  python3 "$here/two-edits.py" .first.mp4 h264-two-edits.mp4 2048:500 17920:500
  rm -f .first.mp4
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0 -c copy .whole.mp4
  python3 "$here/edits.py" .whole.mp4 h264-edit-gap.mp4 1024:700,-1:300,16384:900 1024:700,-1:300,49024:900
  python3 "$here/edits.py" .whole.mp4 h264-edit-mid-picture.mp4 9165:1000 26464:1000
  python3 "$here/edits.py" .whole.mp4 h264-edit-first-offset.mp4 0:2067 1024:2000
  python3 "$here/edits.py" .whole.mp4 h264-edits-off-grid.mp4 9165:410,20000:605 26464:410,60325:605
  rm -f .whole.mp4
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0 -c copy \
    -movflags +frag_keyframe+empty_moov+default_base_moof+negative_cts_offsets h264-fragmented-negative-offsets.mp4
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=160x96:rate=30 -frames:v 15 -an -c:v libx264 -profile:v high \
    -pix_fmt yuv420p -crf 26 -bf 0 -g 30 -x264-params threads=1:sliced-threads=0:ref=3 \
    -flags:v +bitexact -video_track_timescale 15360 .high.mp4
  "${ENCODE[@]}" -f lavfi -i testsrc=size=160x96:rate=30 -frames:v 15 -an -c:v libx264 -profile:v baseline \
    -pix_fmt yuv420p -crf 26 -g 30 -x264-params threads=1:sliced-threads=0:ref=1 \
    -flags:v +bitexact -video_track_timescale 15360 .baseline.mp4
  python3 "$here/join-mp4.py" .high.mp4 .baseline.mp4 h264-joined-profiles.mp4
  rm -f .high.mp4 .baseline.mp4
  for size in 320x180 180x320; do
    "${ENCODE[@]}" -f lavfi -i color=red:size="$size":rate=30 -frames:v 15 -an -c:v libx264 -profile:v high \
      -pix_fmt yuv420p -crf 26 -g 30 -x264-params threads=1:sliced-threads=0 \
      -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv \
      -flags:v +bitexact -video_track_timescale 15360 ".$size.mp4"
  done
  python3 "$here/join-mp4.py" .320x180.mp4 .180x320.mp4 h264-joined-turned.mp4
  rm -f .320x180.mp4 .180x320.mp4
  "${FFMPEG[@]}" -i h264-bt709-copy.mp4 -map 0:v -c copy .no-vui.mp4
  python3 "$here/no-vui.py" .no-vui.mp4 h264-bt709-no-vui.mp4
  rm -f .no-vui.mp4
  # The LGPL SDK decodes AV1 only through a hardware session.
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=64x48:rate=30:duration=0.2 \
    -an -c:v libaom-av1 -cpu-used 8 -row-mt 0 -threads 1 -pix_fmt yuv420p \
    -flags:v +bitexact av1.mp4
  # Large enough for a hardware encoder, so an unmodified clip reaches it as decoded planes.
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=256x144:rate=30:duration=0.5 \
    -an -c:v libx264 -profile:v high -pix_fmt yuv420p \
    -x264-params threads=1:sliced-threads=0 \
    -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv \
    h264-bt709-transcode.mp4
  "${FFMPEG[@]}" -i h264-bt709-transcode.mp4 -map 0:v -c copy \
    -bsf:v h264_metadata=colour_primaries=6:transfer_characteristics=6:matrix_coefficients=6 \
    h264-bt709-transcode-vui-bt601.mp4
  "${FFMPEG[@]}" -itsoffset 1 -i h264-bt709-transcode.mp4 \
    -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=1.5" -map 0:v -map 1:a \
    -c:v copy -c:a aac -b:a 32k -fflags +bitexact -flags:a +bitexact late-video-transcode.mp4
  # Size and crop change mid-stream with the second SPS in band. A decoder whose surface is the
  # visible size (D3D12VA) cannot hold the second.
  printf "file h264-bt709-transcode.mp4\nfile h264-bt709-crop-left.mp4\n" > .res-change.txt
  "${FFMPEG[@]}" -f concat -safe 0 -i .res-change.txt -map 0:v -c copy -f mpegts h264-bt709-res-change.ts
  rm -f .res-change.txt
  stripes="geq=lum='40+12*N+60*mod(X+Y,16)/16':cb='96+X':cr='160-Y'"
  for size in 16x16 32x32 48x48 48x64 64x64; do
    "${ENCODE[@]}" -f lavfi -i "nullsrc=s=$size:r=30,format=yuv420p,$stripes" -frames:v 12 -an \
      -c:v libx264 -preset medium -g 5 -bf 2 -x264-params threads=1:sliced-threads=0 \
      -fflags +bitexact -flags:v +bitexact "h264-$size.mp4"
  done
  for size in 16x16 32x32; do
    "${ENCODE[@]}" -f lavfi -i "nullsrc=s=$size:r=30,format=yuv420p,$stripes" -frames:v 12 -an \
      -c:v libx265 -g 5 -bf 2 -tag:v hvc1 \
      -x265-params log-level=none:pools=none:frame-threads=1:ctu=16:min-cu-size=8 \
      -fflags +bitexact -flags:v +bitexact "hevc-$size.mp4"
  done
  for size in 128x96 40x32; do
    "${ENCODE[@]}" -f lavfi -i "nullsrc=s=$size:r=30,format=yuv420p,$stripes" -frames:v 15 -an \
      -c:v libx264 -g 15 -bf 2 -x264-params threads=1:sliced-threads=0 \
      -fflags +bitexact -flags:v +bitexact ".shrinks-$size.mp4"
  done
  printf "file .shrinks-128x96.mp4\nfile .shrinks-40x32.mp4\n" > .shrinks.txt
  "${FFMPEG[@]}" -f concat -safe 0 -i .shrinks.txt -map 0:v -c copy h264-shrinks-to-40x32.ts
  rm -f .shrinks.txt .shrinks-128x96.mp4 .shrinks-40x32.mp4
  # A height no codec block size divides, so every decoder surface is padded.
  for spec in h264-padded:libx264:yuv420p hevc-padded:libx265:yuv420p hevc-main10-padded:libx265:yuv420p10le \
    av1-padded:libaom-av1:yuv420p av1-10bit-padded:libaom-av1:yuv420p10le; do
    IFS=: read -r name codec format <<<"$spec"
    case "$codec" in
      libx264) options=(-profile:v high -x264-params threads=1:sliced-threads=0) ;;
      libx265) options=(-x265-params log-level=0:pools=1:frame-threads=1) ;;
      libaom-av1) options=(-cpu-used 8 -row-mt 0 -threads 1) ;;
    esac
    "${ENCODE[@]}" -f lavfi -i testsrc2=size=320x180:rate=30:duration=0.5 \
      -an -c:v "$codec" "${options[@]}" -pix_fmt "$format" \
      -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv \
      -flags:v +bitexact "$name.mp4"
  done
  for spec in h264:libx264:yuv420p hevc:libx265:yuv420p10le; do
    IFS=: read -r name codec format <<<"$spec"
    case "$codec" in
      libx264) options=(-profile:v high -x264-params threads=1:sliced-threads=0:repeat-headers=1) ;;
      libx265) options=(-tag:v hvc1 -x265-params log-level=0:pools=1:frame-threads=1:repeat-headers=1) ;;
    esac
    "${ENCODE[@]}" -f lavfi -i testsrc2=size=320x180:rate=30 -frames:v 30 \
      -vf "scale=out_color_matrix=bt709:out_range=pc,format=$format,setsar=4/3,setparams=range=pc:color_primaries=bt709:color_trc=bt709:colorspace=bt709" \
      -an -c:v "$codec" -pix_fmt "$format" -crf 20 -g 15 -bf 2 "${options[@]}" -flags:v +bitexact \
      -color_range pc -color_primaries bt709 -color_trc bt709 -colorspace bt709 "$name-full-range.mp4"
    python3 "$here/strip-sets.py" "$name-full-range.mp4" "$name-full-range-sets-in-band.mp4"
    used=(format=yuv420p,scale=out_range=pc,setsar=4/3,setparams=range=pc -color_range pc)
    case "$codec" in
      libx264) plain=(-x264-params threads=1:sliced-threads=0) located=("${plain[@]}:chromaloc=2") ;;
      libx265) plain=(-tag:v hvc1 -x265-params log-level=0:pools=1:frame-threads=1) located=("${plain[@]}:chromaloc=2") ;;
    esac
    "${ENCODE[@]}" -f lavfi -i testsrc2=size=128x96:rate=30 -frames:v 1 -an -c:v "$codec" \
      -pix_fmt yuv420p "${plain[@]}" -flags:v +bitexact .unused.mp4
    "${ENCODE[@]}" -f lavfi -i testsrc2=size=128x90:rate=30 -frames:v 15 -vf "${used[@]}" -an -c:v "$codec" \
      -pix_fmt yuv420p "${located[@]}" -flags:v +bitexact .used.mp4
    python3 "$here/two-sps.py" .unused.mp4 .used.mp4 "$name-two-sps.mp4"
    rm -f .unused.mp4 .used.mp4
  done
  for spec in av1-pq-untagged.mp4:libaom-av1:pq av1-bt601-full-untagged.mp4:libaom-av1:full \
    vp9-pq-vpcc.mp4:libvpx-vp9:pq vp9-bt601-full-untagged.webm:libvpx-vp9:full; do
    IFS=: read -r name codec kind <<<"$spec"
    case "$codec" in
      libaom-av1) options=(-cpu-used 8 -row-mt 0 -threads 1 -crf 30) ;;
      libvpx-vp9) options=(-threads 1 -crf 30 -b:v 0) ;;
    esac
    case "$kind" in
      pq) color=(smpte2084:bt2020:bt2020nc:tv yuv420p10le) ;;
      full) color=(smpte170m:smpte170m:smpte170m:pc yuv420p) ;;
    esac
    IFS=: read -r transfer primaries matrix range <<<"${color[0]}"
    "${ENCODE[@]}" -f lavfi -i testsrc2=size=128x96:rate=30 -frames:v 15 \
      -vf "scale=out_color_matrix=$matrix:out_range=$range,format=${color[1]},setparams=range=$range:color_primaries=$primaries:color_trc=$transfer:colorspace=$matrix" \
      -an -c:v "$codec" -pix_fmt "${color[1]}" "${options[@]}" -fflags +bitexact -flags:v +bitexact \
      -color_range "$range" -color_primaries "$primaries" -color_trc "$transfer" -colorspace "$matrix" ".$name"
    python3 "$here/untag.py" ".$name" "$name"
    rm -f ".$name"
  done
  # Phone-style HEVC Main 10 HLG.
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=320x180:rate=30 -frames:v 12 \
    -an -c:v libx265 -x265-params log-level=0:pools=1:frame-threads=1 -pix_fmt yuv420p10le \
    -color_primaries bt2020 -color_trc arib-std-b67 -colorspace bt2020nc -color_range tv \
    -movflags +write_colr -flags:v +bitexact hevc-main10-hlg.mp4
  # A width below every decoder's stride alignment, so rows are always padded.
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=336x180:rate=30:duration=0.5 \
    -an -c:v libx264 -profile:v high -x264-params threads=1:sliced-threads=0 -pix_fmt yuv420p \
    -colorspace bt709 -color_primaries bt709 -color_trc bt709 -color_range tv \
    -flags:v +bitexact h264-row-padded.mp4
  # Lossless 10-bit PQ and HLG, so decode and tone map are checked from exact codes.
  for transfer in smpte2084:pq arib-std-b67:hlg; do
    "${ENCODE[@]}" -f lavfi -i "color=black:size=64x48:rate=30:duration=0.2,format=yuv420p10le,geq=\
lum='if(lt(Y,32),64+876*X/63,if(lt(X,16),300,if(lt(X,32),500,if(lt(X,48),650,800))))':\
cb='if(lt(Y,16),512,if(lt(X,8),420,if(lt(X,16),600,if(lt(X,24),460,560))))':\
cr='if(lt(Y,16),512,if(lt(X,8),620,if(lt(X,16),430,if(lt(X,24),560,480))))'" \
      -an -c:v libx264 -qp 0 -pix_fmt yuv420p10le -x264-params threads=1:sliced-threads=0 \
      -color_primaries bt2020 -color_trc "${transfer%%:*}" -colorspace bt2020nc -color_range tv \
      -movflags +write_colr "hdr-${transfer##*:}.mp4"
  done
  # PQ with its colour description removed, so only the project declaration says it is PQ.
  "${FFMPEG[@]}" -i hdr-pq.mp4 -map 0:v -c copy \
    -bsf:v h264_metadata=colour_primaries=2:transfer_characteristics=2:matrix_coefficients=2 \
    .untagged.mp4
  python3 - <<'PATCH'
data = bytearray(open(".untagged.mp4", "rb").read())
box = data.find(b"colr")
assert box > 0 and data.find(b"colr", box + 1) == -1
data[box : box + 4] = b"free"
open("hdr-pq-untagged.mp4", "wb").write(data)
PATCH
  rm -f .untagged.mp4
  # Signalled top-left chroma siting in H.264 and HEVC, and colocated in AV1.
  "${FFMPEG[@]}" -i hdr-pq.mp4 -map 0:v -c copy -bsf:v h264_metadata=chroma_sample_loc_type=2 hdr-pq-topleft.mp4
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=64x48:rate=30:duration=0.2 \
    -an -c:v libx265 -pix_fmt yuv420p -x265-params log-level=0:pools=1:frame-threads=1:chromaloc=2 \
    -flags:v +bitexact hevc-topleft.mp4
  "${FFMPEG[@]}" -i av1.mp4 -map 0:v -c copy -bsf:v av1_metadata=chroma_sample_position=colocated av1-colocated.mp4
  # `hvc1` (parameter sets in `hvcC` only), as Apple devices write; FFmpeg defaults to `hev1`.
  "${FFMPEG[@]}" -i hevc-topleft.mp4 -map 0:v -c copy -tag:v hvc1 hevc-hvc1.mp4
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=320x180:rate=30:duration=2 \
    -an -c:v libx265 -pix_fmt yuv420p \
    -x265-params log-level=0:pools=1:frame-threads=1:keyint=15:min-keyint=15:open-gop=1:bframes=3:scenecut=0 \
    -tag:v hvc1 -flags:v +bitexact hevc-open-gop.mp4
  "${FFMPEG[@]}" -i hevc-open-gop.mp4 -map 0:v -c copy hevc-open-gop.ts
  "${FFMPEG[@]}" -ss 0.3 -i hevc-open-gop.mp4 -map 0:v -c copy hevc-open-gop-trimmed.mp4
  nal_trace() {
    "$FFMPEG_ENCODERS" -hide_banner -loglevel trace -i "$1" -map 0:v -c copy -bsf:v trace_headers \
      -f null - 2>&1
  }
  nal_types() { nal_trace "$1" | sed -nE 's/^\[trace_headers @ [^]]*\] nal_unit_type: ([0-9]+)\(.*/\1/p'; }
  cra_with_rasl="$(nal_types hevc-open-gop.mp4 |
    awk '$1 < 32 { if (previous == 21 && ($1 == 8 || $1 == 9)) count++; previous = $1 }
      END { print count + 0 }')"
  if ((cra_with_rasl < 2)); then
    echo "error: hevc-open-gop.mp4 has $cra_with_rasl CRA pictures followed by RASL pictures" >&2
    exit 1
  fi
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=320x180:rate=30:duration=2 \
    -an -c:v libx264 -profile:v high -pix_fmt yuv420p -bf 3 \
    -x264-params threads=1:sliced-threads=0:open-gop=1:keyint=15:min-keyint=15:scenecut=0 \
    -flags:v +bitexact h264-open-gop.mp4
  idr="$(nal_types h264-open-gop.mp4 | grep -cx 5)"
  recovery_points="$(nal_trace h264-open-gop.mp4 | grep -c '\] [0-9]* *recovery_frame_cnt ')"
  if ((idr != 1 || recovery_points < 2)); then
    echo "error: h264-open-gop.mp4 has $idr IDR pictures and $recovery_points recovery points" >&2
    exit 1
  fi
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=128x96:rate=30:duration=2 \
    -an -c:v libx264 -profile:v high -pix_fmt yuv420p -g 60 -bf 8 \
    -x264-params threads=1:sliced-threads=0:keyint=60:min-keyint=60:scenecut=0:b-adapt=0:b-pyramid=none \
    -flags:v +bitexact h264-long-b-runs.mp4
  "${ENCODE[@]}" -f lavfi -i "testsrc2=size=480x270:rate=1:duration=1,\
scale=3840:2160:flags=neighbor,loop=loop=-1:size=1,fps=30,trim=duration=10,\
drawbox=x='mod(t*600\,3600)':y=1000:w=240:h=160:color=white:t=fill" \
    -an -c:v libx264 -profile:v high -pix_fmt yuv420p -g 150 -keyint_min 150 -sc_threshold 0 \
    -bf 2 -crf 32 -x264-params threads=1:sliced-threads=0 -flags:v +bitexact h264-4k-long-gop.mp4
  "${ENCODE[@]}" -f lavfi -i testsrc2=size=64x48:rate=30:duration=10 \
    -f lavfi -i sine=frequency=440:sample_rate=8000:duration=10 \
    -c:v libx264 -profile:v high -pix_fmt yuv420p -crf 26 -g 30 -bf 0 \
    -x264-params threads=1:sliced-threads=0 -flags:v +bitexact -c:a pcm_s16le \
    -movflags +faststart h264-pcm-index-first.mov
  "${ENCODE[@]}" -i h264-pcm-index-first.mov -c copy -fflags +bitexact h264-pcm-index-first.mkv
  head -c 110970 h264-pcm-index-first.mov >h264-cut-inside-a-picture.mov
  head -c 112479 h264-pcm-index-first.mov >h264-cut-between-pictures.mov
  head -c 109916 h264-pcm-index-first.mkv >h264-cut-inside-a-picture.mkv
  # Frame times that various time bases round or hold exactly; luma encodes the frame index.
  ROUND=(-an -c:v libx264 -profile:v high -pix_fmt yuv420p -qp 4 -bf 0 -g 30
    -x264-params threads=1:sliced-threads=0 -fflags +bitexact -flags:v +bitexact)
  index() { echo "nullsrc=s=64x48:r=$1,format=yuv420p,geq=lum='16+$2*N':cb=128:cr=128"; }
  "${ENCODE[@]}" -f lavfi -i "$(index 30000/1001 3)" -frames:v 60 "${ROUND[@]}" frame-rounding-2997.mkv
  "${FFMPEG[@]}" -i frame-rounding-2997.mkv -c copy frame-rounding-2997-remux.mp4
  "${FFMPEG[@]}" -i frame-rounding-2997.mkv -c copy -output_ts_offset 0.5 -fflags +bitexact \
    frame-rounding-late.mkv
  for scale in 600 100; do
    "${ENCODE[@]}" -f lavfi -i "$(index 30000/1001 3)" -frames:v 60 "${ROUND[@]}" \
      -video_track_timescale "$scale" "frame-rounding-2997-$scale.mp4"
  done
  "${ENCODE[@]}" -f lavfi -i "$(index 30 3)" -frames:v 60 "${ROUND[@]}" -video_track_timescale 600 \
    frame-rounding-30-600.mp4
  mixed="settb=1/90000,setpts='if(lt(N,20),N*1500,if(lt(N,40),30000+(N-20)*3000,90000+(N-40)*1500))'"
  "${ENCODE[@]}" -f lavfi -i "$(index 60 3)" -frames:v 60 -vf "$mixed" -vsync passthrough \
    -enc_time_base 1/90000 "${ROUND[@]}" -video_track_timescale 90000 frame-rounding-vfr-90000.mp4
  "${ENCODE[@]}" -f lavfi -i "$(index 60 3)" -frames:v 60 -vf "$mixed" -vsync passthrough \
    -enc_time_base 1/90000 "${ROUND[@]}" frame-rounding-vfr-ms.mkv
  "${ENCODE[@]}" -f lavfi -i "$(index 30000/1001 2)" -frames:v 96 \
    -vf "settb=1/90000,setpts='if(lt(N,64),N*3003,90*round(N*1001/30))'" -vsync passthrough \
    -enc_time_base 1/90000 "${ROUND[@]}" -video_track_timescale 90000 frame-rounding-joined.mp4
  "${ENCODE[@]}" -f lavfi -i "$(index 30 3)" -frames:v 64 "${ROUND[@]}" -g 32 -keyint_min 32 \
    -sc_threshold 0 frame-rounding-30-gop32.mkv
  "${ENCODE[@]}" -f lavfi -i "$(index 30 14)" -frames:v 15 "${ROUND[@]}" -bf 3 -b_strategy 0 \
    h264-b-frames.avi
  # 23.976 fps rounded by Matroska, MP4 and MPEG-TS time bases, and 60 fps VP9 in WebM.
  "${ENCODE[@]}" -f lavfi -i "$(index 24000/1001 3)" -frames:v 60 "${ROUND[@]}" \
    frame-rounding-23976.mkv
  "${FFMPEG[@]}" -i frame-rounding-23976.mkv -c copy frame-rounding-23976-remux.mp4
  "${ENCODE[@]}" -f lavfi -i "$(index 24000/1001 3)" -frames:v 60 "${ROUND[@]}" -muxdelay 0 \
    -muxpreload 0 -f mpegts frame-rounding-23976.ts
  "${ENCODE[@]}" -f lavfi -i "$(index 60 3)" -frames:v 60 -an -c:v libvpx-vp9 -lossless 1 \
    -pix_fmt yuv420p -g 30 -auto-alt-ref 0 -lag-in-frames 0 -threads 1 -fflags +bitexact \
    -flags:v +bitexact frame-rounding-60.webm
  "${ENCODE[@]}" -f lavfi -i "$(index 30 3)" -frames:v 37 -an -c:v libvpx-vp9 -lossless 1 \
    -pix_fmt yuv420p -g 30 -auto-alt-ref 0 -lag-in-frames 0 -threads 1 -fflags +bitexact \
    -flags:v +bitexact pictures.webm
  "${ENCODE[@]}" -f lavfi -i sine=frequency=440:sample_rate=48000 -af atrim=end_sample=59200 \
    -c:a libopus -b:a 32k -flags:a +bitexact -fflags +bitexact sound.mka
  "${ENCODE[@]}" -i pictures.webm -i sound.mka -map 0:v -map 1:a -c copy \
    -avoid_negative_ts disabled -fflags +bitexact sound-past-pictures.webm
  rm pictures.webm sound.mka
  # The audio seek tones as Opus in WebM (312-sample pre-skip).
  "${ENCODE[@]}" -f lavfi -i "$SEEK_TONES:s=48000" -c:a libopus -b:a 96k -fflags +bitexact \
    -flags:a +bitexact audio-seek-libopus.webm
  # 5.1 implied by channel count in Opus and Vorbis, whose bitstream order differs from FFmpeg's.
  "${ENCODE[@]}" -f lavfi -i "aevalsrc=$(tones FL FR FC LFE BL BR):c=5.1:s=48000:d=0.3" \
    -c:a libopus -mapping_family 1 -b:a 192k -fflags +bitexact -flags:a +bitexact audio-opus-5.1.webm
  "${ENCODE[@]}" -f lavfi -i "aevalsrc=$(tones FL FR FC LFE BL BR):c=5.1:s=48000:d=0.3" \
    -c:a libvorbis -q:a 3 -fflags +bitexact -flags:a +bitexact audio-vorbis-5.1.ogg
  "${ENCODE[@]}" -f lavfi \
    -i "aevalsrc=0.4*(2*random(0)-1)*lt(mod(t\\,0.237)\\,0.02)+0.1*sin(2*PI*330*t):s=44100:d=8" \
    -c:a libvorbis -q:a 2 -fflags +bitexact -flags:a +bitexact audio-vorbis-bursts.ogg
  # Both copied into Ogg: Opus on one page and repaginated so packets continue across pages,
  # Vorbis on small pages.
  "${FFMPEG[@]}" -i audio-opus-5.1.webm -c copy -fflags +bitexact audio-opus-5.1.ogg
  python3 "$here/ogg-continued.py" audio-opus-5.1.ogg audio-opus-5.1-continued.ogg
  "${FFMPEG[@]}" -i audio-vorbis-5.1.ogg -c copy -fflags +bitexact -oggpagesize 200 \
    audio-vorbis-5.1-pages.ogg
  python3 "$here/chain-ogg.py" audio-chained.oga audio-opus-pages.ogg audio-vorbis-bursts.ogg \
    audio-flac-pages.ogg audio-opus.ogg
  # MP3 through LAME: VBR with Xing and LAME headers after an ID3v2 tag, MPEG-2 CBR without a
  # Xing header but with an ID3v1 tag, and MPEG-2.5 CBR with an Info header.
  "${ENCODE[@]}" -f lavfi -i sine=frequency=440:sample_rate=44100:duration=0.5 -c:a libmp3lame \
    -q:a 4 -flags:a +bitexact -metadata title=Tone audio-mp3-lame.mp3
  "${ENCODE[@]}" -f lavfi -i "aevalsrc=0.2*sin(2*PI*300*t)|0.2*sin(2*PI*500*t):c=stereo:s=22050:d=0.5" \
    -c:a libmp3lame -b:a 32k -flags:a +bitexact -write_xing 0 -id3v2_version 0 -write_id3v1 1 \
    -metadata title=Tone audio-mp3-mpeg2-id3v1.mp3
  "${ENCODE[@]}" -f lavfi -i sine=frequency=440:sample_rate=8000:duration=0.5 -c:a libmp3lame \
    -b:a 16k -flags:a +bitexact -id3v2_version 0 audio-mp3-mpeg25-info.mp3
  "${ENCODE[@]}" -f lavfi -i sine=frequency=440:sample_rate=44100:duration=0.5 -c:a libmp3lame \
    -b:a 64k -flags:a +bitexact -write_xing 0 -id3v2_version 0 .mono.mp3
  "${FFMPEG[@]}" -i .mono.mp3 -c copy .mono.mp4
  python3 "$here/stereo-entry.py" .mono.mp4 audio-mp3-mono-stereo-entry.mp4
  rm -f .mono.mp3 .mono.mp4

  part() {
    local target="$1" source="$2" format="$3"
    shift 3
    "${ENCODE[@]}" -f lavfi -i "$source" -vf "format=$format" -an "$@" -fflags +bitexact \
      -flags:v +bitexact -video_track_timescale 15360 "$target"
  }
  HIGH=(-c:v libx264 -profile:v high -crf 24 -bf 0 -threads 1
    -x264-params "cabac=1:8x8dct=1:ref=3:keyint=30:scenecut=0")
  BASELINE=(-c:v libx264 -profile:v baseline -crf 24 -threads 1
    -x264-params "keyint=30:scenecut=0:ref=1")
  HEVC=(-c:v libx265 -crf 28 -tag:v hvc1 -x265-params)
  X265="log-level=none:info=0:pools=none:frame-threads=1:bframes=0:keyint=30:min-keyint=30"
  X265+=":scenecut=0:open-gop=0"
  part h264-two-parts-first.mp4 testsrc2=size=320x192:rate=30:duration=1 yuv420p "${HIGH[@]}"
  part h264-two-parts-second.mp4 testsrc=size=320x192:rate=30:duration=1 yuv420p "${BASELINE[@]}"
  part hevc-two-parts-first.mp4 testsrc2=size=320x192:rate=30:duration=1 yuv420p "${HEVC[@]}" \
    "$X265:ctu=32:sao=1:ref=3"
  part hevc-two-parts-second.mp4 testsrc=size=320x192:rate=30:duration=1 yuv420p "${HEVC[@]}" \
    "$X265:ctu=16:min-cu-size=8:sao=0:ref=1:amp=0:strong-intra-smoothing=0:tskip=1:signhide=0:weightp=0"
  for codec in h264 hevc; do
    python3 "$here/join-mp4.py" "$codec-two-parts-first.mp4" "$codec-two-parts-second.mp4" \
      "$codec-two-parts.mp4"
  done
  printf "file '%s'\n" h264-two-parts-first.mp4 h264-two-parts-second.mp4 >.two-parts.txt
  "${FFMPEG[@]}" -f concat -i .two-parts.txt -c copy -fflags +bitexact -video_track_timescale 15360 \
    h264-two-parts-in-band.mp4
  "${FFMPEG[@]}" -i hevc-two-parts-first.mp4 -c copy -f mpegts .first.ts
  "${FFMPEG[@]}" -i hevc-two-parts-second.mp4 -c copy -bsf:v hevc_metadata=crop_left=8 -f mpegts .second.ts
  printf "file '%s'\n" .first.ts .second.ts >.two-parts.txt
  "${FFMPEG[@]}" -f concat -safe 0 -i .two-parts.txt -c copy -tag:v hev1 -fflags +bitexact \
    -video_track_timescale 15360 hevc-two-parts-crop-in-band.mp4
  "${FFMPEG[@]}" -i h264-two-parts-first.mp4 -c copy -f mpegts .first.ts
  "${FFMPEG[@]}" -i h264-two-parts-second.mp4 -c copy -bsf:v h264_metadata=crop_left=8 -f mpegts .second.ts
  "${FFMPEG[@]}" -f concat -safe 0 -i .two-parts.txt -c copy -fflags +bitexact \
    -video_track_timescale 15360 h264-two-parts-crop-in-band.mp4
  part .ten-bit.mp4 testsrc=size=320x192:rate=30:duration=1 yuv420p10le -c:v libx264 \
    -profile:v high10 -crf 24 -bf 0 -threads 1 -x264-params "keyint=30:scenecut=0:ref=1"
  python3 "$here/join-mp4.py" h264-two-parts-first.mp4 .ten-bit.mp4 h264-two-parts-ten-bit.mp4
  part .tiny-first.mp4 testsrc2=size=64x48:rate=30:duration=3.32 yuv420p "${HIGH[@]}"
  part .tiny-second.mp4 testsrc=size=64x48:rate=30:duration=3.32 yuv420p "${BASELINE[@]}"
  python3 "$here/join-mp4.py" .tiny-first.mp4 .tiny-second.mp4 h264-two-parts-tiny.mp4
  rm -f .two-parts.txt .first.ts .second.ts .ten-bit.mp4 .tiny-first.mp4 .tiny-second.mp4

  BANDS=(-f rawvideo -pix_fmt rgba -s 256x144 -r 30 -i -)
  BT709=setparams=colorspace=bt709:color_primaries=bt709:color_trc=bt709
  BT601=setparams=colorspace=smpte170m:color_primaries=smpte170m:color_trc=smpte170m
  HLG=(-colorspace bt2020nc -color_primaries bt2020 -color_trc arib-std-b67 -color_range tv)
  X264=(-an -c:v libx264 -crf 2 -g 6 -bf 0 -x264-params threads=1:sliced-threads=0)
  X265=(-an -c:v libx265 -x265-params log-level=0:pools=1:frame-threads=1:keyint=6:bframes=0:crf=2 -tag:v hvc1)
  MP4_OUT=(-movflags +write_colr -flags:v +bitexact)
  python3 "$here/bars.py" bands | "${ENCODE[@]}" "${BANDS[@]}" \
    -vf "scale=out_color_matrix=smpte170m:out_range=tv,format=yuv420p,$BT601" \
    "${X264[@]}" "${MP4_OUT[@]}" h264-bars-bt601.mp4
  python3 "$here/bars.py" bands | "${ENCODE[@]}" "${BANDS[@]}" \
    -vf "scale=out_color_matrix=smpte170m:out_range=tv,format=yuv420p,$BT601" \
    "${X265[@]}" "${MP4_OUT[@]}" hevc-bars-bt601.mp4
  python3 "$here/bars.py" bands | "${ENCODE[@]}" "${BANDS[@]}" \
    -vf "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,setsar=2/1,$BT709" \
    "${X264[@]}" "${MP4_OUT[@]}" h264-bars-sar.mp4
  python3 "$here/bars.py" bands | "${ENCODE[@]}" "${BANDS[@]}" \
    -vf "scale=out_color_matrix=smpte170m:out_range=pc,format=yuva420p,setsar=2/1,$BT601" \
    -an -c:v libvpx-vp9 -lossless 1 -g 6 -threads 1 -auto-alt-ref 0 \
    -fflags +bitexact -flags:v +bitexact vp9-alpha-bars-bt601-full.webm
  HLG_BANDS=(-f rawvideo -pix_fmt yuv420p10le -s 256x144 -r 30 "${HLG[@]}" -i -)
  python3 "$here/bars.py" hlg-bands | "${ENCODE[@]}" "${HLG_BANDS[@]}" -pix_fmt yuv420p10le \
    "${X264[@]}" "${HLG[@]}" "${MP4_OUT[@]}" h264-bars-hlg.mp4
  python3 "$here/bars.py" hlg-bands | "${ENCODE[@]}" "${HLG_BANDS[@]}" -pix_fmt yuv420p10le \
    "${X265[@]}" "${HLG[@]}" "${MP4_OUT[@]}" hevc-bars-hlg.mp4
  for rate in 30:30 24000/1001:2398; do
    python3 "$here/bars.py" count | "${ENCODE[@]}" -f rawvideo -pix_fmt rgba -s 160x96 \
      -r "${rate%%:*}" -i - -vf "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,$BT709" \
      -an -c:v libx264 -crf 12 -g 10 -bf 2 -x264-params threads=1:sliced-threads=0 \
      "${MP4_OUT[@]}" "h264-frame-count-${rate##*:}.mp4"
  done
  python3 "$here/bars.py" count-square | "${ENCODE[@]}" -f rawvideo -pix_fmt rgba -s 160x96 -r 30 \
    -i - -vf "scale=out_color_matrix=bt709:out_range=tv,format=yuva444p10le,$BT709" \
    -an -c:v prores_ks -profile:v 4 -alpha_bits 16 \
    "${MP4_OUT[@]}" prores4444-frame-count.mov
fi
