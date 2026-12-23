# music-video: pictures that make people hear more

## Listen before you look
```
joedit listen hear song.wav --output notes        words with times, bpm, beats, what is singing, music or silence
joedit listen energy song.wav                     loudness over time, and the biggest jumps: the drops
joedit listen beats song.wav                      every beat, downbeat and bar
joedit listen wave song.wav wave.png              the shape of the whole song, to read
```
Then write the song down as a map, in seconds: intro, verse, lift, chorus, break, last chorus, end. For each part note its energy
from 1 to 5, the instrument you notice, and the moment that made you look up. Those moments get the pictures you care about most.
Check the first downbeat against the wave picture: everything hangs from it.

## Find the idea
Pick one engine, and let the chorus do something the verse couldn't.
| Engine | What keeps it going |
|---|---|
| **One rule** | a visual law that never breaks until the last chorus: always falling, always the same window, one colour allowed |
| **A small story** | a want and an ending in as few scenes as the song has parts; the lyric and the picture disagree a little |
| **Performance** | a person or a band in one strong place; the light changes with the sections |
| **A motif that grows** | a paper boat, then ten, then a harbour of them |
| **Drawn to the sound** | `canvas` with `info.level` and `info.audio`: shapes that are the instruments, one shape each |
| **Words** | a lyric film: the type is the performer, and each section has its own way of moving |

Don't illustrate the lyric line by line. If the singer says "fire", show what's left the morning after, or who is holding the matches.

## Cut to the phrase
- **Phrases first (4 or 8 bars), then bars, then beats.** Cutting on every beat is a metronome, and people stop feeling it after
  about eight seconds.
- **Set a rate for each part and change it at the seams:**

| Part | At 120 bpm (a bar is 2 s) | Feel |
|---|---|---|
| Intro | 4 bars a shot | one long look |
| Verse | 1 to 2 bars | patient, slightly off the bar line |
| Lift | 1 bar, then half, then a beat | acceleration |
| Chorus | half a bar to a bar; widest pictures, most movement | release |
| Break | one shot | hold your breath |
| Last chorus | the chorus rate, with pictures from the whole film | everything returns |

- **Land the movement, not just the cut.** A foot, a door, a turn of the head hitting the snare is worth ten cuts on the snare.
  Slide the clip under the cut (`from`) until the action's peak sits on the beat.
- **Early feels right.** Cutting one or two frames before the beat reads as on it; one frame after reads as late.
- **Leave the drop alone.** Half a second of black or of stillness before it does more than any effect on it.
- `"beatSync"` in a movie file moves every cut to the nearest beat: good for a montage, blunt for a whole film. In a film, set the
  few durations that should land exactly from the beat list.

## Make it one film
One place or one light per section, three or four in all, each coming back at least once. A palette that turns at the last chorus.
Performance singing on generated faces drifts: use profiles, silhouettes, hands on the instrument, the back of a head against the
light, or a real clip. Bring grain and one grade over everything.

## Worked: the first 32 s of a song at 120 bpm
Rule: *the camera only ever moves right, and so does she; in the chorus the world moves instead.*
| Bars | s | Picture |
|---|---|---|
| 1 to 4 | 0 to 8 | One take. Night, a long wall, sodium light. She walks right, in profile, headphones on. Grain and footsteps under the intro |
| 5 to 6 | 8 to 12 | Bus window, her in profile, streetlights passing left, one per beat |
| 7 | 12 to 14 | Close: her finger taps the pole: beats 2 and 4 |
| 8 | 14 to 16 | Escalator, wide, she's the only one standing still. The last beat: nothing moves |
| 9 to 10 | 16 to 20 | Chorus. She stops. The street slides past behind her, faster, half a bar a picture: shops, a beach, a wedding, snow |
| 11 to 12 | 20 to 24 | Wide: she stands in a field while a whole city goes by on the horizon. One shot, 4 s |
| 13 to 15 | 24 to 30 | Half-bar cuts; the tap from bar 7 returns, now on a table, a car roof, a drum |
| 16 | 30 to 32 | Profile again, she takes off the headphones: cut to verse |

## Lyrics on screen
Time words from `listen transcribe` (fix them by ear first). A line appears on its first word and leaves on the next line's first
word. One family, one size per section; make size mean loudness. Use the `captions` styles for speed, `canvas` for anything special.

A canvas that hears the music (inside a movie, it hears the film's own music from its scene's start):
```js
export default function draw(ctx, t, info) {
  const { width: w, height: h, level, audio } = info
  const beat = audio ? audio.beats.filter(b => b <= t).pop() ?? -9 : -9
  const hit = Math.exp(-(t - beat) * 7)                       // 1 on the beat, gone within half a second
  ctx.fillStyle = "#15120E"; ctx.fillRect(0, 0, w, h)
  ctx.fillStyle = "#E4572E"
  ctx.beginPath(); ctx.arc(w / 2, h / 2, h * (0.12 + 0.1 * level + 0.04 * hit), 0, Math.PI * 2); ctx.fill()
}
```
`joedit graphics canvas pulse.mjs pulse.mp4 --duration 8 --audio song.wav`

## Where music videos go wrong
| You notice | Try |
|---|---|
| it feels like a screensaver | give the chorus a picture that couldn't have come earlier |
| cuts are on the beat, still lifeless | put the action on the beat, and let some cuts go early |
| the energy peaks at 20 s | save the widest shot and the brightest colour for the last chorus |
| it drifts out of time | work from the song file itself, starting at 0, with the beat list from that file |
| the mix sounds changed | `"master": "none"` in the movie file keeps a finished song exactly as it is |

Need the song too? `joedit guide music` writes one, with the exact time of every section.
