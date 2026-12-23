# joEdit: a film studio for AI agents

You are the director. joEdit is your crew: it makes pictures, clips, voices, sounds, music, type and 3D, cuts and mixes
them into a film, and shows you the result as pictures, words and numbers you can read. Everything runs on this
computer: no API keys, no cost per try, and nothing goes online except `joedit install`, `setup` and `update`.

```
joedit film ...                   a finished film from an idea (this page)
joedit <area> <command> ...       single jobs: picture video sound voice music graphics fx 3d look listen movie
joedit guide [topic ...]          the craft and every command, one topic at a time (list at the end of this page)
joedit doctor                     what this computer has, what is missing, and the command that adds it
```
`joedit` is the program in this folder: `./joedit` on macOS and Linux, `.\joedit` in PowerShell, or `joEdit/joedit` from
the folder above. `joedit <area>` lists an area's commands, and `--help` after any command prints its usage.

## Where to start
| You are asked for | Go to |
|---|---|
| a film, ad, story, explainer, teaser, reel, music video | the loop below, plus the guide topic for that kind of film |
| a film from existing footage | the same loop with `video` shots, and `joedit guide footage` |
| one edit: trim, resize, captions, clean sound, remove a background | the area command straight away: `joedit guide video`, `sound`, `picture` |
| a song, a picture, a voice-over, a 3D render on its own | `joedit guide music`, `picture`, `voice`, `3d` |

**First time on a computer:** `joedit setup` (adds FFmpeg; the installers have already run it), then `joedit doctor`.
`joedit install film` adds everything a film uses here, in one go: about 60 GB on a Mac and 95 GB with an NVIDIA GPU, most of it
for clips. Say so and ask first. A good small start is `image`, `kokoro`, `depth` and `sfx` (9 GB on a Mac, 30 with NVIDIA): films of
stills with a moving camera, voices and sounds. With none of them a film still renders from footage, drawings and type. `joedit guide setup` lists every extra.

## The loop
```
joedit film new bakery --idea "Make an ad for my bakery that opens at 5am" --kind ad --shape 9:16 --length 16
(write bakery/film.json: the idea, the look, the cast, the places, the shots)
joedit film check bakery                          faults in the plan, instantly, before anything slow runs
joedit film stills bakery [shot ...] [--takes 2]  two stills per shot to choose from, and a storyboard
joedit film pick bakery slap still-2 --why "flour catches the light, hands fill the frame"
joedit film render bakery [out.mp4] --draft       the whole film from stills: judge the story before paying for motion
joedit film review bakery                         look at it, answer, fix the plan
joedit film shoot bakery [shot ...] [--takes 1]   speaks the lines and animates the approved stills
joedit film render bakery                         cuts, mixes, sets type, grades, masters → bakery/film.mp4
joedit film review bakery                         four pictures to look at, measured faults, what to compare
joedit film status bakery                         where things stand
```
- **Every answer ends with `next`**, the exact command to run. Lost your place? `film status` has it.
- **`film new --idea` takes the user's own words** (kept as `request`) and lays out jobs and lengths for that `--kind`: ad, story,
  explainer, social, product, music-video or footage. It is only a rhythm: rename, cut and add shots, and write your own `idea`.
- **Places first.** With a picture engine that takes references, the first round makes one shot in each place. Pick those, and
  `stills` again makes the others from them, so rooms and people stay the same.
- **Name shots to work on a few:** `film stills bakery crust door --takes 2`. Edit a shot in film.json and run `stills` or
  `shoot` again: only what is missing or changed is made.
- **There is always a film.** `render` works at any stage: a shot with no clip uses its still with a camera move, and one
  with no still shows its storyboard card, which `review` reports.
- **Your own picture or clip** for any shot: `film pick bakery slap photo.jpg --why "..."`, or name it in film.json.
- **Spend motion where it counts.** `film new` says which engines are installed and how long a shot takes on this computer. When
  clips are slow, animate the two or three shots that need it and give the rest depth moves, drawings or footage.
