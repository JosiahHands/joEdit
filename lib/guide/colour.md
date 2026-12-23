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
| one grade over all the footage, `look.lut` (a `.cube`), and `look.grain` | in film.json: on filmed and generated pictures, never on type, cards or drawings. A shot with its own `fx` gets that in place of the `lut`: name both, `{"effect": "grade,lut", "lut": "film.cube"}` |
| named looks, `--strength` 0 to 1 | `picture grade`, `video grade`, `"look"` in a movie |
| your own or a colourist's `.cube` | `fx apply --effect lut --lut look.cube` |
| exact numbers: exposure, contrast, saturation, tint | `fx apply --effect grade --set "grade.saturation=0.9"` (`fx list` has them all) |
| duotone, black and white, tint | `fx`: for a chapter, a memory, a cover |
| grain, halation, vignette | on the footage, below what anyone would notice: grain 0.04 to 0.08 |

CONFIRM: named film looks (`picture grade`, `video grade`, `"look"`): film.json has only `look.lut` and `look.grain` so far.

## Where colour goes wrong
| You notice | Try |
|---|---|
| everything is teal and orange | choose a light source instead of a look |
| shots from different films | match exposure and white first; the look can't fix it |
| banding in a dark sky | a little grain; export 10-bit (`joedit guide movie`) |
| muddy | raise the light, not the saturation; give the ground one clear hue |
| the picture is too busy behind the title | darken that side of the frame a little, fading to nothing by the middle, instead of a box behind the words |
| the title looks grey | take the ink from the shot's own highlight, and check nothing is graded over it |

Related: `camera` (light), `prompts`, `fx`, `type`.
