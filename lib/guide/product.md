# product: make them want to pick it up

## Protect the real thing
A real product has an exact shape, label and colour, and a generated one will not. Build from what the user has:
1. **Their photo, cut out:** `picture cutout`, then a new place and light behind it. True label, true shape.
2. **Their 3D model:** `3d turntable`, or `scene3d` for any camera path and light you like.
3. **A model you build** in Blender for simple forms (a bottle, a box, a puck), with their label as a picture on it. Render it on plain grey from the angles you need: those are its reference pictures, and the hero shot at the end can be the model itself, with a generated, out-of-focus street or room behind it.
4. **Generated pictures** for the world around it: hands, tables, weather, splashes. Keep the product itself out of the prompt, or use
   it as a `--ref` and compare the label letter by letter.

In film.json each form of the product is a `cast` entry of its own with its own `picture`: the pair in its case, the single earbud. A shot lists only the form it shows, so the model is never asked to choose. A small part that came out wrong is one `picture edit` away, with that
part's picture as `--ref`. No photo and no model? Design one, use it everywhere, and say so in `assumed`.

Put names, numbers and claims on with `text`, never inside a generated picture. Compare the colour with the brand's `#hex` at the end.

## Light is the subject
| Material | Light it with | Avoid |
|---|---|---|
| Glass, liquid | light from behind and below, dark edges drawn by two black cards at the sides | a front light: it turns grey |
| Polished metal | one long soft strip that slides along the curve; a dark room to reflect | small lamps: they become dots |
| Matte plastic, ceramic | one large soft light at 45 degrees, a thin rim from behind | flat light from everywhere |
| Fabric, leather, paper | a low light raking across the surface, so the weave throws shadows | light from the camera's side |
| Food, drink | from behind at about 45 degrees: steam, gloss, bubbles; a white card in front | light from the front |
| Screens | the screen a little brighter than the room; put the real picture on it afterwards | a generated interface |

**The move that sells:** keep the camera nearly still and move the light. A highlight travelling along an edge for 2 s says more
about shape and finish than a full spin.

## Shots that work
| Shot | Shows | How |
|---|---|---|
| Edge of light | shape, mystery | dark, one rim, highlight slides in; 1.5 to 2.5 s |
| Macro travel | finish, material | extreme close-up, slow slide along the surface, shallow focus |
| The mechanism | why it works | the click, the pour, the hinge; locked camera, on the sound |
| In hand | size, weight | a real hand, picking it up or putting it down |
| In its place | life | where it lives, at the hour it is used, no people looking at the lens |
| Exploded or cut away | the inside | `scene3d`: the parts slide out along one axis, hold, slide back |
| The hero | all of it, at last | three-quarter, slightly below eye height, space for the name; hold 2 s |

Go from part to whole. If the first shot shows everything, there's nothing left to want. Every size jump should be big: from macro to
medium, not from medium to slightly closer.

## From one photo
```
joedit picture cutout kettle.jpg kettle.png
joedit picture generate set.png --prompt "empty dark slate kitchen counter, low window light from the left, steam in the air, out-of-focus garden behind, 85mm" --width 1920 --height 1080
joedit picture compose design.json scene.png              (the cut-out on the set)
joedit look colors scene.png                              (palette for the type)
joedit picture parallax scene.png shot.mp4 --motion dolly --duration 4
```
```json
{"width": 1920, "height": 1080, "background": "set.png", "layers": [
  {"shape": "ellipse", "gradient": ["#00000099", "#00000000"], "x": 640, "y": 840, "width": 640, "height": 90},
  {"image": "kettle.png", "x": 660, "y": 240, "width": 600, "height": 640, "fit": "contain"}]}
```
What makes a cut-out sit in a scene: the light comes from the same side, it touches something (a soft dark ellipse under it), the camera
height matches, and one grade and one grain go over both.

## In 3D
```python
sky("#0C0E10")
ground("#101316", reflect=0.35)
body = shape("cylinder", location=(0, 0, 0.6), size=1.2, material=material("#C9CDD2", metal=1, rough=0.22), bevel=0.06)
strip = bpy.data.lights.new("strip", "AREA"); strip.shape = "RECTANGLE"; strip.size, strip.size_y, strip.energy = 0.25, 3, 120
lamp = bpy.data.objects.new("strip", strip); bpy.context.collection.objects.link(lamp)
lamp.rotation_euler = (math.radians(65), 0, 0)
rim = bpy.data.lights.new("rim", "AREA"); rim.size, rim.energy = 2, 160
back = bpy.data.objects.new("rim", rim); bpy.context.collection.objects.link(back)
back.location, back.rotation_euler = (2.2, 2.4, 2.2), (math.radians(-50), 0, math.radians(-40))   # draws the far edge
keyframe(lamp, "location", {1: (-2.4, -1.6, 2.4), FRAMES: (1.6, -1.6, 2.4)})   # the highlight travels round the metal
camera(location=(0, -9, 1.3), target=(0, 0, 0.65), lens=85)
```
`rough` between 0.15 and 0.35 looks like real metal; 0 looks like computer graphics. Bevel every edge a little: real edges catch light.
Exact paint colours: `color_view("Standard")`. White studio: `--background "#FFFFFF"` on `turntable`.

## Worked: a 20 s film for a kettle
Idea: *the quietest minute of the day belongs to you.* Blue morning, one warm lamp. No voice until the end.
| s | Shot | Sound |
|---|---|---|
| 0 to 2.2 | macro, near dark: a line of light runs up a steel spout | a house asleep: fridge hum, one bird |
| 2.2 to 4 | insert: a thumb presses the switch; an amber dot | click, close and heavy |
| 4 to 7.5 | macro: first bubbles climb the inside of the steel | the hush of water starting |
| 7.5 to 10 | medium: bare feet on tiles, a jumper, the kettle small at the frame's edge | floorboard |
| 10 to 11.6 | extreme close-up: steam bends as the lid lifts (hold) | the boil arrives, and stops |
| 11.6 to 15 | close-up: the pour, backlit, one thick rope of water | the pour, and nothing else |
| 15 to 20 | hero: the kettle on the counter, window going gold, a hand takes the cup out of frame; the name | bird, cup. "Before anyone's up." |

## Where product films go wrong
| You notice | Try |
|---|---|
| it floats in a void | give it a surface, a shadow and a reason to be there |
| it spins for ten seconds | turn it 30 degrees and move the light instead |
| the label is nearly right | put the real label back with `picture compose`, or a tracked layer |
| it looks like a render | more roughness, a bevel, something imperfect: a fingerprint, a crumb, steam |
| six features in captions | film the two you can see |

Related: `picture`, `3d`, `camera`, `colour`, `ad`.