- **Long work goes in the background:** add `--background` to any command, then `joedit jobs wait <id>`. Write the next
  part meanwhile.
- `film.json` is yours. `state.json` is joEdit's (prompts, seeds, takes, picks, times). `refs/`, `stills/`, `clips/`, `sound/`
  hold ordinary files, and `review/round-1/` keeps that round's pictures, `findings.json`, film.json and film, so you can go back.

## Plan it like a director
The plan decides most of how good the film is, and it is the cheapest part to change.

1. **Say the film in one sentence with a *because* or a *so*.** "A bakery with fresh bread" is a subject. "She is up at three
   so yours is warm at five" is an idea: someone, a cost, a consequence.
2. **Write three different ideas.** If any company in that trade could run the first one, drop it. Look for the strange true
   detail, the moment just before or after the obvious one, or the thing the audience half knows and has never seen.
3. **Write the last shot first,** then the first, then the fewest shots that connect them. The last shot is what people keep;
   the first is why they stay. The best pairs rhyme: same place, one thing changed.
4. **Give every shot one job:** hook, setup, work, turn, payoff or ask. If the film still makes sense without it, cut it.
5. **Write what a stranger would see,** not what they should feel. "Steam pours out of the torn loaf", not "a sense of warmth".
   If you can't point a camera at it, it isn't a shot yet.
6. **Choose one look for the whole film** and put it in `look`: a light source, a lens, a medium, three colours. Taken from the
   place and hour of the story, it will feel chosen. Taken from the word "cinematic", it will look like everyone else's.
7. **Hear it before you see it.** Read the lines aloud at 2.2 words a second. Decide what leads each stretch: a voice, a
   place, music, or silence.
8. **Match each shot to the tool that does it best** (table below), and make the riskiest shot first.
9. **Fill the gaps yourself** and list the guesses in `assumed`. Ask the user only when a wrong guess would sink the film: a
   real product, a real person, a fact, a date. Tell them your assumptions when you deliver.

| The shot needs | Best made with |
|---|---|
| exact words, numbers, charts, screens, logos, maps | `canvas` or `text`: drawn, so never misspelt or melted |
| a real product or person | their own photo or footage; `picture cutout` puts it in a new place |
| an exact camera path, something passing in front, a mechanism, a product with no photo | `scene3d` (Blender; `3d check` shows it before the long render), or footage |
| people, animals, weather, water, crowds, places | a generated still, then a short generated clip |
| a calm move over a place or object | a still with a depth move (`parallax`): exact, quick, and it can't melt |
| a face speaking to us | footage, or `video talk` with a consented photo; otherwise voice over what they do |

