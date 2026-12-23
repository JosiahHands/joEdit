# explainer: one question, answered so well they could tell a friend

## Build it
1. **One question the viewer would actually ask,** and its answer in one sentence. If the answer needs an "and also", that is
   a second film.
2. **One model they can see.** Not a metaphor bolted on: a simplified picture of the real mechanism, which stays on screen,
   grows step by step, and finally runs.
3. **Show the odd thing before you explain it.** Effect, then question, then cause.
4. **Each step adds one part.** Two to four steps. After each, hold a second so it lands.
5. **Run the whole model once** with everything in place, at the end. That is the payoff.
6. **Give it back to their life:** where they will notice it tomorrow.

Check the facts before you draw them, and draw them in proportion, or say "not to scale". What you are not sure of goes in
`assumed`, not in the voice-over.

## Shape
| | 30 to 40 s | 60 s | 90 s |
|---|---|---|---|
| The odd thing | 0 to 4 | 0 to 6 | 0 to 8 |
| The question | 4 to 7 | 6 to 10 | 8 to 13 |
| Steps | 2 or 3, 5 to 7 s each | 3 or 4, 9 s each | 4 or 5, 12 s each |
| It all runs | 6 s | 9 s | 12 s |
| So what | 4 s | 6 s | 8 s |
| Words | 65 to 80 | 120 to 130 | 180 to 195 |

**The voice is the spine.** Write and speak it first (`"line"` on each shot, or `voice speak --words` for the time of every
word), then draw to it. The thing named appears **on** its word or a few frames before, never after.

## Writing it
- Short sentences, one new idea in each. Verbs over nouns: "steel stretches", not "thermal expansion occurs".
- Say the everyday word first; give the proper name once, afterwards, if they will need it.
- Give one number people can feel: "about the width of your palm", with "5 cm" on screen.
- Talk about what is moving now. If the sentence would work with the picture off, the picture isn't doing its job.

## Drawing it
| Show | Best with |
|---|---|
| a process, forces, flow, data, a timeline, a map | `canvas`: one module, drawn to the frame |
| something with an inside, or that turns | `scene3d`: cut it open, orbit it |
| an app or a website | real screenshots in `canvas`, or `layers` with keyframes; zoom to the part that matters |
| the odd thing at the start, and the "so what" | real footage or a photographic still: it is the world, not the model |

- **Keep the object on screen.** Move the camera to the next part, or add to it. A cut to a new drawing makes people start over.
- **One thing moves at a time,** and the eye is already there: dim the rest to 30%, or move in.
- **Colour is a code.** Heat is always the same orange, water the same blue, in the drawing, the label and the graph.
- **Labels are three words or fewer,** next to the thing, gone when it's done. No bullet lists: the voice has the sentences.
- **Ease in and out of moves** (0.4 to 0.8 s), and leave the finished picture alone for a second.

A canvas that builds in steps, from the word times in `info.data`:
```js
// data: {"steps": [0, 3.2, 8.9, 14.1]}   the second each step starts
export default function draw(ctx, t, info) {
  const { width: w, height: h, data, clamp, ease } = info
  const on = n => ease(clamp((t - data.steps[n]) / 0.6))      // 0 → 1 as step n arrives
  ctx.fillStyle = "#F3EFE6"; ctx.fillRect(0, 0, w, h)
  const heat = on(2), grow = w * 0.03 * heat
  ctx.fillStyle = heat > 0 ? "#D9572B" : "#4A5560"
  ctx.fillRect(w * 0.1, h * 0.5, w * 0.36 + grow, h * 0.06)   // the left deck, longer when hot
  ctx.fillRect(w * 0.54 - grow, h * 0.5, w * 0.36 + grow, h * 0.06)
  ctx.globalAlpha = on(1)
  info.text(ctx, "the gap", w * 0.5, h * 0.42, { size: h * 0.045, font: "Inter", weight: 600, align: "center", color: "#22282E" })
}
```

## Worked: "why do bridges have gaps in them?" (36 s)
Answer in a sentence: *steel gets longer in the sun, and the gap gives it somewhere to go.*

| s | Voice | Picture |
|---|---|---|
| 0 to 4 | *(tyres)* "That thump is a gap. Someone left it there on purpose." | road rushing under a car, close; ba-dum; freeze on the steel teeth |
| 4 to 7 | "Why put a hole in a bridge?" | same frame turns to a clean side view: two decks, one gap |
| 7 to 13 | "Steel stretches when it's warm. Not much. You'd never see it." | sun rises, the deck turns orange, both ends creep out |
| 13 to 19 | "But a hundred metres of it, winter to summer, grows about this much." | a palm fills the gap; "5 cm" |
| 19 to 25 | "Lock both ends, and it has to go somewhere." | no gap: the deck heats, bows, buckles. Silence on the crack |
| 25 to 31 | "Leave a gap, and the bridge just breathes." | the whole model runs: day, night, day; the teeth slide in and out |
| 31 to 36 | "So next time: ba-dum." | the car again, from inside; the thump lands on the last word |

The number is real: 100 m x 40 °C x 0.000012 per °C is 4.8 cm. The buckle is the turn: people remember the version that fails.

## Where explainers go wrong
| You notice | Try |
|---|---|
| it starts with "have you ever wondered" | start with the thing itself, making its noise |
| words on screen repeat the voice | keep the label, lose the sentence |
| icons float in and out | build one drawing and stay in it |
| it's all true and nobody cares | open on the consequence; end on their next Tuesday |
| the middle sags | cut a step, or show what happens without it |

Related: `graphics` (canvas in full), `type`, `voice`, `3d`, `sound`.
