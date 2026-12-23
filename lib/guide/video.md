# video: trim, join, reshape, caption, clean and generate clips

`joedit video <command>`. For a film of several shots, `film` or a movie file does the joining, layers and sound, and can be changed later (`joedit guide movie`).
```
info <in>                                   → duration, width, height, fps, hasAudio, rate (exact, "30000/1001"), avgFps, vfr, hdr, codec, pixFmt, audioCodec
trim <in> <out> --start S --end S           frame-exact, and fast at any point of a long file
resize <in> <out> [--width N] [--height N]
crop <in> <out> --x N --y N --width N --height N
flip <in> <out> --direction horizontal|vertical
rotate <in> <out> --degrees 90|180|270
speed <in> <out> --factor 0.5..100          2 = twice as fast (sound too); the frame rate stays the clip's own
mute <in> <out>                             remove the sound
extract-audio <in> <out.mp3|.wav|.m4a>
add-audio <in> <out> --audio FILE           replaces the sound; stops at the shorter one
concat <in1> <in2> [...] <out>              one after another, at the first clip's size (other shapes get bars, never stretched)
fade <in> <out> [--in S] [--out S] [--color black|white]   picture and sound together
reverse <in> <out>                          plays backwards (any length)
stabilize <in> <out> [--strength 0..1] [--zoom 0.05]   calms shaky handheld video
overlay <in> <picture|video> <out> [--x 0..1] [--y 0..1] [--width 0..1] [--at S] [--duration S] [--opacity 0..1] [--fade S]
                                            a logo, watermark, sticker or second video on top; x/y = its center;
                                            a layer the video's size (a graphics lower third) covers the frame; --width 0 = its own size
frame <in> <out.png|.jpg> --time S          one still picture; the duration (or past the picture's end) gives the last frame
gif <in> <out.gif> [--fps 10] [--width 480]
text <in> <out> --text "words" [--x N] [--y N] [--at S] [--duration S] [--fade S] [--size 32] [--color white] [--font Inter] [--weight 700] [--stroke black] [--stroke-width N]
     [--shadow N] [--box "#000000AA"] [--align left|center|right] [--max-width N]   whole video, or only a while
convert <in> <out>                          copies the picture when the new container takes it as it is
grade <in> <out> --look cinematic|teal-orange|noir|vintage|warm|cool|bleach|vivid|film-print|film-night|film-portrait|film-slide|film-silver|film-faded|look.cube [--strength 0..1]
effects <in> <out> [--grain 0..1] [--vignette 0..1] [--letterbox 2.39] [--glow 0..1] [--chromatic PX] [--sharpen 0..1]
captions <in> <out> [--transcript words.json] [--style karaoke|pop|bold|minimal] [--position bottom|center|top] [--animation none|fade|pop]
         [--font "Bebas Neue"] [--size N] [--color white] [--highlight "#FFD166"] [--box "rgba(0,0,0,0.6)"|none] [--uppercase]
         [--max-chars N] [--max-lines 2] [--margin 0.12] [--speakers] [--brand brand.json] [--model base]   (--model: the whisper model that listens)
remove-silence <in> <out> [--min 0.6] [--db -35] [--pad 0.1] [--transcript words.json] [--transcript-out cut.json] [--model base]   automatic jump cuts: removes every pause longer than --min
remove-fillers <in> <out> [--transcript words.json] [--transcript-out cut.json] [--words um,uh,...] [--repeats true|false] [--model base]   cuts um, uh and stutters
blur-faces <in> <out> [--every 0.2] [--strength 1] [--pad 0.3] [--min 0.6]   follows and blurs every face
reframe <in> <out> --aspect 9:16|1:1|4:5|16:9 [--x 0..1] [--y 0..1] [--width 1080]   crop to a new shape; --x 0 = keep left, 1 = keep right
reframe <in> <out> --aspect 9:16 --follow [--smooth 2] [--every 0.5] [--width 1080]   the crop follows the main subject as it moves
pip <main> <small> <out> [--corner bottom-right] [--size 0.3]   picture-in-picture (sound from main)
interpolate <in> <out> [--fps 60] [--method auto|ai|motion]   invents in-between frames: smoother motion, or slow motion with `speed`
upscale <in> <out> [--scale 2|3|4] [--width 1920] [--style photo|art|fast]   bigger, with AI-restored detail
generate <out.mp4> --prompt "..." [--image first.png] [--end-image last.png] [--seconds 5] [--width 1280] [--height 720] [--seed N] [--model auto|wan-14b|wan-5b] [--sound] [--draft]
         [--upscale sharp|photo|art|fast|none] [--memory auto|full|gpu|offload|small]    AI video clip, from words or from a still
talk <photo> <voice.wav> <out.mp4> --consent "who is shown, and that they agreed" [--emotion neutral|happy|sad|angry|surprise|fear|disgust|contempt] [--motion 1] [--seed N]
                                            a photo that speaks the recording
```
- Every video a command writes plays everywhere (QuickTime, Safari, phones, TVs, browsers): 8-bit 4:2:0 H.264 (x264 `faster` at CRF 17: as sharp as the usual `medium` at CRF 18, in about 60% of the time) with the index at the front for the web (VP9 + Opus in `.webm`), even width and height (an odd size loses its last row or column), the exact frame rate of the input (24000/1001 stays exact). iPhone HDR (HLG or PQ, `info` says `hdr: true`) is tone-mapped to normal colors instead of coming out gray and washed out. Phone footage whose frame rate changes (`vfr: true`) is made steady at the rate the phone states (30 or 60) by every edit, even `convert`, and keeps its length and lip sync (`upscale` and `interpolate` use the standard rate nearest its average). A `.webm` is tagged BT.709 like the `.mp4`. `speed` keeps sharp sounds (claps, consonants) in sync with the picture in slow motion too.
- `captions` makes its own transcript (`install whisper`) when none is given. A transcript is any JSON with `{"words": [{"word", "start", "end"}]}`, so you can fix spellings in it, or write one by hand, before burning it in. Styles: `karaoke` lights each word as it is spoken, `pop` puts the spoken word on a colored tag, `bold` is big outlined capitals, `minimal` is plain subtitles on a dark box. `--speakers` gives each speaker their own color; use a transcript from `listen speakers` (its words carry a `speaker`). The look flags work as in `graphics captions`. A transcript made for another (or an uncut, or a trimmed) version of the file is refused: `listen transcribe` writes the file's `duration` into it and a different length is noticed (a hand-written transcript without `duration` is only refused when its words run past the end). To keep a transcript you fixed (spellings, speakers) through the cuts, give `remove-fillers` / `remove-silence` `--transcript-out cut.json`: it is saved for the cut file, the cut words taken out and the rest moved to their new times; else transcribe the result again. No speech (music only) is an error, not an invented word on screen.
- `remove-fillers` and `remove-silence` together make a talk tight in two commands. Cuts land on frame boundaries and the sound is cut at exactly the same moments with a 5 ms fade, so picture and sound stay in sync through hundreds of cuts (lip sync holds). `after` is the real length of the result. `remove-fillers` starts and ends each cut at the quietest moment around the word, so the next word is not clipped.
- `overlay` takes a see-through PNG as it is, so a `picture cutout`, a `graphics lower-third` still (always see-through) or a logo all sit cleanly on the video. A video on top is silent; the main video's sound is kept.
- `concat` keeps the sound even when some clips have none (they get silence).
- `blur-faces` (`install faces`) is for privacy: bystanders, kids, people who did not agree to be shown. Faces are followed between checks (one blur that moves with the face), a weak detection (score under 0.85) counts only when it is seen in three checks in a row (an arm, a shoulder or a big title letter can look like a face for a moment), blurs fade in and out over 3 frames instead of popping, and the blur is strong (the face is shrunk 8 times, 16 at `--strength 2`). About 4x faster than real time for 1080p on a laptop (30 s in about 8 s).
- `reframe --follow` (`install objects`, a small model: about 0.1 s a look and under 1 GB of memory) finds the subject every `--every` seconds and glides the crop along its path like a camera operator; `--smooth` is seconds of smoothing (bigger = calmer; a one-look mistake is dropped first). The subject is the biggest person (aimed at the upper body, and it stays with the same person), else the biggest thing; a find the model is less sure of (a ball, a product) is followed when it is near where the subject was. Where nothing is seen, the crop holds its place (before the subject first shows up: where it shows up; the middle when it never does). The result includes the crop `path` and `found` (how many looks saw the subject). Where the subject is found is cached per clip (`.joedit-cache/follow/` next to it), so a second reframe of the same clip, or of part of it, takes a moment, and a longer range only looks at the times not seen yet. A 16 s 1080p clip takes about 3 seconds on a laptop, 30 s about 10. For another thing, use `look track` and steer the crop yourself. `--width 1080` sizes the result (a 9:16 crop of 1080p is 606x1080; `--width 1080` makes 1080x1920).
- `stabilize` uses ffmpeg's deshake: good for walking and handheld wobble, not a full gimbal.
- **`generate` from a still** (`install videogen --extra 14b`, on Apple Silicon or an NVIDIA GPU with 8 GB or more) is the way to a chosen frame, a steady look and the same person twice: approve the picture, then `--image` animates it. The 14B model stays true to the still. `--end-image` gives it a last
  picture too, to arrive at. The prompt says only what changes, and what stays still: `joedit guide prompts`.
