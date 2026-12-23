# footage: find the film in what was shot

## Know what you have
```
joedit look index rushes --output rushes.json      every file: length, cuts, colours, things, faces, text, speech, sounds
joedit look find rushes --query "hands tying a rope" --top 5 --sheet found.png
joedit listen find rushes/harbour.mp4 --query "laughter"
joedit look watch rushes/a.mp4                     one clip in detail (listen hear does the same for its sound)
```
The index uses whatever AI models are installed: `whisper` for speech, `vision` to search by meaning, `objects`, `faces`, `read`,
`sounds`. Search scores only compare results within one search, so open the picture before you trust it.

**Pull selects before you plan.** For each: file, in, out, why. Look for:
- the moment **before** and **after** the event: people are most themselves when they think it's over
- a look between two people; hands; a mistake; a laugh that starts by itself
- one wide that explains the place, and thirty seconds of its sound with nobody talking
- the line you'd repeat to somebody else

## Build it
1. **The spine first:** the talk, or the action, that would hold up alone. Cut it on paper, from the transcript.
2. **Then the pictures over it.** B-roll shows what is meant, not what is said: he says "it was hard that year"; we see the empty boat.
3. **Then breathe.** Open gaps in the talk where a picture or a place can speak. Half a second to two seconds.
4. **Then sound:** room tone under every join, so silence never drops out.

In film.json, footage shots name their file, and everything else works the same:
```json
{"id": "knot", "beat": "hook", "video": "rushes/a.mp4", "from": 12.4, "to": 14.9, "see": "Old hands tie a knot without looking"}
```

**Keep faith with the people in it.** Cutting for length is editing; joining half-sentences so that somebody says what they didn't is
not. Keep a question with its own answer, don't move a laugh onto another line, and keep names and dates as spoken.

## Interviews
- **Cut to the first good word.** Drop "so, um, basically": `video remove-fillers`, then `video remove-silence --min 0.6`. Leave the pause
  before something hard to say.
- **Hide a join** with a cutaway of 1.5 s or more, a change of size of 20% or more, or a second angle. A tiny jump looks like a mistake; a
  big one looks like a choice.
- **Let the voice start under the picture before** (`lead`) and finish over the next one (`tail`).
- **The name** comes in the first or second time we see them, 0.5 s after the cut, for 3 to 4 s, opposite the way they look.
- Room to look into: put the person on one third, facing the other two.

## Make different cameras match
Stabilize first, then `reframe`, then grade. Match exposure, then white balance, then contrast, then colour, shot against shot
(`look compare`), and put the film's look on last, over all of it. Phone HDR is converted on the way in. Drop in 4 to 8% grain to tie
sources together. Slow motion wants footage shot at 50 fps or more; for anything else, `video interpolate` before `video speed`.

## Recipes
**Tighten a talk**
```
joedit video remove-fillers talk.mp4 clean.mp4
joedit video remove-silence clean.mp4 tight.mp4 --min 0.6
joedit look strip tight.mp4 cut.png --start 11.5 --end 13.5      (check a cut)
```
**A talk into a phone clip:** the two commands above on the best 40 s, then
```
joedit video reframe tight.mp4 tall.mp4 --aspect 9:16 --follow --width 1080
joedit video captions tall.mp4 clip.mp4 --style bold
```
**A two-person podcast with a colour per speaker**
```
joedit listen speakers podcast.mp4 words.json --speakers 2
joedit video reframe podcast.mp4 tall.mp4 --aspect 9:16 --follow
joedit video captions tall.mp4 final.mp4 --transcript words.json --style pop --speakers
```
**A name that follows the speaker**
```
joedit look track interview.mp4 ada.json --what person --draw ada.png
```
then a shot or movie scene with `{"video": "interview.mp4", "layers": [{"text": "Ada Lovelace", "style": {"size": 56, "box": "#000000AA"}, "track": "ada.json", "duration": 4, "fadeIn": 0.3, "fadeOut": 0.3}]}`

**Speech recorded in a noisy place**
```
joedit voice stems street-interview.mp4 parts --only vocals
joedit sound denoise parts/vocals.wav clean.wav
joedit sound fx clean.wav voice.wav --voice podcast
joedit video add-audio street-interview.mp4 fixed.mp4 --audio voice.wav
```
**A branded upload with subtitles**
```
joedit video stabilize walk.mp4 steady.mp4
joedit video overlay steady.mp4 logo.png branded.mp4 --x 0.92 --y 0.08 --width 0.1 --opacity 0.85
joedit video fade branded.mp4 final.mp4 --in 0.5 --out 1
joedit listen transcribe final.mp4 final.srt                 (upload next to the video)
```
**Privacy before posting**
```
joedit video blur-faces crowd.mp4 safe.mp4
joedit look read safe.mp4 --every 2               (any names, plates or screens still readable?)
```
**A montage on the beat:** clips as scenes in a movie file with `"beatSync": "song.mp3"`, or trims cut to `listen beats`.

## Worked: 40 s from two hours of a village boat race
Spine: a 71-year-old winner, 38 s of usable talk, cut to 19. Idea: *he builds the boat for the walk home.*
| s | Picture | Sound |
|---|---|---|
| 0 to 3 | hands tie a knot without looking | rope creak; "I've lost this race forty times." |
| 3 to 11 | the start, wide; four quick closes: oar, rope, a dropped hat, foam | gun, crowd, wood; no voice |
| 11 to 20 | him in the shed, then the hull half built | "My wife times me. Not the race. The building." |
| 20 to 26 | the finish, from behind the crowd; we only see arms go up | roar, then it drops away (tail) |
| 26 to 33 | the two of them carrying the boat uphill, a long lens, 7 s uncut | gulls, breathing, "Mind the gate." |
| 33 to 40 | the shed again, a new plank clamped | plane on wood; the title |

Related: `cutting`, `sound`, `listen`, `look`, `movie`.