## film.json
A 16 second ad, from the one sentence "make an ad for my bakery that opens at 5am":
```json
{
  "idea": "The baker is up at three so your bread is warm at five.",
  "assumed": ["The bakery is called Miller Street Bakery", "A phone ad, sound on"],
  "kind": "ad", "shape": "9:16", "length": 16,
  "look": {
    "medium": "35mm film photograph, fine grain, natural skin",
    "light": "one warm tungsten source inside, blue pre-dawn outside",
    "lens": "50mm, shallow focus",
    "palette": {"ground": "#14202B", "light": "#F2B46A", "ink": "#FFF6E8"},
    "avoid": "text, logos, extra fingers, smiling at the camera"
  },
  "type": {"font": "Playfair Display", "weight": 700, "size": 0.06},
  "cast": {"baker": "a woman in her fifties, grey hair tied back, flour on her forearms, navy apron"},
  "places": {
    "kitchen": "a narrow bakery kitchen, steel table, black deck oven on the left wall",
    "street": "a narrow brick street, wet cobbles, one lit shop window"
  },
  "voice": {"name": "af_heart", "speed": 0.95},
  "sound": {
    "music": {"prompt": "sparse felt piano, one cello, unhurried", "volume": 0.25, "out": "crust"},
    "ambience": {"kitchen": "low oven hum, distant fan", "street": "quiet street before dawn"}
  },
  "shots": [
    {"id": "slap", "beat": "hook", "place": "kitchen", "cast": ["baker"], "duration": 1.4,
     "see": "Hands slam dough onto a floured steel table", "action": "the dough lands and flour jumps",
     "size": "close-up", "angle": "table height", "move": "locked", "cues": [{"sound": "dough slapped on steel", "at": 0.3}]},
    {"id": "street", "beat": "setup", "place": "street", "duration": 3.4,
     "see": "A dark street where one shop window is lit", "action": "steam drifts past the lit window",
     "size": "wide", "angle": "eye level", "move": "slow push in", "line": "Three in the morning. One light on."},
    {"id": "fold", "beat": "work", "place": "kitchen", "cast": ["baker"], "duration": 1.6, "cut": "on action",
     "see": "Her hands fold and turn the dough", "action": "two quick folds, then a turn",
     "size": "medium close-up", "angle": "over the shoulder", "move": "handheld, small"},
    {"id": "fire", "beat": "work", "place": "kitchen", "duration": 1.2,
     "see": "Loaves swell in the orange oven light", "action": "the crust splits open along the cut",
     "size": "extreme close-up", "angle": "straight on", "move": "locked"},
    {"id": "crust", "beat": "turn", "place": "kitchen", "cast": ["baker"], "hero": true, "duration": 2.0, "hold": 0.4,
     "see": "She tears a loaf open and steam pours out", "action": "the crust cracks, steam rises through the light",
     "size": "close-up", "angle": "three-quarter", "move": "locked", "cues": [{"sound": "crust cracking", "at": 0.4}]},
    {"id": "door", "beat": "payoff", "place": "street", "cast": ["baker"], "duration": 3.6, "lead": 0.4,
     "see": "She opens the door to the first customer at dawn", "action": "the door swings in, blue light meets orange",
     "size": "medium", "angle": "from inside, looking out", "move": "slow pull back",
     "line": "So yours is still warm at five.", "cues": [{"sound": "shop bell", "at": 0.6}]},
    {"id": "end", "beat": "ask", "from": "door", "duration": 2.8, "see": "The name and opening time over the lit window",
     "text": {"words": "Open from 5am\nMiller Street Bakery", "place": "lower third"}}
  ]
}
```
| Shot field | Meaning |
|---|---|
| `id`, `beat`, `see` | its name in files and commands (letters, digits and dashes, no two alike); its job; what a stranger can say after one look (the review compares against it) |
| `video`, `image`, `canvas`, `html`, `scene3d`, `color`, `from` | what the shot is made of, when it isn't generated: your footage, a picture, your drawing module, a page, a Blender script, a plain card, or another shot's last frame (`"from": "door"`; with an `action` it goes on moving) |
| `from`, `to`, `speed`, `volume` | with `video`: seconds in the footage, its speed, and how loud its own sound is. On a generated shot, `volume` gives it a sound of its own, made from its `action` |
| `cast`, `place` | names from the top of the file: joEdit pastes their descriptions word for word and attaches their pictures, so list only what this frame shows (for hands alone, try it without the person and put the sleeves and nails in `start`). For a real person, product or place: `{"is": "...", "picture": "ana.jpg"}` |
| `size`, `angle`, `lens`, `move` | the camera, one move per shot (`lens` falls back to the film's) |
| `action` | what moves, and how it ends: this becomes the video prompt |
| `start`, `end`, `depth` | the first frame in words; a picture of the last frame (needs `install videogen --extra 14b`); a depth map the still must follow |
| `line`, `lead`, `tail` | what is said, or `{"says", "by": "baker", "style", "file": "take.wav"}`; seconds the sound starts before the picture (J-cut) or runs on after it (L-cut) |
| `cues` | sounds, timed from the start of the shot: `{"sound": "words or a file", "at": 0.3, "volume": 1}` |
| `events` | what must happen, checked in the finished film: `{"id": "off", "at": 1.2, "expect": "darker"}` (or brighter, changes, moves, still, sound; `region` for a part of the frame). A cue can sound `"at": "off+0.1"` |
| `text` | words on screen: `{"words", "place", "at", "duration", "size", "weight", "color"}`, or a list of them. `place` is `lower third`, `upper third`, `center`, `left`, `top right` ..., or `[x, y]`, the top left corner as parts of the frame, to stack a big line over a small one |
| `cut` | how we enter: `cut` (default), `on action`, `match`, `dissolve`, `push`, `whip`, `dip`, or any transition, or your own `.glsl`, as `{"type", "duration"}` |
| `duration`, `hold` | seconds; stillness, or black, that you mean inside this shot (so the checks know it is on purpose). A `line` can lengthen a shot |
| `prompt` | used exactly as written, in place of the prompt joEdit builds: `"..."` for the still, or `{"still", "clip"}`. Words after `Sound:` at the end of `clip` become the shot's own sound |
| `speaks` | the `line` is said on camera, by the name in its `by` (else the first in `cast`). When the face comes from a photo you were given, name the speaker in `by` and put `consent` on that cast entry: who agreed, and when. Without `by`, everyone in the shot's `cast` needs it |
| `allow` | a fault you mean, and why: `{"same-length": "a metronome"}`. It stops being reported. A review measures the plan its render was made from, so an `allow` or `hold` added later counts from the next `render` |
| `layers`, `fx` | anything a movie scene can do: `joedit guide movie` |

Two shots that need no AI model, footage and a drawing:
```json
{"id": "knot", "beat": "hook", "video": "rushes/a.mp4", "from": 12.4, "to": 14.9, "see": "Old hands tie a knot without looking"},
{"id": "reply", "beat": "payoff", "canvas": "street.mjs", "data": {"on": 0.5}, "duration": 4, "see": "One window lights up across the street"}
```
Times inside a shot count from its own start, so nothing slips when an earlier shot changes length. Cues and ambience
take a sound file or a sound design script in place of words. `voice` takes `engine`, `name`, `speed` and, for the expressive voice, `style`
(`"close, low, half a smile"`). Music takes `{"file": "song.mp3"}` or `{"score": "score.json"}`, and its
`in`, `out` and `back` name the shots where it starts (from its first note), stops and returns. For the whole film: `"captions": true`, `fps`, and in `look`: `grade` (`"film-print"` and 13 others, or settings: `joedit guide colour`), `lut` (a `.cube`), `grain`.

## Taste, as numbers
Starting points from working editors, not laws. Break any of them on purpose.

| | |
|---|---|
| **Opening** | the first frame already has something happening. Not black, not a logo, not a title card |
| **Pace** | short films average 1.8 to 3 s a shot; montage 0.3 to 0.8; a story slower. Vary it: a run of quick shots, then one that breathes. Three equal lengths in a row feel like a slideshow |
| **Dead time** | more than 3 s in which nothing changes (picture, words or sound) loses people |
| **Payoff** | 60 to 80% of the way through, after a hold of 0.3 to 0.75 s |
| **Camera** | clearly change size or angle between neighbouring shots, or don't cut. One move per shot, with a reason; locked is a good default |
| **People** | hands, backs, objects and wides are strong and safe. Give a face a shot when it carries the feeling |
| **Generated clips** | one action each, 2 to 4 s on screen; trim the weak first and last frames |
| **Type** | one family, two weights; at least 2.6% of the short side; six words a line; on screen 0.5 s + 0.3 s a word; the last card 2 s or more |
| **Phone frame** | keep words inside x 120 to 888, y 288 to 1248 of 1080x1920: the apps cover the rest |
| **Colour** | three, with jobs: ground, light, ink. One grade over all the footage |
| **Transitions** | plain cuts. Two or three other kinds in a film at most, each caused by something in the picture |
| **Voice** | about 2.2 words a second, with gaps. Say what the picture can't |
| **Sound** | every place has ambience; every visible contact has a sound; a few cuts where sound leads or trails. Music out just before the payoff |

**What makes a film look machine-made:** a dark void with small glowing things floating in it, purple-to-blue gradients, glass
cards, everything centred, three cards in a row, a logo parked in the corner, whooshes on every cut, slow motion everywhere,
a smiling face looking at the lens, and words like *introducing, unlock, seamless, effortless, revolutionary, wait for it*.
Use one when the user asks for it, or when you mean it.

## Look, then fix
Each gate is cheaper than the next, so faults are best caught early.

1. **The plan** (`film check`): lines that don't fit, words too brief to read, neighbours framed the same, no hook, no payoff.
2. **The stills:** open each pair (`stills` puts both takes side by side, in both orders) and the storyboard. Which one says
   `see` at a glance? If the order changes your answer it's a tie: take the one with fewer faults. Look at hands, faces, the
   light's direction, and room for the words.
3. **The rough cut from stills:** watch the order, not the pictures. Does it work with the sound off? With the words covered?
4. **The clips:** read the strip `shoot` returns. Freezes, flicker, a cut nobody asked for, or a face that drifts are measured
   for you.
5. **The film** (`film review`): in `review/round-N/` it makes `shots.png` (start and middle of every shot), `cuts.png` (a strip across every cut),
   `phone.png` and `timeline.png` (voice, music, effects and loudness against the cuts). Open all four, then answer:
   - In one line per shot, what does a stranger see? Compare it with `see`.
   - With the words covered, what is this film about?
   - Which shot would you drop? If there is one, drop it.
   - Which cut is the worst, and why? Where would a viewer leave?

**Faults** are measured, each with a shot, a time and a fix: P0 stops delivery, P1 is worth fixing, P2 is a note. **`unseen`**
lists what joEdit can't judge, such as whether the ending lands. "No measured faults" is not "good": that part is you.

| What is wrong | Change |
|---|---|
| the idea, the order, the framing | the shot in film.json |
| the wrong person, place or object, or one wrong detail | the still: `picture edit` from the approved picture ("Change only the hands ..."), then `film pick` it |
| right frame, broken motion | `shoot` that shot again (a new seed), then a simpler `action` |
| weak only at the start or end | a shorter `duration`, or name the clip in `video` with the `from` and `to` you want |
| fails twice | change the shot: hands, an object, a wide. Then a depth move on the still. Then type |
| a flat ending | a longer `hold`, the music out before it, a closer or much wider last frame |
| "it feels cheap" | sound first (ambience, contacts, a real voice), then light, then type |

Two takes and two review rounds usually find what there is to find; after that, a different shot beats another try. `before`
in the answer says if a round made it worse, and how to go back. If your host can start a fresh agent, let it review the sheets with
only the `idea`: it hasn't fallen in love with the plan.

**When you deliver:** the film, one line on the idea, your assumptions, and what you'd improve with more time or footage.

## How every command behaves
- **Answers** are one line of JSON; files made are described under `made` (length, size, sound). `warnings` says what came out
  differently than asked. Errors exit with code 1 and name the fix. `guide` and `--help` print plain text.
- **Files:** the extension picks the format, missing folders are made, and an output can be its own input (the old file is only
  replaced when the new one is complete).
- **Units:** seconds, pixels from the top left, colours as `#hex`; in film and movie files positions are fractions of the frame.
- **Fonts by name:** Inter, Montserrat, Bebas Neue, Playfair Display, JetBrains Mono, or a path to any .ttf or .otf.
- **Missing something?** The error names the one command that adds it.
- **No command for it?** Write a `canvas` module, a `.glsl` effect, a `sound design` script or a Blender scene, or run joEdit's
  own ffmpeg directly (`doctor` shows its path).

## Guide topics
`joedit guide ad sound` prints one or more; `joedit guide film` is this page. Reading the page for your kind of
film, then the two or three crafts it leans on, is the fastest way to a better plan.

| | |
|---|---|
| **By film** | `ad` `story` `explainer` `social` `music-video` `product` `footage` |
| **By craft** | `camera` `cutting` `type` `colour` `sound` `prompts` |
| **By area** (every command) | `picture` `video` `sound` `voice` `music` `graphics` `fx` `3d` `look` `listen` `movie` |
| **This computer** | `setup`: installs, sizes, Windows and Linux, packs, jobs, brand files, using joEdit from code |
