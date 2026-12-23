# look: pictures, words and numbers from video

You can't watch video directly, so `look` turns it into sheets you can open and facts you can read. `joedit look <command>`:
- **`watch`** tells everything about one video in one answer: start there with any new file. `sheet` is the quickest way to know what a video holds, or whether an edit worked; `strip` zooms in on one moment, such as a cut.
- **`index`** logs a whole folder of footage, so you know the material without opening each file.
- **`film review`** does this for a finished film, using its plan: a frame pair per shot, a strip across every cut, the phone size, and sound against picture.
- **`joedit check <file>`** is a quick report on any file: black or frozen picture, long silence, too quiet or too loud, picture and sound that end apart, each with a fix command. It finds broken files; whether the film is good is for your eyes.
```
watch <video> [--output folder] [--count 12] [--every N]   everything about one video: shots, motion each second,
                                            text, objects and faces with times, a contact sheet and strips of the busiest moments
sheet <video> <out.png> [--count 12]        frames from the whole video, labelled with times
strip <video> <out.png> --start S --end S [--count 8]   close-up of one moment
scenes <video> [--threshold 0.3]            → times of shot changes (0.1 sensitive … 0.6 hard cuts only)
compare <pic1> <pic2> <out.png>             → difference 0..1, plus a picture marking differences in red
colors <picture|video> [--count 6] [--swatch out.png]   → main colors (hex) and their share of the picture
find <video|picture|folder> --query "a dog on a beach" [--top 5] [--every 1] [--sheet out.png]   search by meaning
objects <picture|video> [--what person,car] [--min 0.5] [--every 1] [--draw boxes.png]   80 kinds of things, with boxes
faces <picture|video> [--min 0.7] [--every 1] [--draw boxes.png]
read <picture|video> [--every 1] [--draw boxes.png]   the text in it (signs, slides, screens), with boxes and times
track <video> <track.json> [--what person|face|car|dog|...] [--every 0.2] [--draw track.png]   follow one thing through a video
index <folder> [--output index.json] [--every 2] [--only cuts,colors,things,faces,text,speech,sounds]   one JSON log of all the footage
```
- `watch` answers `{file, folder, duration, width, height, fps, hasAudio, sheet, sheetTimes, scenes: [{start, end}], motion: {every, values, average, still}, busiest: [{start, end, motion, strip}], text, objects, faces, colors, checkedEvery, next}`. `motion.values` is how much the picture changes each second (0 still, about 0.01 talking or a slow pan, 0.05+ fast movement; cuts do not count) and `still` lists stretches of 2 s or more where nothing moves; `busiest` has a close-up strip of each of the (up to 3) moments that move most. `text`, `objects` and `faces` have the shape of `index` (checked every `--every` seconds: 2, or at most 30 checks for long videos) and are left out, named in `notUsed`, when their model (`read`, `objects`, `faces`) is not installed. The pictures go into `--output`, or a new folder for each run in the system's temporary folder (runs older than a day are cleared). Then read the sheet and the strips.
- `sheet`, `strip` and `colors` take frames from the picture's own length, so a video whose sound goes on after the picture ends still works (a moment with no frame shows the last one, labelled "held").
- `find` (`install vision`) searches what footage shows, not what it is called: `"close-up of hands typing"`, `"crowd cheering"`, `"logo on a white background"`. Each match has the best `time` and the whole moment (`start`–`end`), ready for `video trim` or a movie scene's `from`/`to`. Scores only mean something relative to each other within one search (so one picture alone gives no useful score). Frames are cached in `.joedit-cache/`, so further searches of the same footage take seconds. In a folder, files that cannot be read are listed under `skipped` and the rest are searched.
- `read` on a video reads a frame only when it differs from the last frame read (reading takes about 2 s a frame), so slides, titles and still shots are quick.
- `objects`/`faces --draw` keep labels from covering each other. `faces` counts a face from `--min 0.7` (lower finds faces turned away, and more hands and patterns that only look like faces).
- `objects` and `track` need `install objects` (`--what face` needs `install faces`); `read` needs `install read`. `objects` knows the 80 everyday COCO kinds (person, car, dog, cup, laptop …); for anything else (a guitar pick, a logo, a character) use `find` with words, or `video reframe --follow` for the main subject.
- `track` saves `{label, width, height, every, points: [{time, x, y, width, height}]}`: the main thing's box every `--every` seconds, smoothed. Use it in a movie layer's `track` to make text or a picture follow it, or to steer your own crops and effects.
- `index` uses whichever AI models are installed and skips files that have not changed since the last run. It prints progress per file to stderr. `--only` picks parts (e.g. `--only cuts,speech` for a quick pass). Pictures and videos have the same shape: `things` is `[{label, most, moments}]` and `faces` is `{most, moments}` (`most`: how many at once; `moments` only for videos, the stretches that last more than one check). Text that is only a letter or two is left out, and speech is only transcribed where there is sound that is speech or singing, and only kept when it has more than one word, so the log does not invent words.
- `colors` gives a palette to match titles, captions and brand colors to the footage.

Related: `footage`, `listen`, `camera` and `cutting` (what to look for).
CONFIRM: new or changed `look` commands and answers (cut detection between dark cards; whether the review is also a `look` command), and whether `check` still answers `passed`.
