# social: phone films, from the first second to the loop

## The first second
People decide with the sound off, on a small screen, while scrolling. The first frame is the cover, so choose it like one.
- **Start in the middle of an action,** close enough to read at arm's length: the egg already falling, the paint already splitting.
- **Make a gap they want closed:** a result with no method, a method with no result, two things that shouldn't be together.
- **Words, if any, are on frame one:** six at most, big, high in the safe area, and they add to the picture. "I paid 9 euros for
  this" over a wreck of a chair says more than "Chair restoration".
- No hello, no logo, no "in this video". If the first two seconds can go, let them go.

## Keep it moving
- Something changes every 1 to 3 s: the shot, the size, a word, a sound. A longer take is fine while its own action builds.
- **Pay early, pay again.** Give a small reward by about a third of the way, and the big one near the end.
- **Finish on the best frame and stop.** A last frame that flows back into the first makes a loop people watch twice: plan the
  pair, and cut on the movement they share.
- It is as long as it stays interesting: 7 to 15 s for one trick, 20 to 45 s for a how-to or a story.

## Formats that carry almost anything
| Format | Skeleton |
|---|---|
| Transformation | after (0.7 s flash), before, 4 to 6 steps, after for real, held |
| One trick | the failure, the trick slowly, the trick at full speed, the result |
| Three things | each better than the last; number them on screen; nobody misses "3" |
| Point of view | the camera is you; hands in frame; one odd situation, played straight |
| Told to camera | first line is the strangest true sentence; cut every pause; cutaways on the nouns |
| Myth, then test | the claim as text, the test in one unbroken take, the result with no comment |
| Tiny documentary | one person, one craft, natural sound, one good line |

## The frame
9:16, 1080x1920. Apps cover the edges: keep words and faces inside x 120 to 888, y 288 to 1248. Put the subject a little above the
middle. Shoot closer than you would for a big screen: a medium shot is a phone's wide. Check `phone.png` from `film review`.

**Captions** are part of the design, not an afterthought. One style through the film, two to four words at a time, placed at
about 60 to 65% of the height, never over the mouth. `karaoke` for talk, `bold` for energy, `minimal` for calm:
`"captions": {"style": "bold", "maxChars": 18, "margin": 0.35}` in a movie file, or `video captions` on a finished clip. Fix names and jargon in
the transcript first.

**From a wide video:** `video reframe talk.mp4 tall.mp4 --aspect 9:16 --follow --width 1080` keeps the subject in frame. Two people
talking: cut between two crops instead of one that swings from side to side.

## Sound
Close, dry and specific beats big: a knife on a board, tape tearing, a breath. Put a sound on every on-screen contact. Music is
optional; if it is there, let two or three moments land on it rather than every cut. A line that starts under the last picture
pulls people into the next one.

## Worked: "one-pan eggs, 14 seconds"
| s | Picture | Words and sound |
|---|---|---|
| 0 to 0.8 | overhead, close: yolk breaks over crisp rice | *dinner, 1 pan*; crackle |
| 0.8 to 1.6 | the empty pan, cold; a hand drops in butter | tick, slide |
| 1.6 to 5.6 | rice in; pressed flat; edges browning; four shots, 1.4, 1.2, 0.8, 0.6 | *don't stir*; the sizzle rises shot by shot |
| 5.6 to 8.2 | two wells, two eggs; lid on; hold on the lid 0.5 | everything mutes under the lid |
| 8.2 to 11.4 | lid off: steam, whites just set; chilli oil runs | the sound floods back |
| 11.4 to 14 | overhead again; the fork goes in; the yolk is about to break | cut there: the first frame finishes it |

## Several from one film
Make the 9:16 the master if phones matter most. Then a 6 s cut (hook and payoff), a 1:1 (recompose the type, don't crop it), and a
silent version with captions. One film folder each: copy it, change `shape` and `length`, and let `film check` say what no longer fits.

Related: `cutting`, `type`, `sound`, `footage` (talks and podcasts into clips).