- **From words alone** the 5B model makes the clip (`install videogen` alone brings it). It is quicker and its colours are a little stylised. It takes a still too, but redraws it slightly: `--model auto` uses 14B for stills when it is installed.
- `--draft` is small and quick, for judging the motion or choosing a seed. `--sound` adds a sound made from the words after `Sound:` at the end of the prompt (`"... Sound: waves on rocks, distant gulls"`, by `sound generate`): the video models themselves are silent.
- Clips over 5 seconds are made in 5-second pieces, each going on from the last frame of the one before; `--prompt "a dog runs to the door | the door opens | it runs outside"` gives each piece its own direction. Short clips hold together best: 2 to 4 s on screen.
- The model draws small (`rendered`: 832x480 for 14B, 1280x704 for 5B), then the clip gets its size and, for 14B, its frames between: 16 a second become 24. `--upscale sharp`, the default, is a clean resize with light sharpening, true to skin, hair and texture; a little film grain over the film hides what softness is left. `none` keeps the drawn size.
  `photo` invents detail and takes minutes per clip; `fast` and `art` draw outlines, so they are for drawn and animated clips. Those three need `install upscaler`.
- **How long:** on a Mac with an M5 Pro and 24 GB, 5 s with 14B takes 8 to 10 minutes and its draft 2.5; with 5B 104 s and its draft 37 s. On an RTX 4060 with 8 GB: 14B 3.2 minutes for 2.5 s, 6.6 minutes for 4.8 s; 5B 107 s for 5 s. Run it with `--background` and go on with the sound. On NVIDIA `--memory` picks how the
  model is held (`auto` goes by the card; `small` is for under 10 GB).
