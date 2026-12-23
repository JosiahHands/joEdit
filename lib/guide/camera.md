# camera: where to stand, what to show, when to move

Every shot answers three questions: what should they look at, how should it feel to stand here, and what changes before it ends?

## Size
| `size` | Frame | Good for |
|---|---|---|
| extreme wide | a person is a speck | loneliness, scale, arrival, endings |
| wide | head to toe, with the place around | where we are, who is where; movement with the whole body |
| medium | waist up | doing things, two people talking |
| medium close-up | chest up | talking to us; the everyday size |
| close-up | a face, or one object | decisions, reactions, proof |
| extreme close-up | an eye, a thumb, a crumb | tension, texture, a clue |
| insert | the thing in the hand | making one fact clear |

The bigger the subject, the more it matters, so spend close-ups like money. Jump at least two rows between neighbouring shots of the
same thing, or change the angle by 30 degrees or more.

## Angle and height
| `angle` | Says |
|---|---|
| eye level | equals; honest. Eye level *of the subject*: kneel for a child, a dog, a loaf |
| low | power, height, a threat, a hero |
| high | small, watched, lost; also: a clear view of a table or a map |
| overhead | pattern, process, fate |
| over the shoulder | we're on their side |
| point of view | we're them. Show them looking first |
| from behind, following | we find out when they do |
| profile | private; we're watching, not invited |
| through something | a door, leaves, a window: secrecy, depth, a cheap and beautiful foreground |

In a prompt, **overhead** needs what is seen from there: "the camera points straight down, no horizon, only the round tops of the umbrellas and the top of her head". If it still comes out at eye
level, a front-view picture of a person is pulling it there: take them out of that shot's `cast` and describe the hair and coat from above in `start`.

## Lens
| Words for the prompt | Looks like | Use |
|---|---|---|
| 18 to 24mm wide | big space, stretched edges, fast movement | places, chases, unease up close |
| 35mm | standing there yourself | documentary, walking with someone |
| 50mm | how it feels to look | the safe default |
| 85mm, shallow focus | flattering, separated from the background | faces, products |
| 135 to 200mm | flat, stacked, spied upon | crowds, heat haze, a person alone in traffic |
| macro | another planet | texture, food, mechanisms |

One or two lenses for a whole film make it look like one film. Deep focus says "look around"; shallow focus says "look here".

## Moves
Write the move as **what + how far + how fast + where it ends**: "slow push in, about a third closer, ends on her hands".

| `move` | Feels like | Exact with |
|---|---|---|
| locked | confidence. Something will happen in this frame | anything |
| slow push in | realising; pressure | `parallax` dolly, `scene3d`, generated |
| pull back | leaving, or finding out how alone they are | the same |
| pan, tilt | following an eye; connecting two things | footage, `animate`, `scene3d` |
| track, slide | going along with them | generated, `scene3d`, `parallax-pan-left` or `-right` |
| orbit, a quarter turn at most | admiring; an object's shape | `scene3d` (`shoot(move="orbit")`), `turntable`, `parallax-orbit` |
| crane up | the end, the bigger picture | `parallax-rise`, `scene3d` |
| handheld, small | being there; nerves | generated, footage |
| whip pan | "meanwhile"; speed | `cut: whip` between two shots |
| crash zoom | comedy, shock | `animate`, `scene3d`: 0.2 to 0.4 s |
| dolly zoom | the floor falling away; once in a career | `scene3d`: keyframe `lens` against distance |
| through an object | into a new world | a match cut at the darkest frame |
| time-lapse, bullet time | time as the subject | footage and `video speed`; `scene3d` |

- **One move per shot,** begun for a reason: somebody moved, somebody looked, or we need to know more.
- **Moves have a start and a stop.** Settle 0.3 s before the cut, or cut in full motion into another motion. Half a move is an accident.
- **Move, or cut, not both.** A locked shot after three moving ones feels like a held breath.
- Generated clips keep their shape best with a locked camera or one slow move, and with subjects that stay at the same distance. A small pull back or push in can be added after, exactly as slow as you want it: `fx` on the shot, with a `.glsl` of three lines
  (`float zoom = mix(1.09, 1.0, progress); vec2 c = vec2(0.5, 0.48); return pixel(c + (uv - c) / zoom);` inside `vec4 effect(vec2 uv)`).

## Compose
- **One thing first.** What's brightest, sharpest, moving, or a face, wins the eye. Make sure it's the right one.
- **Leave the space the shot needs:** in front of someone moving or looking, and wherever the words will go. Say so in the prompt:
  "empty dark wall on the upper right".
- **Three layers** (something near, the subject, something far) turn a flat picture into a place, and give `parallax` something to move.
- **Centre** means ceremony, comedy, or a stare. Thirds are natural. Both work; pick one per film, and break it at the turn.
- **Lines** (a road, a table's edge, a look) should point at the subject.
- **Carry the eye across the cut:** put the next shot's subject where the last one left the eye, within about a fifth of the frame. On a
  phone that matters twice.

## Light
Name the source, its side, its softness and its colour: "one bare bulb above, hard, warm; blue dusk through the window behind".
| | |
|---|---|
| from the side | shape, drama, the default for faces and hands |
| from behind | outlines, steam, dust, hair, rain: nearly everything looks better |
| from a window | soft on one side, falling away into shadow |
| from below | screens, fires, menace |
| from the front, on camera | flat; paparazzi, passport |
| overcast | gentle, even; colours stay true |
| the practical | a lamp, a fridge, a phone in the picture: light with a reason |

The light stays on the same side of the room from shot to shot. If two stills disagree, fix that before anything else.

## What `move` does
The words go into the clip's prompt as you wrote them. A shot shown as a still gets the matching camera move, through the picture's own depth when the
`depth` model is installed: *push in, pull back, pan left, pan right, tilt up, tilt down, crane up, orbit*. *Locked* (or *static*, *tripod*) stands still.
Anything else, or nothing, becomes a slow push in. Two moves in one shot are reported: keep the one with a reason.

## Space the audience can follow
- **The line.** Draw a line between two people, or along the way something travels. Stay on one side of it, and left stays left. To cross,
  go through a shot on the line, move the camera across in view, or use a neutral close-up.
- **Eyelines.** If she looks right and down, the next shot is what's there, from her height.
- **Direction means something.** Going out: left to right. Coming home: right to left. Keep whichever you choose.
- **Entrances and exits.** Out of frame right, into the next frame from the left.

## Cover any activity in five
Hands doing it, close. The face of the person doing it. The two together, medium. Over their shoulder. One frame nobody expected: from
inside the oven, from the floor, reflected. Any order cuts together, because every size and angle differs.

## Three set-ups to borrow
- **Curiosity:** extreme close-up of something unreadable, a slightly wider one, then the wide that explains it.
- **Dread:** wide and locked; the same wide, one thing different; a close-up of the person noticing.
- **Pride:** hands at work, tool down, their eyes, the finished thing held to the light, the wide with its new place in the room.

Related: `prompts` (these words for each model), `cutting`, `3d` (camera paths), `picture` (parallax).
