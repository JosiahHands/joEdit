# cutting: what to leave out, and when to leave

A cut is worth making when the next picture gives us something new: information, scale, feeling, a point of view. Take each one out in your
mind. If you miss nothing, take it out of the film.

## Where the cut goes
| Cut on | Because |
|---|---|
| **an action,** a third of the way through it | movement hides the join; `"cut": "on action"`: both shots contain the action, and it carries on |
| **a look** | we want to see what they see |
| **a sound** | a door, a clap, a word: the ear forgives the eye |
| **a finished thought** | after the last consonant, 0.1 to 0.2 s later; or before it, if somebody interrupts |
| **a shape or movement that rhymes** | `"match"`: a wheel to a clock, a wave to a hand |
| **the moment we understand** | that's all it takes. Staying longer has to mean something |

**In late, out early.** Drop the reach for the cup and the walk to the door. **Except at the payoff:** there, stay until the reaction is over,
then half a second more.

## Rhythm
Patterns are easier to feel than an average. Lengths in seconds:
| | |
|---|---|
| Building | 2.4, 1.8, 1.2, 0.8, 0.5, 0.5, then 3.0 |
| Breathing | 1.0, 0.8, 2.6, 0.9, 0.7, 3.2 |
| Punchline | 2.0, 2.0, 0.6 |
| Dread | 4.0, 4.5, 6.0, 0.3 |
| Montage | six to ten at 0.4 to 0.8, one of them 1.5 |

- Quick runs feel quick only next to something slow. Every film wants one shot longer than all the others, and it should be the one that matters.
- A wide needs longer to read than a close-up. A busy frame needs longer than an empty one. Text needs its reading time.
- After a big cut in size, sound or brightness, give the next shot a beat before anything else happens.
- `hold`: 0.3 to 0.75 s of stillness before the payoff. Quiet as well as still.

## Ways to get in
Seven are enough for nearly any film; the first does nine tenths of the work.
| `cut` | Means | Caused by | Length |
|---|---|---|---|
| `cut` | and, so, but | anything | 0 |
| `on action` | the same moment, seen closer | a movement in both shots | 0 |
| `match` | these two are alike | a shape, a colour, a direction | 0 |
| `dissolve` | time passes; one thing becomes another | light, memory | 0.5 (try up to 1.2) |
| `push` | next, along the same line | something moving that way | 0.4 |
| `whip` | meanwhile | a fast turn of the head or camera | 0.25 |
| `dip` | the end of a chapter | a door closing, eyes, a light going off | 0.6 |

Another length, or any transition from `joedit guide movie` and `fx`: `"cut": {"type": "dissolve", "duration": 1.2}`, when it has a reason. Two or three kinds in a film is
a style; six is a demo reel.

## One place, two states
Ground that dries, a room that lights up, winter turning to spring: a change like that is a strong turn, and a video model will rarely time it for you. Make it from two clips of one frame.
1. The first state as a still. The second as an edit of it (`picture edit --mask`, with only the changing part white), so everything else stays where it was.
2. Animate both, and say what must not change: "the round patch of dry stone does not change and stays empty".
3. Go from one to the other with a transition: `dissolve`, or one with a shape that grows (`circleopen`). In the same framing it looks as if the place itself changes. For a shape and a moment of your own, write the transition: `joedit fx transition wet.mp4 dry.mp4 turn.mp4 --name ring.glsl` makes one clip, which goes in the shot as its `video`
   (`joedit guide fx`).

The hook's frame once more, with one thing different, says it without a word. The plan check will ask about it: `"allow": {"same-framing": "the hook's frame, now dry"}`.

## Sound across the cut
- **J-cut** (`lead`: 0.2 to 0.8): we hear the next place before we see it. It pulls. Use it into a new scene, and for a voice.
- **L-cut** (`tail`): the last place goes on over the next picture. It lingers. Use it over reactions.
- Cut every sound exactly with its picture, and the film feels like slides. Three or four overlaps in 30 s are enough to join it up.
- **Smash:** everything loud stops dead on the cut. Once.

## Montage
Give it a question ("will it be ready?") and an answer. Order it by time, by size, or by effort. Vary the size at every cut, keep the movement going
the same way, and let one shot return, changed, at the end. Music in phrases, action on accents.

## Assemble in this order
1. All of it, too long, from stills: does the order make sense?
2. Drop the weakest shot. Look again. Drop another, if nothing is missed.
3. The voice in place; every picture cut to it.
4. The payoff: hold before, stay after.
5. The rest: trim the head of each shot, then the tail, a few frames at a time.
6. Sound overlaps, then transitions, if any.

## Read `cuts.png` for
- **the eye jumping** across the frame at a cut → reframe one side, or flip the order
- **a hop:** same subject, nearly the same size → change size by two steps, or drop one
- **a repeat:** the action happening twice, or skipping → slide `from` a few frames
- **a flash or a lurch in colour** → grade, or put a shot between them
- **somebody swapping sides** → they crossed the line: use another take or a neutral insert

`joedit look strip film.mp4 cut.png --start 11.5 --end 12.5 --count 12` shows one cut in close-up.

Related: `sound`, `camera`, `music-video` (cutting to beats), `movie` (transitions in full).
