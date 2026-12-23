# type: words that belong in the picture

## Choose a voice
| Font (built in) | Sounds like | Good at |
|---|---|---|
| Playfair Display | a book, a restaurant, an heirloom | names, one short line, 400 or 700 |
| Inter | a clear person | labels, captions, numbers, interfaces |
| Montserrat | a shop front; common, so give it a reason | short wide headings, 500 to 800 |
| Bebas Neue | a poster, a scoreboard | big, few words, tall frames; capitals only |
| JetBrains Mono | a machine, a receipt, a field note | data, code, times and places |

Any .ttf, .otf or .woff file works by its path, and the user's own brand font beats all of these. **One family, two weights** at most. Contrast comes from size:
make the big line at least twice the small one.

## Size and place
| On a 1080-high or 1080-wide frame | Pixels |
|---|---|
| The smallest thing anybody must read | 28 (2.6% of the short side) |
| Labels, small print, role under a name | 30 to 40 |
| Captions | 48 to 72 on phones, 40 to 56 on wide screens |
| A name | 48 to 64 |
| A title of one to four words | 110 to 260 |

- **Line things up with the picture,** not with the middle of the frame: along a window's edge, on the horizon, beside the person's eyes. Pick one left edge and keep it
  for the whole film.
- **Plan the space when you plan the shot:** "empty dark wall upper left" in the still's prompt. Words over a face, hands or a busy texture lose both.
- Margins: at least 6% of the frame. Phones: x 120 to 888, y 288 to 1248 of 1080x1920.
- Big over small: two entries in `text`, each with its `place` as `[x, y]`, the top left corner of the words. A short line at 0.16 and a second at 0.05 under it, sharing one left edge.
- Two short lines, broken where you'd breathe, read quicker than one long line. No single word left alone on the last line.
- Track big capitals out a little (2 to 6%) and set big lowercase tight, line height 1.0 to 1.1.

## Time
- On screen for **0.5 s plus 0.3 s a word,** counted from when it can be read, not from when it starts to arrive. The last card: 2 s or more.
- Arrive on a cut, a sound or a word, not between them. In: 0.2 to 0.5 s. Out: quicker, or just cut.
- Once it has landed it stays still. Drifting, breathing, glowing text says "template".
- One entrance for the whole film: a fade with a small rise, a wipe along a line in the picture, or simply there. `type` only for things being typed.
- One line of words at a time. If a voice says them too, show three of the words, not all.

## Reading on footage
In this order: put it where the picture is calm; darken that part of the shot (a soft gradient, 30 to 50%, no visible edge); make it bigger or heavier; then a box. Outlines and heavy
shadows are for captions. Aim for contrast of 4.5 to 1 for small words and 3 to 1 for big ones, on the busiest frame it sits on, and look at `phone.png`.

Ink is rarely pure white: take the lightest warm or cool tone in the shot (`look colors`), such as `#FFF6E8` by lamplight and `#EAF1F6` in rain.

## Writing for the screen
Few words, concrete ones. Say what the voice doesn't. A place and an hour beat an adjective: "Porto, 4:10 am". Sentence case reads quieter than Title Case, and capitals are for three words
or fewer. Numbers: one per card, with its unit, and what it means.

## Pieces
- **Open:** words over the first shot, not a card before it. Or none.
- **Name:** name, then role in the lighter weight, in the lower third on the side they face, 0.5 s after the cut, for 3 to 4 s.
- **Chapter:** same place, same size, every time.
- **End:** the last picture, dimmed or already dark, then name and one action. Leave it alone for 2 s.
- **Captions:** `joedit guide video` and `graphics`. Two to six words at a time, breaking at phrases, clear of mouths and names.

In film.json: `"type": {"font", "weight", "size"}` for the film (`size` is a fraction of the short side), and `"text": {"words", "place"}` on a shot. For type that does something, draw it:
```js
// one line that settles in from behind an edge, then stays still
export default function draw(ctx, t, info) {
  const { width: w, height: h } = info
  const size = h * 0.11, x = w * 0.08, y = h * 0.62
  const rise = 1 - info.ease(info.clamp(t / 0.45))
  ctx.save()
  ctx.beginPath(); ctx.rect(0, y, w, size * 1.6); ctx.clip()
  info.text(ctx, "Open from five", x, y + rise * size * 1.6, { size, font: "Playfair Display", weight: 700, color: "#FFF6E8" })
  ctx.restore()
}
```
`joedit graphics canvas line.mjs line.mov --duration 3 --transparent` lays over any shot; a `.png` with `--time 1` checks it first.

**Any language:** lines break where the language allows, Arabic and Hebrew run right to left, and fonts fall back for scripts they lack. Check the longest translation, not the shortest.

Related: `graphics`, `colour`, `social` (captions).
