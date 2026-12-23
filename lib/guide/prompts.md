# prompts: say what is there, and how it is lit

joEdit writes each shot's prompts from film.json (`look`, `cast`, `places`, `see`, `size`, `action`), so good fields are good prompts. Use this page for those
fields, for `prompt` when you want to write one whole, and for `picture`, `video`, `sound`, `voice` and `music` on their own.

**Everywhere:** nouns and verbs you could point a camera or a microphone at. *Cinematic, stunning, epic, masterpiece, 8K* say nothing: write the light, the lens and the surface that made
you think of the word. Say what is there; most models half-hear "no", so describe the empty street instead of "no cars".

## Stills
Medium, subject, what they're doing, place, framing, light, surface detail. Two to five sentences.

> 35mm film photograph. A woman in her fifties, grey hair tied back, flour on her forearms, navy apron, tears open a round loaf over a steel table. Narrow bakery kitchen, black deck oven on the
> left wall. Close-up from table height, 50mm, shallow focus, her face out of frame. One warm bulb above and behind; steam lit against the dark; blue window far right. Cracked crust, crumbs, scratched steel.

| Vague | Point at it |
|---|---|
| a beautiful cosy kitchen | a low kitchen, one bulb over the table, copper pans, condensation on the window |
| a sad old man | an old man at a table set for two, coat still on, looking at the other plate |
| dramatic lighting | one hard light from the left, the right half of the face in shadow |
| futuristic city | wet concrete towers, washing on the balconies, a cable car, sodium lamps in fog |
| high quality, detailed | pores, a frayed cuff, fingerprints on the glass |

- **Freeze the moment before.** The still is the clip's first frame: the hand above the dough, not after. Leave room in the frame for the movement to go.
- **Real people have asymmetry:** a chipped nail, a crooked collar, tired eyes. One or two are enough.
- **Name an empty area** for type: "dark, plain wall in the upper right".
- **Words in the picture** come out wrong often enough that `text` or `picture compose` is the better place. A shop sign you can live without: "blank sign".
- **Size:** make it in the film's shape, at the film's size or near it.
- **Order:** the shot size and what fills the frame come first: "Extreme close-up. Only the ear, two fingertips and wet hair are seen, no eyes, no nose." What comes last counts least.

## The same person, place and thing
1. Describe each once, in 12 to 25 words, by what doesn't change: age, build, hair, one garment, one oddity. Reuse it word for word.
2. Make a clean reference first: plain background, even light, three-quarter view, whole outfit. A place gets a wide with nobody in it.
3. Make shots **from the reference**, not from the last shot: every edit of an edit drifts.
4. Give each reference one job, in words: "the woman from image 1, in the kitchen from image 2, wearing the same navy apron". (film.json's own prompts do this for you.)
5. A seed repeats an attempt. It doesn't keep a face.

## Editing a picture
Say the change, then what stays: "Change only the hands in image 1: slim, wet with rain, short nails. Keep the case, the sleeves, the background and the framing exactly as they are." One change at a time; go back to the original for the next one. With a mask, describe what is inside it:
"bone-dry stone slabs, pale, matte, no reflections; nobody inside the circle". A picture that faces the wrong way is quicker to `picture flip` than to draw again.
Angles: "The same kitchen seen from the oven, looking towards the door. Same table, same bulb, same time of day."

## Clips
The still already holds the look, so spend the words on **movement, in order, with an end**. One to three sentences.

> The dough drops and spreads; flour lifts and hangs in the light. Her hands press once and stop. Locked camera.

- **One action per clip,** or two or three small ones in order. Two things in a row are two shots.
- **Say what stays still,** by name: "the woman stands completely still; nobody enters the circle". What isn't mentioned may move.
- **How far and how fast:** "turns her head slowly to the window and stops", not "looks around".
- **Say what the camera does, or that it's locked.** Type, amount, speed: "slow push in, a hand's width".
- **Give the small stuff a line:** steam, hair, cloth, leaves, reflections. It's what makes a clip feel alive.
- **Real speed.** If everything floats, use quick verbs: slaps, snaps, drops, tears.
- Hard for local models: running, fights, crowds with faces, hands doing fine work for long, liquids changing containers, turning fully round. Shoot around them: before, after, the
  detail, the reaction, the sound.
- **Text to clip, no still:** start with the still's sentence, then the movement.
- **Sound:** end with `Sound:` and what is heard, close things first (`--sound`, or `prompt.clip` in film.json). It makes effects and places, not speech: a face that speaks is `speaks`, or `video talk`.
- **Over 5 s:** one part per 5 seconds, split with `|`: "she crosses the room | she opens the window".

## Sounds
Object, action, surface, distance, space: "heavy wooden door closes slowly, iron latch drops, close, stone hallway". One event per file, 1 to 3 s; ambiences 10 s or more: "small harbour at night, water against hulls, one rope creaking, far
gull, no voices". Layer several rather than asking for a scene.

## Voices
Direct a person, not a tone: "a tired night-shift nurse telling a friend, low, unhurried, half a smile on the last line". Punctuation is breath: commas, full stops, a dash. Spell names as they sound if they come out wrong, and
fix the caption spelling afterwards. Break one long read into lines. Hear one line in three or four voices before you choose.

## Songs
Genre and era, tempo, the key instruments and how they're played, the voice, the room, what happens: "slow 6/8 soul, 1968, brushed drums, upright bass, Wurlitzer, a tired alto voice, small room, horns only in the last
chorus". Details in `joedit guide music`.

## Fix it by what you see
| In the result | Change |
|---|---|
| plastic skin | "35mm film, natural skin texture", side light, fewer adjectives, one flaw |
| everyone's a model, smiling | an age, a job, a mood shown by what they're doing; "not looking at the camera" |
| the subject is centred and far away | the shot size first in the sentence; "fills the frame" |
| extra fingers, melted hands | hide them, close the fist, move the frame; or `picture edit` that area |
| a second person appears | "alone in the frame"; describe the background |
| it ignores half the prompt | cut it in half; the most important thing first |
| the clip zooms into the face by itself | "locked camera, the framing doesn't change"; a wider still; shorter clip |
| closed eyes open, a still hand waves | say it in `action` ("with her eyes closed she ..."), then another take: it can need three. Or a shorter part of the clip, or a frame that hides it |
| the clip barely moves | a stronger verb, a visible result: "until the flour covers the lens" |
| the clip morphs near the end | use the first 2 s; or shorten the action |
| flicker in a pattern (brick, knit, leaves) | shallower focus, further away, or a still with a depth move |
| looks like an advert for nothing | put in what the place is for, and something out of order |

Try a new seed once for bad luck, a new prompt for bad wording, and a new shot for a bad idea.

Related: `camera` (words for size, angle and move), `colour` (light), `picture`, `video`, `sound`, `voice`, `music`.
