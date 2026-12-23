# colour: one light, three colours, one film

## Choose from the light
Colour in a film is mostly light. Decide the hour and the lamp, and the palette follows. Give each colour a job: **ground** (most of the frame), **light** (what the eye goes to), **ink**
(the words).

| Place and hour | Ground | Light | Ink | Write in `look.light` |
|---|---|---|---|---|
| Kitchen before dawn | `#14202B` | `#F2B46A` | `#FFF6E8` | one warm tungsten lamp, blue outside |
| Wet city, dusk | `#1E2A33` | `#E8583A` | `#EAF1F6` | overcast blue dusk, red brake lights on wet tarmac |
| Greenhouse, noon | `#DDE5C8` | `#3F6B3A` | `#1F2A1B` | bright, diffused through milky glass |
| Desert road, late | `#C98F5B` | `#F7E3B5` | `#2B1A12` | low hard sun, long shadows, dust |
| Hospital corridor, night | `#C6D3CF` | `#7FA99B` | `#16302B` | greenish strip lights, one of them off |
| Snow, morning | `#E6ECF2` | `#D8432F` | `#1B2430` | flat white sky, one red coat |
| Old cinema | `#2A1212` | `#D9A441` | `#F4E6CF` | dim red velvet, brass wall lamps |
| Workshop, afternoon | `#5B4A3A` | `#E9D9B6` | `#FBF7EE` | one window left, sawdust in the beam |

These are examples of the method, not presets: take yours from the story's own place. `joedit look colors photo.jpg --swatch palette.png` reads one from a picture you love.

- **Mostly ground, some light, a touch of ink:** about 70, 25 and 5%.
- **Save the strongest colour for the turn or the payoff.** If orange means home, nothing is orange until the door opens.
- Warm against cool gives depth without effort, but let the place decide which is which.
- Daylight films exist. So do pale grounds with dark ink. Dark blue with a glow is only one choice.

## Match, then grade
1. **Exposure.** The same thing equally bright in neighbouring shots: skin first, then the ground.
2. **White.** Find something grey or white in each shot and bring them together.
3. **Contrast.** The deepest shadow and the brightest highlight at similar depth. Keep some detail in both.
4. **Colour,** last and least.
5. **One look over all the footage,** then grain. Titles, logos and charts stay outside it, so a brand's `#hex` comes out exactly.

`joedit look compare a.png b.png diff.png` puts a number on it; `film review` flags colour jumps between neighbours (with the `vision` model).

- **Skin** sits between red and yellow in any light. If it goes grey, green or salmon, the look is too strong: halve it.
- **Generated stills:** put the light in every prompt in the same words, and make later ones as edits of the first. Matching at the source beats grading. Then lay them side by side: a coat wanders from marigold to lemon and skin gets paler from shot to shot. A small correction on that one shot brings it back:
  `fx` with `grade`, or a few lines of `.glsl` that move only the pixels near that colour.
- Lift blacks slightly for memory or daylight, crush them slightly for night. Do either to the whole film.
- Less than you think. Look at it beside the ungraded shot, then small, in the sheet, among its neighbours.

## Tools
| | |
|---|---|
| the film's three colours, `look.palette` | in film.json: in the stills' prompts, the type, plain cards, and your drawings (`info.brand`) |
| one grade over all the footage, `look.grade`; `look.lut` (a `.cube`, after it) and `look.grain` | in film.json: on filmed and generated pictures, never on type, cards or drawings. `"film-print"`, or settings: `{"name": "film-portrait", "strength": 0.7, "exposure": 0.2, "palette": "film"}` |
| a correction for one shot | its `fx`, which comes on top of the film's grade (and over any type in that shot): `{"effect": "grade", "set": {"grade.saturation": 0.9}}` |
| named looks, `--strength` 0 to 1 | `picture grade`, `video grade`, `"look"` in a movie, with all its settings in `joedit guide movie` |
| your own or a colourist's `.cube` | `--look look.cube` in `picture grade` and `video grade`; `"look": "look.cube"` in a movie |
| exact numbers: exposure, contrast, saturation, tint | `fx apply --effect grade --set "grade.saturation=0.9"` (`fx list` has them all) |
| duotone, black and white, tint | `fx`: for a chapter, a memory, a cover |
| grain, halation, vignette | on the footage, below what anyone would notice: grain 0.04 to 0.08 |

| Look | Like |
|---|---|
| `film-print` | a cinema print: deep, rich, creamy whites, a touch of red round the lights |
| `film-portrait` | soft negative film: low contrast, kind to skin, daylight |
| `film-night` | tungsten film at night: cool shadows, lamps that glow red at the edge |
| `film-slide` | slide film: clean, saturated, deep blacks |
| `film-silver` | black and white film: long greys, soft highlights |
| `film-faded` | an old print: milky blacks, warm paper |
| `cinematic` | gentle contrast, cool shadows, warm light |
| `teal-orange` | the blockbuster: teal shadows, orange skin and lamps |
| `bleach` | silver left in: hard and nearly colourless |
| `noir` | hard black and white |
| `vintage` | faded blacks, yellowed whites |
| `vivid` | strong, clean colour |
| `warm`, `cool` | an hour later in the day; an overcast morning |

They work on light, before it becomes a picture, as film does, so highlights roll off instead of clipping. Start at a `strength` of 0.5 to 0.8. **`"palette": "film"`** leans the shadows to the film's own `ground` and the highlights to its `light`, a quick way to tie shots from different sources together
(in a movie, give the colours: `"palette": {"shadows": "#14202B", "highlights": "#F2B46A"}`).

## Where colour goes wrong
| You notice | Try |
|---|---|
| everything is teal and orange | choose a light source instead of a look |
| shots from different films | match exposure and white first; the look can't fix it |
| banding in a dark sky | a little grain; export with `--codec hevc10` (`joedit movie render`) |
| muddy | raise the light, not the saturation; give the ground one clear hue |
| the picture is too busy behind the title | darken that side of the frame a little, fading to nothing by the middle, instead of a box behind the words |
| the title looks grey | take the ink from the shot's own highlight, and check nothing is graded over it |

Related: `camera` (light), `prompts`, `fx`, `type`.