- `talk` (`install talk`) makes a photo speak a recording, or a line from `voice speak`: mouth, eyes and head move, everything else stands still. Best is one face towards the camera with its mouth closed. It keeps the photo's framing (up to 1920 pixels on the long side) at 25 fps; `--motion` is how much the head moves (0 to 2),
  `--emotion` how they feel (left out: from the voice). It needs `--consent`, a sentence about whose face it is and that they agreed, which is saved in `<out>.consent.txt`; a made-up person is fine, and saying so is enough. About 1 to 1.5 s of work per second of speech on an M5 Pro.
- `upscale` (`install upscaler`) works on any video: `photo` for real footage (sharpest, but slow: about 2 s a frame for 360p on a laptop GPU, so minutes for a few seconds of video; run long clips with `--background`), `art` for drawn and animated, `fast` for a quick pass over drawn and animated clips (about 10x quicker; on real footage it draws ink lines round hair, cloth and cracks). Both `upscale` and AI `interpolate` say how far they are (frames done, about how long is left) on stderr every 5 seconds and in `jobs`. `interpolate` uses AI (`install interpolator`, RIFE) when it is installed: smooth 24 → 60 fps, or slow motion when followed by `speed`; `--method motion` uses ffmpeg's motion interpolation instead.

Related: `footage` (recipes for talks, podcasts, interviews), `cutting`, `social`, `prompts`, `movie`.
