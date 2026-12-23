# joEdit's 3D kit: short helpers for building Blender scenes in a few lines.
# Scene scripts run with everything here already imported, plus `bpy` (Blender's full Python API).
# Sizes are in meters, angles in degrees, colors are "#RRGGBB", times are frames (use seconds(s) to convert).
# Up is +Z. The front of everything is -Y: that is where the camera stands by default.
#
# A shot in five steps: build or load things (lathe, shape, blend, asset, person), put them somewhere (place, scatter,
# settle, room, backdrop), light them (rig), frame them (shoot), and animate (keyframe).
import contextlib
import io
import json
import math
import os
import random
import time

import bmesh
import bpy
import numpy as np
from mathutils import Matrix, Vector, noise

# Filled in by setup() from the render settings, so scripts can plan their animation.
FPS = 30
FRAMES = 1
WIDTH = 1920
HEIGHT = 1080
LETTERS = ""  # the folder where joEdit answers with the outlines of letters
ASSETS = ""  # folder with the installed 3D assets (joedit install 3d)
CATALOGUE = {}  # every 3D asset joEdit knows: {name: {kind, does, size, ...}} (assets.json)
used_assets = []  # the names of the assets this scene loaded, for the credits in joEdit's answer


def seconds(s):
    """Frame number at `s` seconds (frames start at 1)."""
    return 1 + round(s * FPS)


def hex_color(color, alpha=1.0):
    """'#RRGGBB' (or an (r, g, b) tuple 0..1) to Blender's linear RGBA."""
    if not isinstance(color, str):
        return (*color[:3], alpha)
    value = color.lstrip("#")
    srgb = [int(value[i : i + 2], 16) / 255 for i in (0, 2, 4)]
    # Blender works in linear light; hex colors are sRGB.
    linear = [c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4 for c in srgb]
    return (*linear, alpha)


# ---------- the scene ----------


def clear():
    """Remove every object, material and light, for a clean start."""
    for obj in list(bpy.data.objects):
        bpy.data.objects.remove(obj, do_unlink=True)
    for collection in (bpy.data.meshes, bpy.data.materials, bpy.data.lights, bpy.data.cameras, bpy.data.curves):
        for item in list(collection):
            collection.remove(item)


def _luminance(color):
    return 0.2126 * color[0] + 0.7152 * color[1] + 0.0722 * color[2]


# The most light a backdrop gives the scene (linear luminance): a white backdrop lights like a pale grey room, so the
# studio lights still shape the objects and a white product stays visible against it.
SKY_LIGHT = 0.12


def sky(color="#101014", top=None, strength=1.0):
    """Background color of the world, seen exactly as given. It also lights the scene a little (a bright backdrop
    is dimmed for that, so it never floods the scene). `top` makes a vertical gradient."""
    world = bpy.context.scene.world or bpy.data.worlds.new("World")
    bpy.context.scene.world = world
    try:
        world.use_nodes = True
    except AttributeError:
        pass  # newer Blender: worlds always use nodes
    nodes, links = world.node_tree.nodes, world.node_tree.links
    nodes.clear()
    output = nodes.new("ShaderNodeOutputWorld")
    # The camera sees the backdrop color; reflections and light come from a dimmer copy of it.
    seen = nodes.new("ShaderNodeBackground")
    seen.inputs["Strength"].default_value = strength
    lit = nodes.new("ShaderNodeBackground")
    brightest = max(_luminance(hex_color(color)), _luminance(hex_color(top)) if top else 0.0)
    lit.inputs["Strength"].default_value = strength * min(1.0, SKY_LIGHT / max(brightest, 1e-6))
    path = nodes.new("ShaderNodeLightPath")
    mix = nodes.new("ShaderNodeMixShader")
    links.new(path.outputs["Is Camera Ray"], mix.inputs["Fac"])
    links.new(lit.outputs["Background"], mix.inputs[1])
    links.new(seen.outputs["Background"], mix.inputs[2])
    links.new(mix.outputs["Shader"], output.inputs["Surface"])
    if top is None:
        seen.inputs["Color"].default_value = hex_color(color)
        lit.inputs["Color"].default_value = hex_color(color)
        return world
    # Gradient: mix the two colors by how far up the view points.
    coords = nodes.new("ShaderNodeTexCoord")
    separate = nodes.new("ShaderNodeSeparateXYZ")
    ramp = nodes.new("ShaderNodeValToRGB")
    ramp.color_ramp.elements[0].color = hex_color(color)
    ramp.color_ramp.elements[1].color = hex_color(top)
    # Z of the view direction: 0 at the horizon, 1 straight up.
    ramp.color_ramp.elements[0].position = 0.0
    ramp.color_ramp.elements[1].position = 0.45
    links.new(coords.outputs["Generated"], separate.inputs["Vector"])
    links.new(separate.outputs["Z"], ramp.inputs["Fac"])
    links.new(ramp.outputs["Color"], seen.inputs["Color"])
    links.new(ramp.outputs["Color"], lit.inputs["Color"])
    return world


def material(color="#FFFFFF", metal=0.0, rough=0.4, glow=0.0, glass=False, name=None, coat=0.0):
    """A plain surface: color, how metallic (0..1), how rough (0 mirror .. 1 matte), glow (light it gives off), glass,
    coat (0..1, a layer of clear lacquer). surface() has real-looking ones: "gold", "marble", "leather" ..."""
    mat = bpy.data.materials.new(name or f"material {color}")
    try:
        mat.use_nodes = True
    except AttributeError:
        pass
    shader = mat.node_tree.nodes.get("Principled BSDF")
    shader.inputs["Base Color"].default_value = hex_color(color)
    shader.inputs["Metallic"].default_value = metal
    shader.inputs["Roughness"].default_value = rough
    if coat:
        shader.inputs["Coat Weight"].default_value = coat
        shader.inputs["Coat Roughness"].default_value = 0.03
    if glow:
        shader.inputs["Emission Color"].default_value = hex_color(color)
        shader.inputs["Emission Strength"].default_value = glow
    if glass:
        shader.inputs["Transmission Weight"].default_value = 1.0
        shader.inputs["IOR"].default_value = 1.45
        if hasattr(mat, "use_raytrace_refraction"):
            mat.use_raytrace_refraction = True  # EEVEE: see through the glass, bent like real glass
    return mat


def _finish(obj, location, rotation, mat):
    obj.location = location
    obj.rotation_euler = [math.radians(a) for a in rotation]
    if mat is not None:
        obj.data.materials.clear()
        obj.data.materials.append(mat)
    return obj


def shape(kind="cube", location=(0, 0, 0), size=1.0, rotation=(0, 0, 0), material=None, bevel=None):
    """A basic shape: cube, sphere, cylinder, cone, torus, plane or monkey. size = its width in meters, or
    (width, depth, height). Edges are rounded a little, as real edges catch the light: bevel = how much in meters
    (0 = razor sharp; a big one makes a soft box: shape("cube", size=(2, 1, 0.8), bevel=0.3))."""
    add = {
        "cube": lambda: bpy.ops.mesh.primitive_cube_add(size=1),
        "sphere": lambda: bpy.ops.mesh.primitive_uv_sphere_add(radius=0.5, segments=96, ring_count=48),
        "cylinder": lambda: bpy.ops.mesh.primitive_cylinder_add(radius=0.5, depth=1, vertices=128),
        "cone": lambda: bpy.ops.mesh.primitive_cone_add(radius1=0.5, depth=1, vertices=128),
        "torus": lambda: bpy.ops.mesh.primitive_torus_add(major_radius=0.5, minor_radius=1 / 6, major_segments=96, minor_segments=32),
        "plane": lambda: bpy.ops.mesh.primitive_plane_add(size=1),
        "monkey": lambda: bpy.ops.mesh.primitive_monkey_add(size=1),
    }
    if kind not in add:
        raise ValueError(f"Unknown shape {kind!r}. Shapes: {', '.join(add)}")
    add[kind]()
    obj = bpy.context.active_object
    obj.name = kind
    sizes = tuple(size) if hasattr(size, "__len__") else (size, size, size)
    obj.data.transform(Matrix.Diagonal((*sizes, 1)))
    if kind == "monkey":
        obj.modifiers.new("smooth", "SUBSURF").render_levels = 3
    edged = kind in ("cube", "cylinder", "cone")
    if bevel is None:
        bevel = 0.012 * min(sizes) if edged else 0
    if bevel and edged:
        _bevel(obj, min(bevel, 0.499 * min(sizes)))
    elif kind != "plane":
        _smooth(obj)
    return _finish(obj, location, rotation, material)


def _bevel(obj, width):
    """Round the edges of an object."""
    modifier = obj.modifiers.new("bevel", "BEVEL")
    modifier.width = width
    bpy.context.view_layer.update()  # for its dimensions
    modifier.segments = 12 if width > 0.05 * max(obj.dimensions) else 4
    modifier.limit_method = "ANGLE"
    modifier.harden_normals = True
    _smooth(obj, 180)


def _smooth(obj, angle=35):
    """Smooth shading, keeping edges sharper than `angle` degrees."""
    mesh = obj.data
    mesh.polygons.foreach_set("use_smooth", [True] * len(mesh.polygons))
    if angle < 180 and hasattr(mesh, "set_sharp_from_angle"):
        mesh.set_sharp_from_angle(angle=math.radians(angle))
    mesh.update()


_asked = iter(range(1, 10**9))


def _letters(text, font, weight):
    """The outlines of a text, from joEdit (Skia knows weights, kerning and every script): lists of (x, y), 1 = the size."""
    ask = os.path.join(LETTERS, f"{next(_asked)}.ask")
    with open(ask + ".part", "w", encoding="utf8") as file:
        json.dump({"text": text, "font": font, "weight": int(weight)}, file)
    answer, until, found = ask[:-4] + ".json", time.time() + 60, None
    while found is None:
        try:
            if os.path.exists(ask + ".part"):
                os.replace(ask + ".part", ask)
            with open(answer, encoding="utf8") as file:
                found = json.load(file)
        except OSError:  # no answer yet (or, on Windows, a virus scanner is looking at the file)
            if time.time() > until:
                raise RuntimeError("joEdit did not answer with the letters.") from None
            time.sleep(0.005)
    if "error" in found:
        raise ValueError(found["error"])
    return found["lines"]


def text3d(text, size=1.0, depth=0.15, bevel=0.02, font="Montserrat", material=None, location=(0, 0, 0), rotation=(90, 0, 0), weight=700):
    """Solid 3D letters in any script, centered on `location`, standing up and facing the camera (-Y) by default.
    font: joEdit's "Montserrat", "Bebas Neue", "Inter", "Playfair Display", "JetBrains Mono", a font installed on this
    computer, or a .ttf/.otf path. weight: 100 (hairline) .. 900 (black), for fonts that have weights. "\\n" starts a line."""
    curve = bpy.data.curves.new("text", type="CURVE")
    curve.dimensions = "2D"
    curve.fill_mode = "BOTH"
    # Fonts have tiny back-and-forth steps and specks in their outlines, which a bevel turns into long spikes (Bebas
    # Neue's "A", hand-drawn fonts): steps smaller than the bevel are merged, specks dropped.
    tolerance = max(0.004 * size, 0.6 * bevel)
    for given in _letters(text, font, weight):
        line = _clean_line([Vector((x * size, y * size)) for x, y in given], tolerance)
        xs, ys = [p.x for p in line], [p.y for p in line]
        if len(line) < 3 or (max(xs) - min(xs) < 2 * tolerance and max(ys) - min(ys) < 2 * tolerance):
            continue  # a speck
        spline = curve.splines.new("POLY")
        spline.points.add(len(line) - 1)
        spline.points.foreach_set("co", [n for p in line for n in (p.x, p.y, 0, 1)])
        spline.use_cyclic_u = True
        spline.use_smooth = False
    curve.extrude = depth / 2
    curve.bevel_depth, curve.offset = bevel, -0.7 * bevel  # the bevel grows inwards, so letters keep their gaps
    curve.bevel_resolution = 4
    obj = bpy.data.objects.new("text", curve)
    bpy.context.scene.collection.objects.link(obj)
    obj = _baked(obj)
    _smooth(obj, 30)
    return _finish(obj, location, rotation, material)


def _clean_line(line, tolerance):
    """A closed outline (a list of 2D points) without points closer than `tolerance` to the one before, without
    points where it turns straight back, and with sharp corners (turning more than 150 degrees) cut off flat."""

    def turn(i):
        coming, going = line[i] - line[i - 1], line[(i + 1) % len(line)] - line[i]
        return coming.angle(going) if coming.length > 1e-12 and going.length > 1e-12 else math.pi

    changed = True
    while changed and len(line) >= 3:
        changed = False
        kept = [line[0]]
        for point in line[1:]:
            if (point - kept[-1]).length >= tolerance:
                kept.append(point)
        if len(kept) > 1 and (kept[-1] - kept[0]).length < tolerance:
            kept.pop()
        changed = len(kept) != len(line)
        line = kept
        if len(line) < 3:
            break
        straight_back = [i for i in range(len(line)) if turn(i) > math.radians(175)]
        if straight_back:
            del line[straight_back[0]]
            changed = True
    if len(line) < 3:
        return line
    blunted = []
    for i, point in enumerate(line):
        if turn(i) < math.radians(150):
            blunted.append(point)
            continue
        before, after = line[i - 1], line[(i + 1) % len(line)]
        blunted.append(point + (before - point).normalized() * tolerance / 2)
        blunted.append(point + (after - point).normalized() * tolerance / 2)
    return blunted


def load(path, size=2.0, location=(0, 0, 0)):
    """Import a model (.glb .gltf .obj .fbx .stl .ply), scale it to `size` meters across,
    and stand it on the ground at `location`. Returns one object that holds all its parts (move/rotate that)."""
    path = os.path.abspath(path)
    before = set(bpy.data.objects)
    kind = path.lower().rsplit(".", 1)[-1]
    ops = bpy.ops
    importers = {"glb": ops.import_scene.gltf, "gltf": ops.import_scene.gltf, "obj": ops.wm.obj_import, "fbx": ops.import_scene.fbx, "stl": ops.wm.stl_import, "ply": ops.wm.ply_import}
    if kind not in importers:
        raise ValueError(f"Can't load .{kind} models. Use .glb, .gltf, .obj, .fbx, .stl or .ply")
    with contextlib.redirect_stdout(io.StringIO()):  # its log is not the script's output
        importers[kind](filepath=path)
    parts = [o for o in bpy.data.objects if o not in before]
    holder = bpy.data.objects.new("model", None)
    bpy.context.scene.collection.objects.link(holder)
    for part in parts:
        if part.parent is None:
            part.parent = holder
    # Measure the model, then center it and put its bottom on the ground.
    bpy.context.view_layer.update()
    corners = [part.matrix_world @ Vector(c) for part in parts if part.type == "MESH" for c in part.bound_box]
    if corners:
        low = Vector([min(c[i] for c in corners) for i in range(3)])
        high = Vector([max(c[i] for c in corners) for i in range(3)])
        scale = size / max(max(high - low), 1e-6)
        holder.scale = (scale, scale, scale)
        center = (low + high) / 2
        holder.location = Vector(location) - Vector((center.x, center.y, low.z)) * scale
    return holder


def ground(color="#1A1A1F", size=60, reflect=0.0, shadow_only=False):
    """A floor at height 0. reflect 0..1 makes it glossy. shadow_only shows only shadows (for see-through renders).
    A light floor glows a little, like a lit studio backdrop, so it still looks its color under the dimmed sky."""
    bpy.ops.mesh.primitive_plane_add(size=size)
    floor = bpy.context.active_object
    floor.name = "ground"
    glow = 0.95 * max(0.0, 1 - SKY_LIGHT / max(_luminance(hex_color(color)), 1e-6))
    floor.data.materials.append(material(color, rough=1 - 0.9 * reflect, glow=glow, name="ground"))
    if shadow_only:
        floor.is_shadow_catcher = True
    return floor


LIGHT_STYLES = {
    # (key, fill, rim) strengths in watts, and the key light's color temperature feel.
    "soft": (600, 250, 300, "#FFF4E8"),
    "bright": (1000, 500, 400, "#FFFFFF"),
    "dramatic": (900, 40, 700, "#FFE2C4"),
    "sunset": (800, 120, 600, "#FFB070"),
    "cool": (700, 200, 500, "#DDE8FF"),
}


def studio_light(style="soft", strength=1.0, target=(0, 0, 0)):
    """Three soft lights (key, fill, rim) around `target`. Styles: soft, bright, dramatic, sunset, cool."""
    if style not in LIGHT_STYLES:
        raise ValueError(f"Unknown light style {style!r}. Styles: {', '.join(LIGHT_STYLES)}")
    key, fill, rim, warm = LIGHT_STYLES[style]
    lights = []
    for name, power, place, size, color in (
        ("key", key, (-4, -4, 5), 3, warm),
        ("fill", fill, (5, -3, 2), 4, "#FFFFFF"),
        ("rim", rim, (0, 5, 4), 2, "#FFFFFF"),
    ):
        data = bpy.data.lights.new(name, "AREA")
        data.energy = power * strength
        data.size = size
        data.color = hex_color(color)[:3]
        light = bpy.data.objects.new(name, data)
        bpy.context.scene.collection.objects.link(light)
        light.location = Vector(target) + Vector(place)
        _aim(light, target)
        lights.append(light)
    return lights


def _aim(obj, target):
    direction = Vector(target) - obj.location
    obj.rotation_euler = direction.to_track_quat("-Z", "Y").to_euler()


def camera(location=(0, -8, 2), target=(0, 0, 0.5), lens=50):
    """The camera, aimed at `target`. lens in mm: 24 wide, 50 normal, 85+ close-up."""
    data = bpy.data.cameras.new("camera")
    data.lens = lens
    cam = bpy.data.objects.new("camera", data)
    bpy.context.scene.collection.objects.link(cam)
    cam.location = location
    # A "track to" constraint keeps it aimed at the target even while it moves.
    aim = bpy.data.objects.new("camera target", None)
    bpy.context.scene.collection.objects.link(aim)
    aim.location = target
    constraint = cam.constraints.new("TRACK_TO")
    constraint.target = aim
    constraint.track_axis = "TRACK_NEGATIVE_Z"
    constraint.up_axis = "UP_Y"
    bpy.context.scene.camera = cam
    return cam


def orbit_camera(target=(0, 0, 0.5), radius=8, height=2, turns=1.0, start=-90, lens=50, frames=None):
    """A camera circling `target` over the whole render (or `frames` frames). turns 1 = full circle, which loops: the
    frame after the last is the first again. A part of a circle ends exactly on its last frame."""
    cam = camera(target=target, lens=lens)
    frames = frames or FRAMES
    steps = frames if turns and turns == int(turns) else max(1, frames - 1)
    for frame in range(1, frames + 1):
        angle = math.radians(start + 360 * turns * (frame - 1) / steps)
        cam.location = (target[0] + radius * math.cos(angle), target[1] + radius * math.sin(angle), height)
        cam.keyframe_insert("location", frame=frame)
    _linear(cam)
    return cam


def keyframe(obj, prop, keys, ease=True):
    """Animate a property: keyframe(cube, "location", {1: (0, 0, 0), seconds(2): (0, 0, 3)}).
    Rotation values are in degrees. ease=False moves at a constant speed."""
    for frame, value in keys.items():
        if prop == "rotation_euler":
            value = [math.radians(v) for v in value]
        setattr(obj, prop, value)
        obj.keyframe_insert(prop, frame=frame)
    if not ease:
        _linear(obj)
    return obj


def _linear(obj):
    action = obj.animation_data and obj.animation_data.action
    if not action:
        return
    curves = getattr(action, "fcurves", None)
    if curves is None:  # Blender 5: curves live in layered "channelbags"
        curves = [c for layer in action.layers for strip in layer.strips for bag in strip.channelbags for c in bag.fcurves]
    for curve in curves:
        for point in curve.keyframe_points:
            point.interpolation = "LINEAR"


# ---------- measuring ----------


def parts(thing):
    """Every visible solid of a thing (an object with what is parented to it, or a list of things)."""
    if isinstance(thing, (list, tuple, set)):
        return [part for one in thing for part in parts(one)]
    family = [thing, *thing.children_recursive]
    return [o for o in family if o.type in ("MESH", "CURVE", "FONT", "SURFACE") and not o.hide_render and not _is_copies(o)]


def _is_copies(obj):
    """Part of scatter() or droplets(): the sheet that holds the copies, or the original they are made from."""
    return obj.instance_type != "NONE" or bool(obj.parent and obj.parent.instance_type != "NONE")


def _corners(thing):
    bpy.context.view_layer.update()
    graph = bpy.context.evaluated_depsgraph_get()
    found = []
    for part in parts(thing):
        ready = part.evaluated_get(graph)
        found += [ready.matrix_world @ Vector(corner) for corner in ready.bound_box]
    if not found:
        raise ValueError("Nothing to measure: this has no visible solid parts.")
    return found


def bounds(thing):
    """The box around a thing, as it is now: (lowest corner, highest corner) in meters."""
    corners = _corners(thing)
    # The box of a thing that is turned is bigger than the thing: measure its real corners.
    turned = [part for part in parts(thing) if any(0.001 < abs(v) < 0.999 for row in part.matrix_world.to_3x3().normalized() for v in row)]
    if turned:
        straight = [part for part in parts(thing) if part not in turned]
        points = _points(turned)
        corners = [Vector(points.min(axis=0)), Vector(points.max(axis=0))] + (_corners(straight) if straight else [])
    return Vector([min(c[i] for c in corners) for i in range(3)]), Vector([max(c[i] for c in corners) for i in range(3)])


def size_of(thing):
    """(width, depth, height) of a thing in meters."""
    low, high = bounds(thing)
    return high - low


def stage(thing):
    """Mark a thing as part of the set (like ground, backdrop and room): it is not a subject to light or frame."""
    for part in thing if isinstance(thing, (list, tuple)) else [thing]:
        part["stage"] = True
    return thing


def _root(obj):
    while obj.parent:
        obj = obj.parent
    return obj


def _is_stage(obj):
    return bool(obj.get("stage") or _root(obj).get("stage")) or obj.name.startswith("ground")


_subject = None


def subject(thing):
    """Say what the shot is about: rig() lights it, shoot() frames it, and the mask pass shows it. Without this, it is
    everything that is not part of the set."""
    global _subject
    _subject = thing
    return thing


def _subject_or_all(thing=None):
    if thing is not None:
        return thing
    if _subject is not None:
        return _subject
    things = _everything()
    if not things:
        raise ValueError("There is nothing to light or frame yet: make the subject before calling rig() or shoot().")
    return things


def _everything():
    """All things that are not part of the set."""
    return [o for o in bpy.context.scene.objects if o.parent is None and not _is_stage(o) and parts(o)]


def group(things, name="group"):
    """Join separate parts into one thing, held by its middle at its lowest point: moving or turning the answer moves
    them all, and the placement checks see one thing."""
    low, high = bounds(things)
    holder = _empty(name, ((low.x + high.x) / 2, (low.y + high.y) / 2, low.z))
    bpy.context.view_layer.update()
    for thing in things:
        thing = _root(thing)
        if thing is not holder:
            thing.parent = holder
            thing.matrix_parent_inverse = holder.matrix_world.inverted()
    return holder


def _empty(name, location=(0, 0, 0)):
    empty = bpy.data.objects.new(name, None)
    bpy.context.scene.collection.objects.link(empty)
    empty.location = location
    return empty


# ---------- modelling ----------
# What makes a modelled thing look bought instead of built: real proportions, round edges, more than one material,
# and small parts (a seam, a ring, a label, a cap).


def _mesh(name, verts, faces, material=None):
    mesh = bpy.data.meshes.new(name)
    mesh.from_pydata([tuple(v) for v in verts], [], faces)
    mesh.validate()
    obj = bpy.data.objects.new(name, mesh)
    bpy.context.scene.collection.objects.link(obj)
    if material:
        mesh.materials.append(material)
    return obj


def _curve_through(points, smooth, steps=10, straight=False):
    """Points along a smooth line through `points` (Catmull-Rom). A point given twice in a row stays a corner. straight:
    x never goes past its two neighbors, so the straight side of a can does not bulge between its curved ends."""
    points = [Vector(p) for p in points]
    if not smooth:
        return points
    line = [points[0]]
    for i in range(len(points) - 1):
        a, b = points[i], points[i + 1]
        if (b - a).length < 1e-9:
            continue
        before = points[i - 1] if i > 0 else a
        after = points[i + 2] if i + 2 < len(points) else b
        # Centripetal knots: no loops or overshoot, whatever the spacing of the points.
        gaps = [max((q - p).length, 1e-9) ** 0.5 for p, q in ((before, a), (a, b), (b, after))]
        start = b - a if (a - before).length < 1e-9 else ((a - before) / gaps[0] - (b - before) / (gaps[0] + gaps[1]) + (b - a) / gaps[1]) * gaps[1]
        end = b - a if (after - b).length < 1e-9 else ((b - a) / gaps[1] - (after - a) / (gaps[1] + gaps[2]) + (after - b) / gaps[2]) * gaps[1]
        if straight:
            across = b.x - a.x
            for tangent in (start, end):
                tangent.x = min(max(tangent.x, min(0, 3 * across)), max(0, 3 * across))
        for step in range(1, steps + 1):
            t = step / steps
            line.append(a * (2 * t**3 - 3 * t**2 + 1) + start * (t**3 - 2 * t**2 + t) + b * (3 * t**2 - 2 * t**3) + end * (t**3 - t**2))
    return line


_vessels = {}  # name of a lathe() object with a wall: the profile of its inside, for fill()


def lathe(profile, material=None, wall=0.0, smooth=True, location=(0, 0, 0), name="turned"):
    """Anything round: bottles, jars, cups, cans, lamps, knobs, wheels. profile: (radius, height) points from the bottom
    up, joined by a smooth line; give a point twice for a sharp corner. Start at radius 0 for a closed bottom, end at
    radius 0 for a closed top. wall: how thick the side is in meters, which makes it hollow and open at the top (glass
    needs this; fill() then pours a drink in).
    lathe([(0, 0), (0.035, 0), (0.035, 0), (0.038, 0.01), (0.038, 0.13), (0.014, 0.17), (0.014, 0.2)], surface("glass"), wall=0.002)"""
    line = [Vector((max(p.x, 0.0), p.y)) for p in _curve_through([(r, h) for r, h in profile], smooth, straight=True)]
    if wall:
        # The inside: every point moved `wall` inwards, square to the line; the floor stays closed.
        inner = []
        for i, point in enumerate(line):
            along = line[min(i + 1, len(line) - 1)] - line[max(i - 1, 0)]
            if along.length < 1e-9:
                continue
            inward = Vector((-along.y, along.x)).normalized()
            moved = point + inward * wall
            if point.x < 1e-6:
                moved = Vector((0, point.y + wall))
            if moved.x >= 0 and (not inner or (moved - inner[-1]).length > wall * 0.05):
                inner.append(moved)
        rim = [(line[-1] + inner[-1]) / 2 + (line[-1] - line[-2]).normalized() * wall * 0.35]
        whole = line + rim + inner[::-1]
    else:
        whole = line
    obj = _turned(name, whole, material)
    if wall:
        _vessels[obj.name] = inner
    obj.location = location
    return obj


def _turned(name, line, material, steps=160):
    verts, faces, before = [], [], None
    for point in line:
        if point.x < 1e-6:
            ring = [len(verts)]
            verts.append((0, 0, point.y))
        else:
            ring = list(range(len(verts), len(verts) + steps))
            verts += [(point.x * math.sin(2 * math.pi * k / steps), -point.x * math.cos(2 * math.pi * k / steps), point.y) for k in range(steps)]
        if before and len(before) + len(ring) > 2:
            for k in range(steps):
                n = (k + 1) % steps
                if len(before) == 1:
                    faces.append((before[0], ring[n], ring[k]))
                elif len(ring) == 1:
                    faces.append((before[k], before[n], ring[0]))
                else:
                    faces.append((before[k], before[n], ring[n], ring[k]))
        before = ring
    obj = _mesh(name, verts, faces, material)
    _smooth(obj, 40)
    return obj


def fill(vessel, level=0.7, material=None):
    """Pour a liquid into a lathe() made with a wall, up to `level` (0..1) of its inside height. material: from
    surface("liquid", "#B5651D"), the default is water."""
    inner = _vessels.get(vessel.name)
    if not inner:
        raise ValueError("fill() needs a hollow vessel: a lathe() with wall=0.002 or so.")
    top = inner[0].y + (inner[-1].y - inner[0].y) * min(max(level, 0.02), 1)
    # A hair wider than the inside, so glass and liquid share one surface and light bends as it does in a real glass.
    line = [Vector((p.x * 1.004, p.y - (0.0004 * vessel.dimensions.z if i == 0 else 0))) for i, p in enumerate(inner) if p.y <= top]
    line.append(Vector((line[-1].x, top)))
    line.append(Vector((0, top)))
    liquid = _turned("liquid", line, material or surface("water"))
    liquid.parent = vessel
    return liquid


def outline(points, depth=0.1, bevel=None, smooth=False, holes=(), material=None, location=(0, 0, 0), rotation=(90, 0, 0)):
    """A flat shape cut out of a sheet `depth` thick: logos, brackets, phone bodies, leaves. points: (x, y) around its
    edge, joined smoothly with smooth=True; holes: more such lists. It stands facing the camera, like text3d()."""
    curve = bpy.data.curves.new("outline", type="CURVE")
    curve.dimensions, curve.fill_mode = "2D", "BOTH"
    for loop in (points, *holes):
        line = _curve_through([*loop, loop[0]], smooth)[:-1] if smooth else [Vector(p) for p in loop]
        spline = curve.splines.new("POLY")
        spline.points.add(len(line) - 1)
        for target, point in zip(spline.points, line):
            target.co = (point.x, point.y, 0, 1)
        spline.use_cyclic_u = True
    bevel = 0.08 * depth if bevel is None else bevel
    curve.extrude = max(depth / 2 - bevel, 0)
    curve.bevel_depth, curve.bevel_resolution = bevel, 4
    obj = bpy.data.objects.new("outline", curve)
    bpy.context.scene.collection.objects.link(obj)
    return _finish(obj, location, rotation, material)


def tube(points, radius=0.01, material=None, smooth=True, closed=False):
    """A round tube through 3D points: cables, handles, straps, pipes, neon signs, wire stands."""
    line = _curve_through([*points, points[0]] if closed else points, smooth)
    curve = bpy.data.curves.new("tube", type="CURVE")
    curve.dimensions = "3D"
    curve.bevel_depth, curve.bevel_resolution, curve.use_fill_caps = radius, 8, True
    spline = curve.splines.new("POLY")
    line = line[:-1] if closed else line
    spline.points.add(len(line) - 1)
    for target, point in zip(spline.points, line):
        target.co = (*point, 1)
    spline.use_cyclic_u, spline.use_smooth = closed, True
    obj = bpy.data.objects.new("tube", curve)
    bpy.context.scene.collection.objects.link(obj)
    if material:
        curve.materials.append(material)
    return obj


def _baked(obj):
    """The object as a plain mesh of its own: modifiers, curves and scale made real."""
    bpy.context.view_layer.update()
    graph = bpy.context.evaluated_depsgraph_get()
    mesh = bpy.data.meshes.new_from_object(obj.evaluated_get(graph), depsgraph=graph)
    mesh.transform(obj.matrix_world)
    made = bpy.data.objects.new(obj.name, mesh)
    bpy.context.scene.collection.objects.link(made)
    bpy.data.objects.remove(obj, do_unlink=True)
    return made


def _joined(things, name):
    """Several objects as one mesh (their materials kept)."""
    solids = [_baked(part) for part in parts(things)]
    if len(solids) > 1:
        with bpy.context.temp_override(active_object=solids[0], selected_editable_objects=solids, selected_objects=solids):
            bpy.ops.object.join()
    solids[0].name = name
    return solids[0]


def blend(things, soft=0.03, material=None, detail=160, name="blend"):
    """Melt overlapping shapes into one moulded body, as if made of clay: earbuds, handles, toys, creatures, bodywork.
    soft: how far the joins are smoothed, as a share of its size. detail: how fine it is (more is slower)."""
    body = _joined(things, name)
    size = max(body.dimensions)
    remesh = body.modifiers.new("melt", "REMESH")
    remesh.mode, remesh.voxel_size, remesh.use_smooth_shade = "VOXEL", size / detail, True
    smooth = body.modifiers.new("soft", "SMOOTH")
    smooth.factor, smooth.iterations = 0.5, max(2, round((soft * detail) ** 2 / 2))
    body = _baked(body)
    body.data.materials.clear()
    if material:
        body.data.materials.append(material)
    _smooth(body, 180)
    return body


def cut(obj, cutter, bevel=0.0):
    """Cut one shape out of another (a slot, a hole, a seam). The cutter disappears. bevel rounds the new edges."""
    cutter = _joined([cutter], "cutter")
    boolean = obj.modifiers.new("cut", "BOOLEAN")
    boolean.operation, boolean.object, boolean.solver = "DIFFERENCE", cutter, "EXACT"
    bpy.context.view_layer.update()
    graph = bpy.context.evaluated_depsgraph_get()
    mesh = bpy.data.meshes.new_from_object(obj.evaluated_get(graph), depsgraph=graph)
    obj.modifiers.clear()  # the shape itself is cut now, so the script's name for it stays good
    obj.data = mesh
    bpy.data.objects.remove(cutter, do_unlink=True)
    if bevel:
        _bevel(obj, bevel)
    else:
        _smooth(obj)
    return obj


def label(on, picture=None, text=None, width=None, height=None, up=0.5, angle=0, font="Montserrat", weight=600, material=None, lift=0.0004):
    """Print on a thing, following its curve: a picture (a .png label, its see-through parts stay clear) or text (font
    and weight as in text3d). up: how high its middle sits (0 bottom .. 1 top), angle: degrees around the thing (0 = front),
    width in meters (default 70% of the thing's). material: what text is printed in (default ink)."""
    if (picture is None) == (text is None):
        raise ValueError("label() needs a picture or a text (one of them).")
    # The biggest part carries the label: on a mug that is the mug, not the mug with its handle.
    body = max(parts(on), key=lambda part: size_of([part])[0] * size_of([part])[2])
    low, high = bounds([body])
    middle, size = (low + high) / 2, high - low
    width = width or 0.7 * size.x
    turn = Matrix.Rotation(math.radians(angle), 4, "Z")
    if picture:
        image = bpy.data.images.load(os.path.abspath(picture), check_existing=True)
        height = height or width * image.size[1] / max(image.size[0], 1)
        steps = 64
        flat = [((i / steps - 0.5) * width, (j / steps - 0.5) * height) for j in range(steps + 1) for i in range(steps + 1)]
        faces = [(j * (steps + 1) + i, j * (steps + 1) + i + 1, (j + 1) * (steps + 1) + i + 1, (j + 1) * (steps + 1) + i) for j in range(steps) for i in range(steps)]
        obj = _mesh("label", [(x, 0, y) for x, y in flat], faces, _picture_material(image, material))
        uv = obj.data.uv_layers.new(name="label")
        for loop in obj.data.loops:
            x, y = flat[loop.vertex_index]
            uv.data[loop.index].uv = (x / width + 0.5, y / height + 0.5)
    else:
        obj = text3d(text, size=1.0, depth=0.002, bevel=0.0, font=font, weight=weight, rotation=(0, 0, 0), material=material or surface("ink"))
        obj.name = "label"
        across, tall = obj.dimensions.x, obj.dimensions.y
        scale = (height / tall) if height else width / across
        # Keep one flat side of the letters, cut into strips that can follow a curve.
        flat = bmesh.new()
        flat.from_mesh(obj.data)
        bmesh.ops.delete(flat, geom=[f for f in flat.faces if f.normal.z < 0.9], context="FACES")
        bmesh.ops.triangulate(flat, faces=flat.faces)
        for axis, length in ((0, across), (1, tall)):
            cuts = max(4, round(60 * length / across))
            for i in range(1, cuts):
                at, square = [0, 0, 0], [0, 0, 0]
                at[axis], square[axis] = length * (i / cuts - 0.5), 1
                bmesh.ops.bisect_plane(flat, geom=[*flat.verts, *flat.edges, *flat.faces], plane_co=at, plane_no=square)
        for vertex in flat.verts:
            vertex.co = (vertex.co.x * scale, 0, vertex.co.y * scale)
        flat.to_mesh(obj.data)
        flat.free()
    # Push every point straight at the thing until it touches, then lift it a hair.
    graph = bpy.context.evaluated_depsgraph_get()
    solids = [part.evaluated_get(graph) for part in parts(on)]
    reach = size.length * 2
    missed = 0
    heading = turn @ Vector((0, 1, 0))
    for vertex in obj.data.vertices:
        start = Vector((middle.x, middle.y, low.z + up * size.z)) + turn @ Vector((vertex.co.x, -reach, vertex.co.z))
        hit = _first_hit(solids, start, heading)
        missed += hit is None
        vertex.co = hit[0] - heading * lift if hit else start + heading * reach
    if missed:
        bpy.data.objects.remove(obj, do_unlink=True)
        raise ValueError(f"The label ({width:.3f} m wide) reaches past the edge of the thing ({size.x:.3f} x {size.z:.3f} m seen from the front). Make width smaller or move it with up/angle.")
    _smooth(obj, 180)
    obj.parent = on
    obj.matrix_parent_inverse = on.matrix_world.inverted()
    return obj


def _first_hit(solids, start, heading):
    """Where a ray first meets one of these evaluated objects: (point, normal, object) or None."""
    best = None
    for solid in solids:
        back = solid.matrix_world.inverted()
        inside = back.to_3x3() @ heading
        found, point, normal, _ = solid.ray_cast(back @ start, inside)
        if found:
            point = solid.matrix_world @ point
            far = (point - start).length
            if best is None or far < best[0]:
                best = (far, point, (solid.matrix_world.to_3x3().inverted().transposed() @ normal).normalized(), solid)
    return best and best[1:]


def _picture_material(image, like=None):
    """A print of a picture (its see-through parts stay clear) on the surface of `like` (default: satin paper)."""
    mat = like.copy() if like else material("#FFFFFF", rough=0.35, name="print")
    nodes, links = mat.node_tree.nodes, mat.node_tree.links
    shader = nodes.get("Principled BSDF")
    texture = nodes.new("ShaderNodeTexImage")
    texture.image, texture.extension = image, "CLIP"
    links.new(texture.outputs["Color"], shader.inputs["Base Color"])
    links.new(texture.outputs["Alpha"], shader.inputs["Alpha"])
    return mat


def screen(picture, width=0.3, glow=1.0, location=(0, 0, 0), rotation=(90, 0, 0)):
    """A lit display showing a picture: phone and laptop screens, signs, posters in light boxes."""
    image = bpy.data.images.load(os.path.abspath(picture), check_existing=True)
    height = width * image.size[1] / max(image.size[0], 1)
    obj = _mesh("screen", [(-width / 2, -height / 2, 0), (width / 2, -height / 2, 0), (width / 2, height / 2, 0), (-width / 2, height / 2, 0)], [(0, 1, 2, 3)])
    uv = obj.data.uv_layers.new(name="screen")
    for loop, place in zip(uv.data, ((0, 0), (1, 0), (1, 1), (0, 1))):
        loop.uv = place
    mat = material("#000000", rough=0.08, name="screen")
    texture = mat.node_tree.nodes.new("ShaderNodeTexImage")
    texture.image = image
    shader = mat.node_tree.nodes.get("Principled BSDF")
    mat.node_tree.links.new(texture.outputs["Color"], shader.inputs["Emission Color"])
    shader.inputs["Emission Strength"].default_value = glow
    return _finish(obj, location, rotation, mat)


# ---------- surfaces ----------

# Real-looking surfaces, made by the program (nothing to install). Roughness is never the same everywhere: that, and a
# fine bump, is most of what separates a photographed surface from a computed one.
#   color, metal, rough (from, to), and optional: grain (size of the roughness pattern in m), bump (depth in m),
#   coat, glass, ior, soft (light goes in, like skin and wax), sheen (cloth), pattern (marble, wood, brushed, weave).
SURFACES = {
    "gold": dict(color="#FFC860", metal=1, rough=(0.15, 0.2)),
    "rose_gold": dict(color="#EFB09A", metal=1, rough=(0.16, 0.22)),
    "brass": dict(color="#D8AE5E", metal=1, rough=(0.22, 0.32)),
    "copper": dict(color="#E8926A", metal=1, rough=(0.18, 0.28)),
    "chrome": dict(color="#E4E6E8", metal=1, rough=(0.02, 0.05)),
    "steel": dict(color="#B9BCC0", metal=1, rough=(0.22, 0.3)),
    "aluminium": dict(color="#D5D7DA", metal=1, rough=(0.3, 0.4), grain=0.0006, bump=0.000004),
    "brushed_steel": dict(color="#C2C4C7", metal=1, rough=(0.22, 0.42), pattern="brushed"),
    "black_metal": dict(color="#15161A", metal=1, rough=(0.28, 0.42)),
    "gloss_plastic": dict(color="#F2F2F0", rough=(0.12, 0.2), coat=0.6),
    "soft_touch": dict(color="#1B1C20", rough=(0.5, 0.62), grain=0.0005, bump=0.000008),
    "rubber": dict(color="#141416", rough=(0.62, 0.8), grain=0.0008, bump=0.00001),
    "lacquer": dict(color="#0A0A0C", rough=(0.25, 0.3), coat=1),
    "car_paint": dict(color="#8E1218", metal=0.55, rough=(0.3, 0.38), coat=1),
    "ink": dict(color="#101012", rough=(0.4, 0.5)),
    "foil": dict(color="#E9C98A", metal=1, rough=(0.22, 0.32)),
    "glass": dict(color="#FFFFFF", rough=(0, 0), glass=1, ior=1.5),
    "dark_glass": dict(color="#2B1A10", rough=(0, 0), glass=1, ior=1.5),
    "frosted_glass": dict(color="#FFFFFF", rough=(0.28, 0.4), glass=1, ior=1.45),
    "crystal": dict(color="#FFFFFF", rough=(0, 0), glass=1, ior=1.6, dispersion=0.4),
    "water": dict(color="#FFFFFF", rough=(0, 0), glass=1, ior=1.333),
    "liquid": dict(color="#C8752A", rough=(0, 0), glass=1, ior=1.35),
    "ice": dict(color="#EAF6FF", rough=(0.03, 0.3), glass=1, ior=1.31, grain=0.03, bump=0.0006),
    "ceramic": dict(color="#F1EEE8", rough=(0.1, 0.2), coat=0.5, grain=0.03, bump=0.00006),
    "clay": dict(color="#B5684A", rough=(0.75, 0.95), grain=0.002, bump=0.0001),
    "paper": dict(color="#F3EFE6", rough=(0.75, 0.9), grain=0.0008, bump=0.00001),
    "skin": dict(color="#D9A184", rough=(0.38, 0.55), soft=0.25, grain=0.0012, bump=0.00003),
    "wax": dict(color="#EFE3C8", rough=(0.35, 0.5), soft=0.6, grain=0.01, bump=0.00005),
    "leather": dict(color="#5A3220", rough=(0.38, 0.62), pattern="leather", bump=0.0003, grain=0.004),
    "fabric": dict(color="#8C8A85", rough=(0.85, 1), sheen=0.3, pattern="weave", bump=0.0004, grain=0.002),
    "velvet": dict(color="#5B0F22", rough=(0.8, 1), sheen=1, grain=0.004, bump=0.00005),
    "marble": dict(color="#EDEBE7", rough=(0.06, 0.16), pattern="marble", grain=0.6, dark="#6F6C6A"),
    "black_marble": dict(color="#101012", rough=(0.05, 0.14), pattern="marble", grain=0.6, dark="#C9B48A"),
    "wood": dict(color="#A9713F", rough=(0.35, 0.55), pattern="wood", grain=0.09, dark="#5E3A1D", bump=0.0001),
    "dark_wood": dict(color="#4B2E1E", rough=(0.3, 0.5), pattern="wood", grain=0.09, dark="#1E110A", bump=0.0001),
    "concrete": dict(color="#8E8C88", rough=(0.7, 0.95), pattern="cloudy", grain=0.4, dark="#6E6C69", bump=0.0008),
    "stone": dict(color="#5E5B57", rough=(0.55, 0.9), pattern="cloudy", grain=0.12, dark="#33312F", bump=0.003),
    "wet_stone": dict(color="#26272A", rough=(0.03, 0.42), pattern="cloudy", grain=0.25, dark="#121316", bump=0.0012),
    "snow": dict(color="#F4F7FB", rough=(0.7, 0.95), soft=0.3, grain=0.05, bump=0.004),
    "sand": dict(color="#C8A97A", rough=(0.85, 1), pattern="cloudy", grain=0.02, dark="#A98A5E", bump=0.0015),
}


def surface(name, color=None, scale=1.0, rough=None):
    """A real-looking surface: one of SURFACES ("gold", "marble", "leather", "wet_stone" ...), or a scanned one by its
    asset name ("oak_veneer_01"; `joedit 3d assets texture` lists them). color changes its color, scale makes its pattern
    bigger or smaller, rough (0..1) sets how matte it is. Sizes are real: a 0.1 m cup gets a 0.1 m piece of it."""
    if name not in SURFACES:
        if CATALOGUE.get(name, {}).get("kind") == "texture":
            return _scanned(name, color, scale, rough)
        scans = ", ".join(n for n, a in CATALOGUE.items() if a["kind"] == "texture")
        raise ValueError(f"Unknown surface {name!r}. Built in: {', '.join(SURFACES)}. Scanned (joedit install 3d:<name>): {scans}")
    look = SURFACES[name]
    base = color or look["color"]
    low, high = look["rough"]
    if rough is not None:
        low, high = max(rough - 0.05, 0), min(rough + 0.05, 1)
    mat = material(base, metal=look.get("metal", 0), rough=(low + high) / 2, coat=look.get("coat", 0), name=name)
    nodes, links = mat.node_tree.nodes, mat.node_tree.links
    shader = nodes.get("Principled BSDF")

    def put(socket, value):
        if socket in shader.inputs:
            shader.inputs[socket].default_value = value

    if look.get("glass"):
        put("Transmission Weight", 1.0)
        put("IOR", look["ior"])
        put("Transmission Dispersion Scale", look.get("dispersion", 0))
        if hasattr(mat, "use_raytrace_refraction"):
            mat.use_raytrace_refraction = True
    if look.get("soft"):
        put("Subsurface Weight", look["soft"])
        put("Subsurface Radius", (1.0, 0.35, 0.2) if name == "skin" else (1, 1, 1))
        put("Subsurface Scale", 0.004)
    if look.get("sheen"):
        put("Sheen Weight", look["sheen"])
        put("Sheen Roughness", 0.4)
        put("Sheen Tint", hex_color(base))
    if high <= 0:
        return mat  # clear glass and water: nothing to vary
    grain = look.get("grain", 0.06) * scale
    where = nodes.new("ShaderNodeTexCoord").outputs["Object"]
    pattern = look.get("pattern")
    stretch = {"wood": (1, 0.06, 1), "brushed": (1, 1, 0.01)}.get(pattern)
    if stretch:
        mapping = nodes.new("ShaderNodeMapping")
        mapping.inputs["Scale"].default_value = stretch
        links.new(where, mapping.inputs["Vector"])
        where = mapping.outputs["Vector"]
    if pattern == "brushed":
        grain = 0.0015 * scale
    texture = _noise(nodes, links, where, 1 / grain, detail=8 if pattern else 4, distortion={"marble": 1.6, "wood": 0.6}.get(pattern, 0))
    links.new(_ramp(nodes, links, texture, ((0.3, (low,) * 3), (0.7, (high,) * 3))), shader.inputs["Roughness"])
    if look.get("dark"):
        light, dark = hex_color(base)[:3], hex_color(look["dark"])[:3]
        if color and name not in ("marble", "black_marble"):
            dark = tuple(c * 0.55 for c in light)
        if pattern == "marble":
            stops = ((0.0, light), (0.44, light), (0.495, dark), (0.52, light), (1.0, light))
        elif pattern == "wood":
            stops = ((0.25, dark), (0.45, light), (0.55, tuple((a + 2 * b) / 3 for a, b in zip(dark, light))), (0.75, light))
        else:
            stops = ((0.25, dark), (0.7, light))
        links.new(_ramp(nodes, links, texture, stops), shader.inputs["Base Color"])
    if look.get("bump"):
        height = texture
        if pattern == "leather":
            cells = nodes.new("ShaderNodeTexVoronoi")
            cells.inputs["Scale"].default_value = 1 / grain
            links.new(where, cells.inputs["Vector"])
            height = cells.outputs[0]
        elif pattern == "weave":
            height = _weave(nodes, links, where, 1 / grain)
        elif not pattern or pattern == "cloudy":
            height = _noise(nodes, links, where, 4 / grain, detail=6)
        _bump(nodes, links, shader, height, look["bump"] * scale)
    return mat


def _noise(nodes, links, where, scale, detail=4, distortion=0.0):
    texture = nodes.new("ShaderNodeTexNoise")
    texture.inputs["Scale"].default_value = scale
    texture.inputs["Detail"].default_value = detail
    texture.inputs["Distortion"].default_value = distortion
    links.new(where, texture.inputs["Vector"])
    return texture.outputs[0]


def _weave(nodes, links, where, scale):
    waves = []
    for direction in ("X", "Z"):
        wave = nodes.new("ShaderNodeTexWave")
        wave.bands_direction = direction
        wave.inputs["Scale"].default_value = scale / 3
        links.new(where, wave.inputs["Vector"])
        waves.append(wave.outputs[1])
    both = nodes.new("ShaderNodeMath")
    both.operation = "MULTIPLY"
    links.new(waves[0], both.inputs[0])
    links.new(waves[1], both.inputs[1])
    return both.outputs[0]


def _ramp(nodes, links, value, stops):
    """Turn a 0..1 pattern into colors: ((position, (r, g, b)), ...)."""
    ramp = nodes.new("ShaderNodeValToRGB")
    elements = ramp.color_ramp.elements
    while len(elements) < len(stops):
        elements.new(0.5)
    for element, (position, color) in zip(elements, stops):
        element.position, element.color = position, (*color, 1)
    links.new(value, ramp.inputs[0])
    return ramp.outputs[0]


def _bump(nodes, links, shader, height, depth):
    bump = nodes.new("ShaderNodeBump")
    bump.inputs["Strength"].default_value = 1.0
    bump.inputs["Distance"].default_value = depth
    links.new(height, bump.inputs["Height"])
    links.new(bump.outputs["Normal"], shader.inputs["Normal"])


def _scanned(name, color, scale, rough):
    """A photographed surface, laid on from three sides at its real size, so a thing needs no unwrapping."""
    folder = _asset_folder(name)
    across = (CATALOGUE[name].get("size") or [1.0])[0] * scale
    mat = material("#808080", name=name)
    nodes, links = mat.node_tree.nodes, mat.node_tree.links
    shader = nodes.get("Principled BSDF")
    mapping = nodes.new("ShaderNodeMapping")
    mapping.inputs["Scale"].default_value = (1 / across,) * 3
    links.new(nodes.new("ShaderNodeTexCoord").outputs["Object"], mapping.inputs["Vector"])

    def picture(kind):
        texture = nodes.new("ShaderNodeTexImage")
        texture.image = bpy.data.images.load(os.path.join(folder, kind + ".jpg"), check_existing=True)
        texture.image.colorspace_settings.name = "sRGB" if kind == "color" else "Non-Color"
        texture.projection, texture.projection_blend = "BOX", 0.25
        links.new(mapping.outputs["Vector"], texture.inputs["Vector"])
        return texture.outputs["Color"]

    base = picture("color")
    if color:
        tint = nodes.new("ShaderNodeHueSaturation")
        tint.inputs["Saturation"].default_value = 0.0
        links.new(base, tint.inputs["Color"])
        light = hex_color(color)[:3]
        base = _ramp(nodes, links, tint.outputs[0], ((0.02, tuple(c * 0.1 for c in light)), (0.5, light)))
    links.new(base, shader.inputs["Base Color"])
    if rough is None:
        links.new(picture("rough"), shader.inputs["Roughness"])
    else:
        shader.inputs["Roughness"].default_value = rough
    _bump(nodes, links, shader, picture("height"), 0.012 * across)
    return mat


# ---------- assets ----------


def _asset_folder(name):
    """The folder of an installed asset, or an error that says how to install it."""
    if name not in CATALOGUE:
        close = [n for n in CATALOGUE if any(word in n.lower() for word in _words(name))]
        raise ValueError(f"No 3D asset called {name!r}. Close: {', '.join(close[:12]) or 'none'}. Search: joedit 3d assets <words>")
    folder = os.path.join(ASSETS, name)
    if not os.path.exists(os.path.join(folder, ".installed")):
        raise ValueError(f"The 3D asset {name!r} is not installed. Run: joedit install 3d:{name}")
    if name not in used_assets:
        used_assets.append(name)
    return folder


def _words(name):
    return [word for word in name.lower().replace("-", "_").replace(" ", "_").split("_") if len(word) > 2] or [name.lower()]


_loaded = {}  # asset name: the mesh objects it came in as, to copy when it is used again


def asset(name, location=(0, 0, 0), turn=0, size=None, pieces=False):
    """A scanned or modelled thing from joEdit's catalogue, at its real size, standing on `location` (`joedit 3d assets
    chair` finds them, `joedit install 3d:<name>` adds them). turn: degrees around up. size: make its longest side this
    many meters. pieces=True answers its parts as a list (a tea set's pot and cups), to place one by one."""
    folder = _asset_folder(name)
    if CATALOGUE[name]["kind"] != "model":
        use = {"texture": f'surface("{name}")', "hdri": f'hdri("{name}")', "person": f'person("{name}")', "motion": f'person("man_suit", "{name}")'}
        raise ValueError(f"{name!r} is not a model. Use {use[CATALOGUE[name]['kind']]}.")
    if name not in _loaded:
        before = set(bpy.data.objects)
        with contextlib.redirect_stdout(io.StringIO()):  # its log is not the script's output
            bpy.ops.import_scene.gltf(filepath=os.path.join(folder, name + ".gltf"))
        new = [o for o in bpy.data.objects if o not in before]
        solids = [_baked(o) for o in new if o.type == "MESH"]
        for leftover in [o for o in bpy.data.objects if o not in before and o not in solids]:
            bpy.data.objects.remove(leftover, do_unlink=True)
        for solid in solids:
            _stand(solid)
            bpy.context.scene.collection.objects.unlink(solid)  # kept aside: only its copies are in the scene
        _loaded[name] = solids
    copies = []
    for solid in _loaded[name]:
        copy = solid.copy()
        copy["asset"] = name
        bpy.context.scene.collection.objects.link(copy)
        copies.append(copy)
    if pieces:
        return copies
    thing = copies[0]
    if len(copies) > 1:
        thing = _joined(copies, name)
        _stand(thing)
        thing["asset"] = name
    thing.name = name
    if size:
        thing.scale = (size / max(thing.dimensions),) * 3
    thing.location = location
    thing.rotation_euler = (0, 0, math.radians(turn))
    return thing


def _stand(obj):
    """Put a mesh's origin at the middle of its lowest point, leaving it where it is."""
    corners = [Vector(c) for c in obj.bound_box]
    foot = Vector(((corners[0].x + corners[6].x) / 2, (corners[0].y + corners[6].y) / 2, corners[0].z))
    obj.data.transform(Matrix.Translation(-foot))
    obj.location = obj.location + foot
    obj.data.update()


def person(name="man_suit", motion="idle", location=(0, 0, 0), facing=0, start=0.0):
    """A person with a motion: person("man_coat", "walk", (0, 3, 0)). facing: 0 looks at the camera (-Y), 90 to the
    right of the frame (+X), 180 away. start: how many seconds into the motion the shot begins. Walks and runs travel at
    their natural speed the way the person faces (answer["speed"], meters a second); every motion loops. For medium and wide shots:
    up close the face is a game character's, so keep faces small, turned away, in shade or out of focus."""
    folder = _asset_folder(name)
    if CATALOGUE[name]["kind"] != "person" or CATALOGUE.get(motion, {}).get("kind") != "motion":
        names = {kind: [n for n, a in CATALOGUE.items() if a["kind"] == kind] for kind in ("person", "motion")}
        raise ValueError(f"person() needs a person and a motion. People: {', '.join(names['person'])}. Motions: {', '.join(names['motion'])}.")
    clip = os.path.join(_asset_folder(motion), ("f" if _is_woman(name) else "m") + ".fbx")
    body = _import_fbx(os.path.join(folder, "person.fbx"))
    rig_, mesh = next(o for o in body if o.type == "ARMATURE"), [o for o in body if o.type == "MESH"]
    mover = _import_fbx(clip)
    source = next(o for o in mover if o.type == "ARMATURE")
    travel = next((o for o in mover if o.name.startswith("MotionExtractionHelper")), None)
    for obj in mesh:
        _dress(obj, folder)
    holder = _empty(name, location)
    speed = _retarget(rig_, source, travel, start)
    for obj in [o for o in mover if o.name in bpy.data.objects] + [o for o in body if o.type == "EMPTY"]:
        bpy.data.objects.remove(obj, do_unlink=True)
    for obj in [rig_, *mesh]:
        if obj.parent is None:
            obj.parent = holder
    holder.rotation_euler = (0, 0, math.radians(facing))
    holder["person"], holder["speed"] = name, speed
    bpy.context.scene.frame_set(1)
    return holder


def _is_woman(name):
    return CATALOGUE[name]["does"].startswith("woman")


def _import_fbx(path):
    before = set(bpy.data.objects)
    if hasattr(bpy.ops.wm, "fbx_import"):
        try:
            bpy.ops.wm.fbx_import(filepath=path)
        except (AttributeError, RuntimeError):
            bpy.ops.import_scene.fbx(filepath=path)
    else:
        bpy.ops.import_scene.fbx(filepath=path)
    return [o for o in bpy.data.objects if o not in before]


def _dress(obj, folder):
    """Give a person's three materials (body, head, and hair or glasses with see-through parts) their pictures."""
    for slot in obj.material_slots:
        part = next((p for p in ("body", "head", "opacity") if p in slot.material.name.lower()), "body")
        mat = material("#FFFFFF", rough=0.55 if part == "head" else 0.75, name=f"person {part}")
        nodes, links = mat.node_tree.nodes, mat.node_tree.links
        shader = nodes.get("Principled BSDF")

        def picture(kind, color=True):
            for ending in (".png", ".jpg", ".tga"):
                path = os.path.join(folder, f"{part}_{kind}{ending}")
                if os.path.exists(path):
                    texture = nodes.new("ShaderNodeTexImage")
                    texture.image = bpy.data.images.load(path, check_existing=True)
                    texture.image.colorspace_settings.name = "sRGB" if color else "Non-Color"
                    return texture
            return None

        base, normal = picture("color"), picture("normal", color=False)
        if base:
            links.new(base.outputs["Color"], shader.inputs["Base Color"])
            if part == "opacity":
                links.new(base.outputs["Alpha"], shader.inputs["Alpha"])
        if normal:
            bend = nodes.new("ShaderNodeNormalMap")
            links.new(normal.outputs["Color"], bend.inputs["Color"])
            links.new(bend.outputs["Normal"], shader.inputs["Normal"])
        if part == "head":
            shader.inputs["Subsurface Weight"].default_value = 0.12
            shader.inputs["Subsurface Radius"].default_value = (1.0, 0.35, 0.2)
            shader.inputs["Subsurface Scale"].default_value = 0.006
        slot.material = mat


def _retarget(rig_, source, travel, start):
    """Copy a motion from its own skeleton onto a person's, which has other proportions: every bone gets the same
    direction in the world, and the hips the same path, scaled by the length of the legs. Answers the travel speed (m/s)."""
    scene = bpy.context.scene
    action = source.animation_data.action
    first, last = action.frame_range
    length = max(last - first, 1)
    rate = 30.0  # the motions were recorded at 30 frames a second
    rig_.animation_data_clear()
    rig_.matrix_world = Matrix.Translation((0, 0, 0)) @ rig_.matrix_world.to_3x3().to_4x4()
    names = [b.name for b in rig_.data.bones if b.name in source.data.bones]
    rest = {b.name: b.matrix_local.copy() for b in rig_.data.bones}
    root = names[0]
    world = rig_.matrix_world.copy()
    back = world.inverted()
    turn_back = world.to_quaternion().inverted()
    leg = lambda arm: (arm.matrix_world.to_scale().x * ((arm.data.bones["Bip01 L Thigh"].head_local - arm.data.bones["Bip01 L Calf"].head_local).length + (arm.data.bones["Bip01 L Calf"].head_local - arm.data.bones["Bip01 L Foot"].head_local).length))
    reach = leg(rig_) / leg(source)
    # The motion, once: every bone's direction in the world, and where the hips are.
    samples = []
    for step in range(int(length) + 1):
        scene.frame_set(int(first) + step)
        placed = source.matrix_world
        hips = (placed @ source.pose.bones[root].matrix).translation
        path = travel.matrix_world.translation.copy() if travel else Vector((0, 0, 0))
        samples.append(({n: (placed @ source.pose.bones[n].matrix).to_quaternion() for n in names}, hips - Vector((path.x, path.y, 0)), Vector((path.x, path.y, 0))))
    stride = samples[-1][2] - samples[0][2]
    # A motion that ends in another pose than it starts eases back into it, so it loops without a jump.
    away = max(samples[-1][0][n].rotation_difference(samples[0][0][n]).angle for n in names)
    if away > math.radians(4) and len(samples) > 40:
        for i in range(1, 21):
            turns, hips, path = samples[-i]
            back_in = (1 - (i - 1) / 20) ** 2 * (1 + 2 * (i - 1) / 20)
            samples[-i] = ({n: turns[n].slerp(samples[0][0][n], back_in) for n in names}, hips.lerp(samples[0][1], back_in), path)
    for bone in rig_.pose.bones:
        bone.rotation_mode = "QUATERNION"
    before = {}
    for frame in range(1, FRAMES + 2):
        at = (start + (frame - 1) / FPS) * rate
        rounds, inside = divmod(at, length)
        low = min(int(inside), len(samples) - 2)
        part = inside - low
        (turn_a, hips_a, path_a), (turn_b, hips_b, path_b) = samples[low], samples[low + 1]
        hips = hips_a.lerp(hips_b, part) * reach + (stride * rounds + path_a.lerp(path_b, part) - stride * (start * rate / length)) * reach
        posed = {}
        for bone in rig_.data.bones:  # parents come before their children
            base = posed[bone.parent.name] @ (rest[bone.parent.name].inverted() @ rest[bone.name]) if bone.parent else rest[bone.name]
            if bone.name not in samples[0][0]:
                posed[bone.name] = base
                continue
            wanted = turn_back @ turn_a[bone.name].slerp(turn_b[bone.name], part)
            place = back @ hips if bone.name == root else base.translation
            posed[bone.name] = Matrix.LocRotScale(place, wanted, None)
            basis = base.inverted() @ posed[bone.name]
            pose = rig_.pose.bones[bone.name]
            rotation = basis.to_quaternion()
            if bone.name in before and before[bone.name].dot(rotation) < 0:
                rotation.negate()
            before[bone.name] = rotation
            pose.rotation_quaternion = rotation
            pose.keyframe_insert("rotation_quaternion", frame=frame)
            if bone.name == root:
                pose.location = basis.translation
                pose.keyframe_insert("location", frame=frame)
    _linear(rig_)
    return round(stride.length * reach / (length / rate), 3)


# ---------- putting things somewhere ----------


def place(thing, on=None, at=(0, 0), turn=None, lift=0.0):
    """Stand a thing on another one (or on the floor), touching it: place(cup, on=table, at=(0.2, -0.1)). at: meters
    right and back from the middle of `on` (from the world's middle without `on`). turn: degrees around up. lift: how far
    above, for things meant to float. A person with a sitting motion is seated: place(person("man_suit", "sit"), on=chair)
    puts them on the seat, back against the backrest, facing the way the chair does."""
    root = _root(thing[0]) if isinstance(thing, (list, tuple)) else _root(thing)
    if on is not None and root.get("person") and _sits(root):
        return _seat(root, on, at, turn, lift)
    if turn is not None:
        root.rotation_euler.z = math.radians(turn)
    low, high = bounds(root)
    x, y = at
    top = 0.0
    if on is not None:
        under, over = bounds(on)
        x, y = x + (under.x + over.x) / 2, y + (under.y + over.y) / 2
        graph = bpy.context.evaluated_depsgraph_get()
        solids = [part.evaluated_get(graph) for part in parts(on) if part not in parts(root)]
        half = (high - low) / 2
        heights = []
        for dx, dy in ((0, 0), (-0.6, -0.6), (0.6, -0.6), (-0.6, 0.6), (0.6, 0.6), (0, -0.8), (0, 0.8), (-0.8, 0), (0.8, 0)):
            hit = _first_hit(solids, Vector((x + dx * half.x, y + dy * half.y, over.z + 1)), Vector((0, 0, -1)))
            if hit:
                heights.append(hit[0].z)
        if not heights:
            raise ValueError(f"at={at} is not above {getattr(on, 'name', 'that')}: it reaches {(over.x - under.x) / 2:.2f} m right and {(over.y - under.y) / 2:.2f} m back from its middle.")
        # On a flat top the highest contact holds it; on uneven ground it sinks in a little, as heavy things do.
        flat = max(heights) - min(heights) < 0.03
        top = max(heights) if flat else sorted(heights)[len(heights) // 2]
    root.location += Vector((x - (low.x + high.x) / 2, y - (low.y + high.y) / 2, top + lift - low.z))
    if lift:
        root["floats"] = True
    bpy.context.view_layer.update()
    return thing


def _sits(person_):
    """Whether a person's motion is a sitting one: their thighs lie flat."""
    bones = next(o for o in person_.children_recursive if o.type == "ARMATURE").pose.bones
    thigh, calf = bones["Bip01 L Thigh"], bones["Bip01 L Calf"]
    return abs(thigh.head.z - calf.head.z) < 0.5 * (thigh.head - calf.head).length


def _seat(person_, on, at, turn, lift):
    chair = _root(on[0] if isinstance(on, (list, tuple)) else on)
    person_.rotation_euler.z = chair.rotation_euler.z if turn is None else math.radians(turn)
    under, over = bounds(on)
    graph = bpy.context.evaluated_depsgraph_get()
    solids = [part.evaluated_get(graph) for part in parts(on)]
    ahead = Matrix.Rotation(person_.rotation_euler.z, 3, "Z") @ Vector((0, -1, 0))
    spot = Vector(((under.x + over.x) / 2 + at[0], (under.y + over.y) / 2 + at[1], 0))

    def tops(where, steps):
        hits = [_first_hit(solids, where + ahead * d + Vector((0, 0, over.z + 1)), Vector((0, 0, -1))) for d in steps]
        if not any(hits):
            raise ValueError(f"There is nothing to sit on at at={at}.")
        return [hit[0].z for hit in hits if hit]

    seat = min(tops(spot, (0, 0.1, 0.2)))  # about; pillows lie higher
    # Their back rests against the backrest; on a stool they sit in the middle.
    backrest = _first_hit(solids, Vector((spot.x, spot.y, seat + 0.32)) + ahead * 0.35, -ahead)
    arm = next(o for o in person_.children_recursive if o.type == "ARMATURE")
    bpy.context.view_layer.update()
    hips = arm.matrix_world @ arm.pose.bones["Bip01 Pelvis"].head
    hips = Vector((hips.x, hips.y, 0))
    points = _points(parts(person_))
    low = points[:, 2].min()
    chest = points[np.abs(points[:, 2] - low - 0.8) < 0.08]
    behind = float(np.max((chest[:, :2] - np.array(hips.xy)) @ -np.array(ahead.xy)))
    goal = spot - ahead * 0.05
    if backrest:
        goal += ahead * (Vector((backrest[0].x, backrest[0].y, 0)) - goal).dot(ahead) + ahead * (behind + 0.01)
    # On a deep seat they move forward until their knees are over its front edge.
    knee = arm.matrix_world @ arm.pose.bones["Bip01 L Calf"].head
    legs = (points[:, :2] - np.array(hips.xy)) @ np.array(ahead.xy)
    reach = float((knee.xy - hips.xy).dot(ahead.xy))
    front = max(Vector((x, y, 0)).dot(ahead) for x in (under.x, over.x) for y in (under.y, over.y))
    goal += ahead * max(front + 0.02 - goal.dot(ahead) - reach, 0)
    seat = max(tops(goal, (0.12, 0.2, reach - 0.12)))  # where their thighs rest
    thighs = (legs > -0.1) & (legs < reach - 0.08) & (points[:, 2] > knee.z - 0.12)
    bottom, feet = float(points[thighs][:, 2].min()), float(low)
    # The cushion gives a little, more when their feet would hang; on a low seat the feet stay on the floor, not in it.
    rise = max(seat - 0.06 - bottom, min(under.z - feet, seat + 0.05 - bottom))
    person_.location += Vector((goal.x - hips.x, goal.y - hips.y, rise + lift))
    person_["floats"], person_["seat"] = True, chair.name
    bpy.context.view_layer.update()
    return person_


def scatter(things, on, count=100, radius=None, center=(0, 0), scale=(0.8, 1.2), clear=(), spacing=0.0, upright=True, seed=1):
    """Many copies of one or more things over a surface: grass, stones, leaves, crumbs, coffee beans, coins. on: what they
    lie on. radius and center: only within this circle. clear: things (or (x, y, radius) circles) to keep free. spacing:
    the least distance between two. upright=False tips each one with the ground. Thousands cost almost nothing."""
    things = things if isinstance(things, (list, tuple)) else [things]
    rng = random.Random(seed)
    low, high = bounds(on)
    graph = bpy.context.evaluated_depsgraph_get()
    solids = [part.evaluated_get(graph) for part in parts(on)]
    circles = []
    for one in clear if isinstance(clear, (list, tuple)) else [clear]:
        if isinstance(one, tuple) and len(one) == 3:
            circles.append(one)
        else:
            a, b = bounds(one)
            circles.append(((a.x + b.x) / 2, (a.y + b.y) / 2, max(b.x - a.x, b.y - a.y) / 2))
    spots, taken, tries = [], [], 0
    while len(spots) < count and tries < count * 20:
        tries += 1
        if radius:
            far, way = radius * math.sqrt(rng.random()), rng.random() * 2 * math.pi
            x, y = center[0] + far * math.cos(way), center[1] + far * math.sin(way)
        else:
            x, y = rng.uniform(low.x, high.x), rng.uniform(low.y, high.y)
        if any((x - cx) ** 2 + (y - cy) ** 2 < r * r for cx, cy, r in circles):
            continue
        if spacing and any((x - a) ** 2 + (y - b) ** 2 < spacing * spacing for a, b in taken):
            continue
        hit = _first_hit(solids, Vector((x, y, high.z + 1)), Vector((0, 0, -1)))
        if hit:
            taken.append((x, y))
            spots.append((hit[0], Vector((0, 0, 1)) if upright else hit[1]))
    return _copies(things, spots, scale, rng)


def droplets(on, count=600, size=0.002, side=None, material=None, seed=1):
    """Water beads on a cold can, a bottle, a leaf or a wet table: `size` meters across, small ones and a few big. They
    sit on all of the thing, or with side="top" only on what faces up."""
    rng = random.Random(seed)
    graph = bpy.context.evaluated_depsgraph_get()
    spots = []
    faces = []
    for part in parts(on):
        ready = part.evaluated_get(graph)
        mesh = ready.to_mesh()
        mesh.calc_loop_triangles()
        world = ready.matrix_world
        turned = world.to_3x3().inverted().transposed()
        for t in mesh.loop_triangles:
            a, b, c = (world @ mesh.vertices[i].co for i in t.vertices)
            normal = (turned @ t.normal).normalized()
            if side == "top" and normal.z < 0.7:
                continue
            faces.append((((b - a).cross(c - a)).length, a, b, c, normal))
        ready.to_mesh_clear()
    if not faces:
        return None
    for _, a, b, c, normal in rng.choices(faces, weights=[f[0] for f in faces], k=count):
        u, v = rng.random(), rng.random()
        if u + v > 1:
            u, v = 1 - u, 1 - v
        spots.append((a + (b - a) * u + (c - a) * v, normal))
    bead = lathe([(0, 0), (0.42, 0), (0.42, 0), (0.5, 0.1), (0.44, 0.24), (0.25, 0.35), (0, 0.38)], material or surface("water"), name="droplet")
    sheet = _copies([bead], spots, None, rng, size)
    root = _root(on[0] if isinstance(on, (list, tuple)) else on)
    sheet.parent, sheet.matrix_parent_inverse = root, root.matrix_world.inverted()  # they move with it
    return sheet


def _copies(things, spots, scale, rng, size=1.0):
    """Copies of things at (point, up) spots, kept light: each thing exists once, and a hidden sheet of small squares
    says where its copies stand (Blender's face instancing)."""
    chosen = [rng.randrange(len(things)) for _ in spots]
    holders = []
    for index, thing in enumerate(things):
        source = _joined([thing], thing.name) if len(parts(thing)) > 1 or thing.modifiers or thing.type != "MESH" else thing
        source.location, source.rotation_euler = (0, 0, 0), (0, 0, 0)
        verts, faces = [], []
        for (point, up), pick in zip(spots, chosen):
            if pick != index:
                continue
            # Most droplets are small and a few are big; other things vary evenly.
            grow = size * (0.25 + 0.75 * rng.random() ** 3) if scale is None else rng.uniform(*scale)
            turn = up.to_track_quat("Z", "Y") @ Matrix.Rotation(rng.random() * 2 * math.pi, 3, "Z").to_quaternion()
            corner = len(verts)
            verts += [point + turn @ Vector((x * grow / 2, y * grow / 2, 0)) for x, y in ((-1, -1), (1, -1), (1, 1), (-1, 1))]
            faces.append((corner, corner + 1, corner + 2, corner + 3))
        sheet = _mesh("copies of " + source.name, verts, faces)
        sheet.instance_type = "FACES"
        sheet.use_instance_faces_scale = True
        sheet.show_instancer_for_render = False
        source.parent = sheet
        source.matrix_parent_inverse = Matrix.Identity(4)
        stage([sheet, source])
        holders.append(sheet)
    return holders if len(holders) > 1 else holders[0]


def settle(things, on, seconds=2.5, bounce=0.1, friction=0.8):
    """Drop things and keep where they come to rest: fruit in a bowl, scattered coins, a pile of parcels. Put them a
    little apart above `on` first. They land for real, so no two look placed."""
    for thing, path in _simulate(things, on, round(seconds * FPS), bounce, friction):
        thing.matrix_world = path[-1]
        thing["floats"] = True  # it rests on others, not flat on its lowest point
    bpy.context.view_layer.update()
    return things


def fall(things, on, bounce=0.3, friction=0.6):
    """Let things fall and tumble during the shot, starting from where they are now. on: what they hit, a thing or a list."""
    for thing, path in _simulate(things, on, FRAMES, bounce, friction):
        thing.rotation_mode = "QUATERNION"
        for frame, matrix in enumerate(path, 1):
            thing.matrix_world = matrix
            thing.keyframe_insert("location", frame=frame)
            thing.keyframe_insert("rotation_quaternion", frame=frame)
        _linear(thing)
    return things


def _simulate(things, on, frames, bounce, friction):
    """Where falling things are at every frame: [(thing, [matrix, ...])]. A light hull stands in for each one, and
    everything else is asleep meanwhile: a bowl of scanned fruit takes a second or two."""
    scene = bpy.context.scene
    things = [_root(thing) for thing in things]
    hulls, middles = zip(*[_hull(thing) for thing in things])
    floor = parts(on)
    asleep = [o for o in scene.objects if o not in hulls and o not in floor and o not in {_root(p) for p in floor} and not o.hide_viewport]
    for obj in asleep:
        obj.hide_viewport = True
    bpy.ops.rigidbody.world_add()
    world = scene.rigidbody_world
    world.substeps_per_frame, world.solver_iterations = 20, 20
    world.point_cache.frame_start, world.point_cache.frame_end = 1, frames
    for obj in [*hulls, *floor]:
        falls = obj in hulls
        with bpy.context.temp_override(object=obj, active_object=obj, selected_objects=[obj], selected_editable_objects=[obj]):
            bpy.ops.rigidbody.object_add(type="ACTIVE" if falls else "PASSIVE")
        body = obj.rigid_body
        body.collision_shape, body.kinematic = "CONVEX_HULL" if falls else "MESH", not falls
        body.restitution, body.friction = bounce, friction
        body.use_margin, body.collision_margin = True, 0.0005
    start, end = scene.frame_current, scene.frame_end
    scene.frame_end = max(end, frames)
    paths = [[] for _ in things]
    shapes = [thing.matrix_world.to_scale() for thing in things]
    for frame in range(1, frames + 1):
        scene.frame_set(frame)
        graph = bpy.context.evaluated_depsgraph_get()
        for hull, middle, path, scale in zip(hulls, middles, paths, shapes):
            where, turn, _ = hull.evaluated_get(graph).matrix_world.decompose()
            path.append(Matrix.LocRotScale(where - turn @ middle, turn, scale))
    bpy.ops.rigidbody.world_remove()
    for hull in hulls:
        bpy.data.objects.remove(hull, do_unlink=True)
    for obj in asleep:
        obj.hide_viewport = False
    scene.frame_end = end
    scene.frame_set(start)
    return list(zip(things, paths))


def _hull(thing):
    """A simple solid with the outside shape of a thing (its outermost point in 240 directions), where the thing is; and
    its center of mass, from the thing's origin."""
    points = _points(parts(thing))
    where, turn, _ = thing.matrix_world.decompose()
    local = (points - np.array(where)) @ np.array(turn.to_matrix())
    ways = np.arange(240) + 0.5
    up, around = 1 - ways / 120, math.pi * (1 + 5**0.5) * ways
    flat = np.sqrt(1 - up * up)
    outer = np.unique(np.argmax(local @ np.stack([flat * np.cos(around), flat * np.sin(around), up]), axis=0))
    hull = _mesh("hull", [tuple(p) for p in local[outer]], [])
    solid = bmesh.new()
    solid.from_mesh(hull.data)
    bmesh.ops.convex_hull(solid, input=solid.verts)
    # Blender balances a thing around its origin, which is often at its foot: a lemon would stand up again like a toy
    # that can't be tipped over. So the hull's origin is its center of mass.
    middle, volume = Vector(), 0.0
    for face in bmesh.ops.triangulate(solid, faces=solid.faces)["faces"]:
        a, b, c = (corner.co for corner in face.verts)
        piece = a.dot(b.cross(c))
        middle, volume = middle + (a + b + c) / 4 * piece, volume + piece
    middle = middle / volume if abs(volume) > 1e-15 else Vector(local.mean(axis=0))
    bmesh.ops.translate(solid, verts=solid.verts, vec=-middle)
    solid.to_mesh(hull.data)
    solid.free()
    hull.location, hull.rotation_mode, hull.rotation_quaternion = where + turn @ middle, "QUATERNION", turn
    return hull, middle


def _points(solids):
    """Every corner of these objects as they are now, in the world: an array of (x, y, z)."""
    bpy.context.view_layer.update()
    graph = bpy.context.evaluated_depsgraph_get()
    found = []
    for part in solids:
        ready = part.evaluated_get(graph)
        mesh = ready.to_mesh()
        flat = np.empty(len(mesh.vertices) * 3, dtype=np.float32)
        mesh.vertices.foreach_get("co", flat)
        ready.to_mesh_clear()
        world = np.array(ready.matrix_world)
        found.append(flat.reshape(-1, 3) @ world[:3, :3].T + world[:3, 3])
    return np.concatenate(found)


# ---------- sets ----------


def backdrop(color="#E9E7E3", material=None, wide=None, turn=0, name="backdrop"):
    """The seamless paper or wall sweep of a photo studio: a floor that curves up behind the subject with no horizon
    line. It is sized to what stands on it, so make that first. material: any surface() instead of a color. turn: degrees,
    for a camera that does not stand at the front (rig() does this itself)."""
    low, high = bounds(_everything() or _subject_or_all())
    reach = max((high - low).length, 1e-3)
    wide = wide or reach * 14
    center = (low + high) / 2
    back, bend, tall = reach * 2.1, reach * 1.3, wide * 0.7
    floor = 0
    line = [(-wide / 2, floor), (back, floor)] + [(back + bend * math.sin(a), floor + bend * (1 - math.cos(a))) for a in (math.radians(d) for d in range(4, 91, 4))] + [(back + bend, floor + tall)]
    verts = [(x, y, z) for y, z in line for x in (-wide / 2, wide / 2)]
    faces = [(2 * i, 2 * i + 1, 2 * i + 3, 2 * i + 2) for i in range(len(line) - 1)]
    sheet = _mesh(name, verts, faces, material or globals()["material"](color, rough=0.7, name="backdrop"))
    _smooth(sheet, 180)
    sheet.location, sheet.rotation_euler = (center.x, center.y, low.z), (0, 0, math.radians(turn))
    return stage(sheet)


def room(width=5.0, depth=5.0, height=2.8, walls=None, floor=None, window=(1.8, 1.6), sill=0.8):
    """The inside of a room, open towards the camera: a back wall, side walls, a ceiling, a skirting board, and a window
    of (width, height) meters in the left wall that rig("sunny_room") shines the sun through (window=None: no window)."""
    walls = walls or surface("paper", "#D9D3C7")
    floor = floor or surface("wood")
    thick, made = 0.14, []

    def box(name, low, high, mat):
        size = [b - a for a, b in zip(low, high)]
        piece = shape("cube", size=size, location=[(a + b) / 2 for a, b in zip(low, high)], material=mat, bevel=0.002)
        piece.name = name
        made.append(piece)

    x, y = width / 2, depth / 2
    front = -depth * 0.9  # the floor and walls run on past the camera, so no edge shows and light bounces back
    box("floor", (-x - thick, front, -0.1), (x + thick, y + thick, 0), floor)
    box("ceiling", (-x - thick, front, height), (x + thick, y + thick, height + 0.1), walls)
    box("back wall", (-x - thick, y, 0), (x + thick, y + thick, height), walls)
    box("right wall", (x, front, 0), (x + thick, y, height), walls)
    white = surface("ceramic", "#E8E6E1", rough=0.4)
    box("skirting", (-x, y - 0.015, 0), (x, y, 0.09), white)
    box("skirting", (x - 0.015, front, 0), (x, y, 0.09), white)
    if window:
        w, h = window
        top = min(sill + h, height - 0.1)
        box("left wall", (-x - thick, front, 0), (-x, -w / 2, height), walls)
        box("left wall", (-x - thick, w / 2, 0), (-x, y, height), walls)
        box("left wall", (-x - thick, -w / 2, 0), (-x, w / 2, sill), walls)
        box("left wall", (-x - thick, -w / 2, top), (-x, w / 2, height), walls)
        for across in (-w / 2, 0, w / 2):
            box("window frame", (-x - 0.09, across - 0.025, sill), (-x - 0.04, across + 0.025, top), white)
        for up in (sill, (sill + top) / 2, top):
            box("window frame", (-x - 0.09, -w / 2, up - 0.025), (-x - 0.04, w / 2, up + 0.025), white)
        box("window sill", (-x - 0.02, -w / 2 - 0.05, sill - 0.03), (-x + 0.12, w / 2 + 0.05, sill), white)
        made[0]["window"] = (-x, 0.0, (sill + top) / 2, w, top - sill)
    else:
        box("left wall", (-x - thick, front, 0), (-x, y, height), walls)
    box("skirting", (-x, front, 0), (-x + 0.015, y, 0.09), white)
    return stage(made)


def terrain(size=60, height=2.0, detail=0.5, flat=2.5, material=None, seed=1, location=(0, 0, 0), grid=320):
    """Natural ground: dunes, hills, a seabed, a lawn that is not a table top. height: from dips to tops, detail: 0 smooth
    dunes .. 1 rocky, flat: how far around the middle it stays nearly level, for the subject to stand on."""
    verts = []
    for j in range(grid + 1):
        for i in range(grid + 1):
            # Finer near the middle, where the camera is.
            u, v = 2 * i / grid - 1, 2 * j / grid - 1
            x, y = size / 2 * u * (0.35 + 0.65 * abs(u)), size / 2 * v * (0.35 + 0.65 * abs(v))
            spot = Vector((x * 6 / size + seed * 7.3, y * 6 / size - seed * 3.1, seed * 1.7))
            z = noise.fractal(spot, 1.1 - 0.5 * detail, 2.1, 3 + round(4 * detail)) * 0.5
            rise = min(max((math.hypot(x, y) - flat * 0.5) / max(flat * 1.5, 1e-6), 0), 1)
            rise = rise * rise * (3 - 2 * rise)
            verts.append((x, y, z * height * (0.04 + 0.96 * rise)))
    n = grid + 1
    faces = [(j * n + i, j * n + i + 1, (j + 1) * n + i + 1, (j + 1) * n + i) for j in range(grid) for i in range(grid)]
    # Around it, flat ground runs on to the horizon.
    edge, far = size / 2, size * 20
    start = len(verts)
    verts += [(sx * w, sy * w, -0.25 * height) for w in (edge * 0.98, far) for sx, sy in ((-1, -1), (1, -1), (1, 1), (-1, 1))]
    faces += [(start + i, start + 4 + i, start + 4 + (i + 1) % 4, start + (i + 1) % 4) for i in range(4)]
    land = _mesh("terrain", verts, faces, material or surface("sand"))
    _smooth(land, 180)
    land.location = location
    return stage(land)


def ocean(size=200, waves=0.6, wind=12, chop=1.0, color="#06222E", speed=1.0, location=(0, 0, 0)):
    """Moving open water: waves is their height in meters, chop how sharp the crests are."""
    sea = _mesh("ocean", [(0, 0, 0)], [], material(color, rough=0.04, name="sea"))
    sea.data.materials[0].node_tree.nodes["Principled BSDF"].inputs["IOR"].default_value = 1.333
    modifier = sea.modifiers.new("ocean", "OCEAN")
    modifier.geometry_mode = "GENERATE"
    tile = 50
    modifier.spatial_size, modifier.size = tile, 1.0
    modifier.repeat_x = modifier.repeat_y = max(1, round(size / tile))
    modifier.resolution = modifier.viewport_resolution = 16
    modifier.wave_scale, modifier.choppiness, modifier.wind_velocity = waves, chop, wind
    for frame, at in ((1, 0.0), (FRAMES + 1, speed * FRAMES / FPS)):
        modifier.time = at + 1
        modifier.keyframe_insert("time", frame=frame)
    _linear(sea)
    bpy.context.view_layer.update()
    sea.location = Vector(location)
    low, high = bounds(sea)
    sea.location -= Vector(((low.x + high.x) / 2 - location[0], (low.y + high.y) / 2 - location[1], 0))
    return stage(sea)


def fog(density=0.02, color="#FFFFFF", size=80, height=12, forward=0.5):
    """Mist, haze or smoke-filled air that light beams show up in. density: 0.005 haze .. 0.1 thick. It makes a frame
    about three times slower."""
    box = shape("cube", size=(size, size, height), location=(0, 0, height / 2 - 0.5), bevel=0)
    box.name = "fog"
    mat = bpy.data.materials.new("fog")
    try:
        mat.use_nodes = True
    except AttributeError:
        pass
    nodes, links = mat.node_tree.nodes, mat.node_tree.links
    nodes.clear()
    air = nodes.new("ShaderNodeVolumePrincipled")
    air.inputs["Density"].default_value = density
    air.inputs["Color"].default_value = hex_color(color)
    air.inputs["Anisotropy"].default_value = forward
    links.new(air.outputs[0], nodes.new("ShaderNodeOutputMaterial").inputs["Volume"])
    box.data.materials.append(mat)
    return stage(box)


# ---------- light ----------

# HDRIs that come with Blender (CC0), used by name without installing anything.
BUILT_IN_HDRIS = ("studio", "interior", "city", "courtyard", "forest", "night", "sunrise", "sunset")


def hdri(name="studio", strength=1.0, turn=0, show=False, see=None):
    """Light the scene with a photographed surrounding: "studio", "interior", "city", "courtyard", "forest", "night",
    "sunrise", "sunset", an installed one ("kloofendal_48d_partly_cloudy_puresky"; `joedit 3d assets hdri`), or an .hdr or
    .exr file. turn: degrees, to put its brightest side where you want it. show=True makes it the background as well;
    otherwise the camera sees the plain color `see` (default near-black) and only reflections and light come from it."""
    if name in BUILT_IN_HDRIS:
        path = os.path.join(bpy.utils.system_resource("DATAFILES"), "studiolights", "world", name + ".exr")
    elif os.path.isfile(name):
        path = os.path.abspath(name)
    elif CATALOGUE.get(name, {}).get("kind") == "hdri":
        path = os.path.join(_asset_folder(name), name + ".hdr")
    else:
        more = [n for n, a in CATALOGUE.items() if a["kind"] == "hdri"]
        raise ValueError(f"Unknown HDRI {name!r}. Built in: {', '.join(BUILT_IN_HDRIS)}. To install (joedit install 3d:<name>): {', '.join(more)}")
    nodes, links, output = _world()
    turned = nodes.new("ShaderNodeMapping")
    turned.inputs["Rotation"].default_value = (0, 0, math.radians(turn))
    links.new(nodes.new("ShaderNodeTexCoord").outputs["Generated"], turned.inputs["Vector"])
    picture = nodes.new("ShaderNodeTexEnvironment")
    picture.image = bpy.data.images.load(path, check_existing=True)
    links.new(turned.outputs["Vector"], picture.inputs["Vector"])
    light = nodes.new("ShaderNodeBackground")
    light.inputs["Strength"].default_value = strength
    links.new(picture.outputs["Color"], light.inputs["Color"])
    _seen_as(nodes, links, output, light, None if show else (see or "#0B0B0E"))
    return bpy.context.scene.world


def _world():
    """An empty world: (nodes, links, output)."""
    scene = bpy.context.scene
    scene.world = scene.world or bpy.data.worlds.new("World")
    try:
        scene.world.use_nodes = True
    except AttributeError:
        pass
    nodes, links = scene.world.node_tree.nodes, scene.world.node_tree.links
    nodes.clear()
    return nodes, links, nodes.new("ShaderNodeOutputWorld")


def _seen_as(nodes, links, output, light, color):
    """Connect the world's light; the camera (also through glass) sees a plain color instead when one is given."""
    if color is None:
        links.new(light.outputs[0], output.inputs["Surface"])
        return
    seen = nodes.new("ShaderNodeBackground")
    seen.inputs["Color"].default_value = hex_color(color)
    path = nodes.new("ShaderNodeLightPath")
    either = nodes.new("ShaderNodeMath")
    either.operation = "MAXIMUM"
    links.new(path.outputs["Is Camera Ray"], either.inputs[0])
    links.new(path.outputs["Is Transmission Ray"], either.inputs[1])
    mix = nodes.new("ShaderNodeMixShader")
    links.new(either.outputs[0], mix.inputs[0])
    links.new(light.outputs[0], mix.inputs[1])
    links.new(seen.outputs[0], mix.inputs[2])
    links.new(mix.outputs[0], output.inputs["Surface"])


def daylight(elevation=25, side=-50, strength=1.0, haze=1.0):
    """A real sky with its sun. elevation: degrees above the horizon (3 golden hour, 25 morning, 60 noon). side: where the
    sun is seen from the subject: 0 behind the camera, -90 left, 90 right, 180 behind the subject (backlight)."""
    nodes, links, output = _world()
    sky_ = nodes.new("ShaderNodeTexSky")
    kinds = [item.identifier for item in sky_.bl_rna.properties["sky_type"].enum_items]
    sky_.sky_type = next(kind for kind in ("MULTIPLE_SCATTERING", "NISHITA", "SINGLE_SCATTERING", kinds[0]) if kind in kinds)
    sky_.sun_elevation = math.radians(elevation)
    sky_.sun_rotation = math.radians(180 - side)
    sky_.sun_size = math.radians(1.2)
    for haziness in ("aerosol_density", "dust_density"):
        if hasattr(sky_, haziness):
            setattr(sky_, haziness, haze)
    light = nodes.new("ShaderNodeBackground")
    light.inputs["Strength"].default_value = 0.12 * strength
    links.new(sky_.outputs[0], light.inputs["Color"])
    _seen_as(nodes, links, output, light, None)
    return bpy.context.scene.world


def softbox(location, target=(0, 0, 0), power=100, size=1.0, height=None, color="#FFFFFF", spread=180):
    """One soft light, `size` x `height` meters, aimed at `target`. The camera does not see it, but shiny things do: the
    shape of a softbox is the shape of the highlight. power in watts; twice as far needs four times the power."""
    data = bpy.data.lights.new("softbox", "AREA")
    data.energy, data.size, data.color, data.spread = power, size, hex_color(color)[:3], math.radians(spread)
    if height:
        data.shape, data.size_y = "RECTANGLE", height
    light = bpy.data.objects.new("softbox", data)
    bpy.context.scene.collection.objects.link(light)
    light.location = location
    _aim(light, target)
    light.visible_camera = False
    return light


def sun(elevation=30, side=-60, strength=4.0, color="#FFE3BF", soft=0.6):
    """The sun alone (daylight() has the sky too). side as in daylight(); soft: how blurred shadow edges are, in degrees."""
    data = bpy.data.lights.new("sun", "SUN")
    data.energy, data.color, data.angle = strength, hex_color(color)[:3], math.radians(soft)
    light = bpy.data.objects.new("sun", data)
    bpy.context.scene.collection.objects.link(light)
    light.location = _towards(side, elevation) * 10
    _aim(light, (0, 0, 0))
    return light


def _towards(side, elevation):
    """The direction from the subject to something at `side` (0 = the camera's side, -90 left, 90 right) and `elevation`."""
    a, e = math.radians(side), math.radians(elevation)
    return Vector((math.sin(a) * math.cos(e), -math.cos(a) * math.cos(e), math.sin(e)))


def _panes(target, toward, size, shadow="window"):
    """A cut-out in the path of the sun that throws the shadow of a window (or blinds) into the picture."""
    middle = Vector(target) + toward * size * 5
    look = toward.to_track_quat("Z", "Y").to_matrix().to_4x4()
    far, half, bar = size * 20, size, size * 0.05
    boxes = [((-far, -far), (-half, far)), ((half, -far), (far, far)), ((-half, half), (half, far)), ((-half, -far), (half, -half))]
    if shadow == "blinds":
        boxes += [((-half, -half + i * half / 7), (half, -half + (i + 0.45) * half / 7)) for i in range(14)]
    else:
        boxes += [((-bar, -half), (bar, half)), ((-half, half * 0.3 - bar), (half, half * 0.3 + bar)), ((-half, -half * 0.35 - bar), (half, -half * 0.35 + bar))]
    verts, faces = [], []
    for (x0, y0), (x1, y1) in boxes:
        faces.append(tuple(range(len(verts), len(verts) + 4)))
        verts += [(x0, y0, 0), (x1, y0, 0), (x1, y1, 0), (x0, y1, 0)]
    sheet = _mesh("window shadow", verts, faces, material("#000000", rough=1))
    sheet.matrix_world = Matrix.Translation(middle) @ look
    sheet.visible_camera = sheet.visible_glossy = sheet.visible_diffuse = sheet.visible_transmission = False
    return stage(sheet)


RIGS = {
    "dark_product": "black studio: two tall strips draw bright edges down the sides, a colored glow burns behind. Watches, bottles, tech.",
    "clean_product": "bright white studio with soft even light and a gentle shadow. Shops, cosmetics, food packs.",
    "soft_product": "colored paper studio, one big window-like light from the left. Everyday things, cosmetics, food.",
    "glass": "lit from behind through a glowing backdrop, with dark edges. Bottles, drinks, perfume, jewels.",
    "rim": "almost a silhouette: thin lights from behind on both sides. Reveals and teasers.",
    "window_light": "sunlight falling through a window frame, whose shadow lies over the scene. Coffee, food, skin care, calm.",
    "blinds": "the same through blinds: late sun, stripes of shadow. Drama, detective stories.",
    "sunny_room": "for room(): warm sun through its window, cool sky light, soft bounce.",
    "golden_hour": "outside: low warm sun behind the subject from one side, glowing edges, long shadows.",
    "overcast": "outside: soft sky light from everywhere, no hard shadow.",
    "dawn": "outside: a low sun straight behind the subject in mist, pale and quiet.",
    "night": "outside: blue moonlight from behind and one warm lamp close by.",
    "neon": "two colored lights, magenta and cyan, in the dark. Music, games, nightlife.",
}


def rig(name="dark_product", thing=None, strength=1.0, color=None):
    """Light the subject the way a photographer would, sized to it whatever its size, seen from the camera's side (so
    call shoot() or camera() first when it is not at the front). It replaces the lights and background there are.
    color: the glow, paper or accent color of the rig. Rigs: see RIGS. Change the answer's lights freely afterwards."""
    if name not in RIGS:
        raise ValueError(f"Unknown rig {name!r}. Rigs: " + "; ".join(f"{n} ({what})" for n, what in RIGS.items()))
    scene = bpy.context.scene
    for light in [o for o in scene.objects if o.type == "LIGHT"]:
        bpy.data.objects.remove(light, do_unlink=True)
    low, high = bounds(_subject_or_all(thing))
    middle, r = (low + high) / 2, max((high - low).length / 2, 1e-4)
    # The set is sized to all there is (the table too, when the subject is the cup on it); the lights to the subject.
    whole = bounds(_everything() or _subject_or_all(thing))
    low, wide = whole[0], max((whole[1] - whole[0]).length / 2, r)
    # Left, back and up as the camera sees them, so a rig works from every side.
    now = scene.frame_current
    scene.frame_set((scene.frame_start + scene.frame_end) // 2)  # half way through a camera move
    view = middle - scene.camera.matrix_world.translation if scene.camera else Vector((0, 1, 0))
    scene.frame_set(now)
    back = Vector((view.x, view.y, 0)).normalized() if Vector((view.x, view.y, 0)).length > 1e-6 else Vector((0, 1, 0))
    right = Vector((back.y, -back.x, 0))
    side_on = math.degrees(math.atan2(right.y, right.x))
    lights = []

    def lamp(x, y, z, power, size, height=None, tint="#FFFFFF", aim=(0, 0, 0), spread=180):
        """A softbox at x right, y back, z up from the subject's middle, all in subject sizes."""
        spot = middle + (right * x + back * y + Vector((0, 0, z))) * r
        goal = middle + (right * aim[0] + back * aim[1] + Vector((0, 0, aim[2]))) * r
        lights.append(softbox(spot, goal, power * strength * r * r, size * r, height * r if height else None, tint, spread))
        return lights[-1]

    def shine(side, elevation, power, tint, soft=0.6):
        toward = Matrix.Rotation(math.radians(side_on), 3, "Z") @ _towards(side, elevation)
        light = sun(0, 0, power * strength, tint, soft)
        light.location = middle + toward * r * 10
        _aim(light, middle)
        lights.append(light)
        return toward

    EDGE = 100  # strips throw their light at the subject only, so a shiny floor does not mirror them to the camera
    has_floor = any(_is_stage(o) and o.type == "MESH" and not _is_copies(o) for o in scene.objects)

    def wall(tint, glow, soft=0.55):
        """A backdrop of light behind the subject: a round glow that fades to black."""
        card = shape("plane", size=(24 * wide, 24 * wide, 1))
        card.name = "glow"
        card.location = middle + back * 6 * wide
        card.rotation_euler = (-back).to_track_quat("Z", "Y").to_euler()
        mat = bpy.data.materials.new("glow")
        try:
            mat.use_nodes = True
        except AttributeError:
            pass
        nodes, links = mat.node_tree.nodes, mat.node_tree.links
        nodes.clear()
        where = nodes.new("ShaderNodeTexCoord")
        ball = nodes.new("ShaderNodeTexGradient")
        ball.gradient_type = "SPHERICAL"
        spread_ = nodes.new("ShaderNodeMapping")
        spread_.inputs["Scale"].default_value = (1 / (12 * wide * soft), 1 / (12 * wide * soft), 1)
        links.new(where.outputs["Object"], spread_.inputs["Vector"])
        links.new(spread_.outputs["Vector"], ball.inputs["Vector"])
        tone = hex_color(tint)[:3]
        ramp = _ramp(nodes, links, ball.outputs[1], [(0.0, [c * 0.004 for c in tone]), (0.35, [c * 0.03 for c in tone]), (0.6, [c * 0.14 for c in tone]), (0.82, [c * 0.48 for c in tone]), (1.0, tone)])
        emit = nodes.new("ShaderNodeEmission")
        # It fades towards the floor, so no hard line shows where the two meet.
        height = nodes.new("ShaderNodeSeparateXYZ")
        links.new(nodes.new("ShaderNodeNewGeometry").outputs["Position"], height.inputs[0])
        fade = nodes.new("ShaderNodeMapRange")
        fade.interpolation_type = "SMOOTHSTEP"
        for socket, value in (("From Min", low.z - 0.8 * wide), ("From Max", low.z + 1.6 * wide), ("To Min", 0.0), ("To Max", glow * strength)):
            fade.inputs[socket].default_value = value
        links.new(height.outputs["Z"], fade.inputs["Value"])
        links.new(fade.outputs["Result"], emit.inputs["Strength"])
        links.new(ramp, emit.inputs["Color"])
        links.new(emit.outputs[0], nodes.new("ShaderNodeOutputMaterial").inputs["Surface"])
        card.data.materials.append(mat)
        return stage(card)

    if name == "dark_product":
        hdri("studio", 0.06, turn=-side_on)
        if not has_floor:
            wall(color or "#C4621B", 2.4, 0.62)
            _table(low, wide, surface("lacquer", "#050506", rough=0.12))
        lamp(-3.0, 0.4, 0.6, 210, 0.45, 5, spread=EDGE)
        lamp(3.0, 0.9, 0.6, 260, 0.45, 5, spread=EDGE)
        lamp(0.3, 0.6, 3.6, 60, 1.6, aim=(0, 0, 0.4))
        lamp(-1.6, -4.5, 1.4, 34, 2.2)
    elif name == "clean_product":
        hdri("studio", 0.22, turn=-side_on, see="#FFFFFF")
        if not has_floor:
            backdrop(color or "#F4F4F2", turn=side_on)
        lamp(-3.2, -1.6, 3.2, 190, 2.6, 2.6)
        lamp(3.8, -1.5, 1.6, 26, 3, 3)
        lamp(0, 4.0, 6.0, 640, 7, 4, aim=(0, 7, 0.5))
        color_view("Khronos PBR Neutral")
    elif name == "soft_product":
        hdri("interior", 0.18, turn=-side_on)
        if not has_floor:
            backdrop(color or "#D8B9A0", turn=side_on)
        lamp(-3.8, -0.8, 2.6, 520, 3.0, 3.0, "#FFF3E4")
        lamp(4.5, -1.5, 1.2, 60, 4, 4, "#E8EEFF")
        lamp(2.2, 3.5, 3.2, 90, 0.8, 2.5)
    elif name == "glass":
        hdri("studio", 0.05, turn=-side_on)
        if not has_floor:
            _table(low, wide, surface("lacquer", "#08080A", rough=0.1))
        wall(color or "#F2C48A", 3.2, 0.45)
        lamp(-3.2, 0.2, 0.8, 170, 0.35, 4.5, spread=EDGE)
        lamp(3.2, 0.2, 0.8, 170, 0.35, 4.5, spread=EDGE)
        lamp(0, -4.5, 2.2, 24, 1.6)
    elif name == "rim":
        hdri("studio", 0.015, turn=-side_on)
        if not has_floor:
            _table(low, wide, surface("lacquer", "#040405", rough=0.16))
        lamp(-2.6, 2.4, 2.4, 330, 0.3, 4.5, color or "#EAF2FF", spread=50)
        lamp(2.6, 2.4, 2.4, 330, 0.3, 4.5, color or "#EAF2FF", spread=50)
        lamp(0, 2.0, 3.4, 150, 1.6, 0.4)
    elif name in ("window_light", "blinds"):
        hdri("interior", 0.22, turn=-side_on)
        if not has_floor:
            backdrop(color or "#E4D6C3", turn=side_on)
        late = name == "blinds"
        toward = shine(-62, 24 if late else 36, 7.5, "#FFB877" if late else "#FFDDB0", 0.5)
        lights.append(_panes(middle, toward, 2.2 * r, "blinds" if late else "window"))
        lamp(4, -3, 2, 80, 4, 4, "#DCE6FF")
    elif name == "sunny_room":
        nodes, links, output = _world()
        light = nodes.new("ShaderNodeBackground")
        light.inputs["Color"].default_value, light.inputs["Strength"].default_value = hex_color("#CFE0FF"), 0.35 * strength
        _seen_as(nodes, links, output, light, "#EAF1FF")
        window = next((o["window"] for o in scene.objects if o.get("window")), None)
        toward = Matrix.Rotation(0, 3, "Z") @ _towards(-62, 30)
        light = sun(30, -62, 6.5 * strength, color or "#FFD3A0", 0.7)
        lights.append(light)
        if window:
            x, y, z, w, h = window
            # The sun comes in through the window and lands on the subject, a little below its middle.
            way = Vector((x, y, z)) - Vector((middle.x, middle.y, middle.z - 0.3 * r))
            way.z = min(max(way.z, 0.25 * way.xy.length), 0.9 * way.xy.length)
            toward = way.normalized()
            light.location = Vector((x, y, z)) + toward * 5
            _aim(light, (x, y, z))
            portal = softbox((x - 0.3, y, z), (x + 3, y, z - 0.6), 130 * strength, w, h, "#CFE2FF")
            lights.append(portal)
        front = middle + Vector((1.5, -3.5, 1.2))
        lights.append(softbox(front, middle, 48 * strength, 2.5, 2.5, "#FFF1DE"))
    elif name == "golden_hour":
        daylight(8, side_on + 145, 1.3, 2.0)
        shine(145, 8, 4.5, color or "#FFA45C", 0.8)
        lamp(-3, -4, 2, 26, 4, 4, "#FFE2C8")
    elif name == "overcast":
        nodes, links, output = _world()
        light = nodes.new("ShaderNodeBackground")
        light.inputs["Color"].default_value, light.inputs["Strength"].default_value = hex_color(color or "#DCE4EC"), 0.9 * strength
        _seen_as(nodes, links, output, light, None)
        shine(-40, 65, 1.0, "#F4F7FF", 40)
    elif name == "dawn":
        daylight(6, side_on + 172, 0.4, 2.0)
        shine(172, 6, 1.8, color or "#FFC48A", 1.2)
        if not any(o.name.startswith("fog") for o in scene.objects):
            fog(0.004, "#FFF0E0", size=max(80, r * 40), height=max(10, r * 5))
        lamp(-4, -5, 2.5, 12, 5, 5, "#CFDCFF")
    elif name == "night":
        hdri("night", 0.05, turn=-side_on, see="#04070D")
        if not has_floor:
            _table(low, wide, surface("wet_stone", scale=max(wide, 0.02)))
        shine(150, 32, 1.2, "#8FB2FF", 1.0)
        lamp(-3.5, 1.5, 2.6, 40, 3, 3, "#7FA4FF")
        lamp(2.2, -1.6, 0.6, 46, 0.4, None, color or "#FFB066")
    elif name == "neon":
        hdri("night", 0.006, turn=-side_on, see="#050308")
        if not has_floor:
            _table(low, wide, surface("wet_stone", scale=max(wide, 0.02)))
        lamp(-2.8, 0.6, 0.8, 260, 0.4, 4.5, color or "#FF2E93", spread=EDGE)
        lamp(2.8, 0.6, 0.8, 260, 0.4, 4.5, "#1FC8FF", spread=EDGE)
        lamp(0, 3.0, 3.0, 60, 2, 0.5, "#8A5CFF")
    return lights


def _table(low, r, mat):
    """A shiny black surface under the subject that runs into the dark."""
    top = shape("plane", size=(60 * r, 60 * r, 1), material=mat)
    top.name = "table top"
    top.location = (0, 0, low.z - 0.0002 * r)
    return stage(top)


# ---------- camera ----------

MOVES = ("static", "push_in", "pull_out", "orbit", "slide", "crane", "rise")


def shoot(thing=None, angle=0, height=12, lens=85, fill=0.65, at=(0.5, 0.5), move="push_in", amount=1.0, blur=1.0, follow=False, shake=0.0, part=None):
    """Frame the subject like a photographer and move the camera like a film crew.
    angle: degrees around it (0 front, 30 three-quarter from the right, -30 from the left, 180 behind). height: degrees
    above it (0 eye level, 12 product, 45 food, 85 from above). lens in mm: 24-35 places, 50 people, 85-100 products.
    fill: how much of the frame it takes (0.65). at: where its middle sits, (0, 0) top left .. (1, 1) bottom right:
    (0.33, 0.5) leaves the right side free for words. move: static, push_in, pull_out, orbit, slide, crane, rise, or two:
    "push_in+orbit"; amount 1 is slow and expensive-looking. blur: 1 keeps the subject sharp and the background soft, 2 is
    dreamier, 0 everything sharp. follow=True goes along with a subject that moves. shake: 0.3 is a steady hand, 1 a chase.
    part: frame only this stretch of its height, (0.55, 1) a person from the waist up, (0.85, 1) the face."""
    moves = [m for m in move.split("+") if m]
    for one in moves:
        if one not in MOVES:
            raise ValueError(f"Unknown camera move {one!r}. Moves: {', '.join(MOVES)}")
    scene = bpy.context.scene
    thing = _subject_or_all(thing)
    now = scene.frame_current
    # Where the subject is through the shot: at every frame to follow it, else at a few, to hold all of its path.
    boxes = {}
    for frame in range(1, FRAMES + 1) if follow else sorted({1, 1 + FRAMES // 4, 1 + FRAMES // 2, 1 + 3 * FRAMES // 4, FRAMES}):
        scene.frame_set(frame)
        low, high = bounds(thing)
        if part:
            low.z, high.z = low.z + part[0] * (high.z - low.z), low.z + part[1] * (high.z - low.z)
            middle, reach = (low + high) / 2, (high.z - low.z) / 2
            for i in (0, 1):  # an arm held out does not push the camera back
                low[i], high[i] = max(low[i], middle[i] - reach), min(high[i], middle[i] + reach)
        boxes[frame] = low, high
    scene.frame_set(now)
    if follow:
        # A crew does not copy every bob of a walk: the path is averaged over about a second.
        middles = np.array([(low + high) / 2 for low, high in boxes.values()])
        reach = max(1, round(FPS / 2))
        padded = np.concatenate([2 * middles[:1] - middles[1 : reach + 1][::-1], middles, 2 * middles[-1:] - middles[-reach - 1 : -1][::-1]]) if FRAMES > reach + 1 else middles
        path = np.array([padded[max(i, 0) : i + 2 * reach + 1].mean(axis=0) for i in range(FRAMES)]) if FRAMES > reach + 1 else middles
        half = max(((high - low) / 2 for low, high in boxes.values()), key=lambda v: v.length)
    else:
        low = Vector([min(b[0][i] for b in boxes.values()) for i in range(3)])
        high = Vector([max(b[1][i] for b in boxes.values()) for i in range(3)])
        path, half = [(low + high) / 2] * FRAMES, (high - low) / 2
    long_side = max(WIDTH, HEIGHT)
    tan = (18 / lens * WIDTH / long_side, 18 / lens * HEIGHT / long_side)
    corners = [Vector((x * half.x, y * half.y, z * half.z)) for x in (-1, 1) for y in (-1, 1) for z in (-1, 1)]

    def seen_from(side, up):
        out = _towards(side, up)
        right = Vector((math.cos(math.radians(side)), math.sin(math.radians(side)), 0))
        return out, right, out.cross(right)

    out, right, above = seen_from(angle, height)
    distance = max(c.dot(out) + max(abs(c.dot(right)) / tan[0], abs(c.dot(above)) / tan[1]) / fill for c in corners)
    nearest = max(c.dot(out) for c in corners)
    floor = min(b[0].z for b in boxes.values())
    cam = camera(location=(0, 0, 0), target=(0, 0, 0), lens=lens)
    aim = cam.constraints[0].target
    focus = _empty("focus")
    cam.data.shift_x = (0.5 - at[0]) * WIDTH / long_side
    cam.data.shift_y = (at[1] - 0.5) * HEIGHT / long_side
    cam.data.clip_start, cam.data.clip_end = distance * 0.005, max(distance * 200, 1000)
    noises = [random.Random(7 + i) for i in range(3)]
    waves = [[(rng.uniform(0.3, 2.2), rng.random() * 6.28) for _ in range(4)] for rng in noises]
    for frame in range(1, FRAMES + 1):
        t = (frame - 1) / max(FRAMES - 1, 1)
        # Mostly even speed with soft ends: it already moves on the first frame, so it cuts well.
        glide = 0.6 * t + 0.4 * t * t * (3 - 2 * t)
        side, up, far, sideways, lift = angle, height, distance, 0.0, 0.0
        for one in moves:
            if one == "push_in":
                far *= 1 + 0.16 * amount * (1 - glide)
            elif one == "pull_out":
                far *= 1 + 0.2 * amount * glide
            elif one == "orbit":
                side += 24 * amount * (glide - 0.5)
            elif one == "slide":
                sideways = 0.16 * amount * distance * (glide - 0.5)
            elif one == "crane":
                up += 16 * amount * (0.5 - glide)
            elif one == "rise":
                lift = 0.5 * amount * half.z * (glide - 0.5)
        out, right, above = seen_from(side, min(up, 89))
        middle = Vector(path[frame - 1])
        spot = middle + out * far + right * sideways + Vector((0, 0, lift))
        goal = middle + right * sideways * 0.35 + Vector((0, 0, lift))
        if shake:
            wobble = [sum(math.sin(2 * math.pi * f * frame / FPS + p) / (1 + f) for f, p in wave) for wave in waves]
            spot += (right * wobble[0] + above * wobble[1]) * 0.004 * shake * distance
            goal += (right * wobble[1] + above * wobble[2]) * 0.006 * shake * distance
        spot.z = max(spot.z, floor + 0.03 * half.length)
        for obj, point in ((cam, spot), (aim, goal), (focus, middle + out * nearest * 0.55)):
            obj.location = point
            obj.keyframe_insert("location", frame=frame)
    for obj in (cam, aim, focus):
        _linear(obj)
    # The opening that keeps all of the subject sharp to about three pixels, then `blur` times wider.
    if blur > 0:
        f, ahead, behind = lens / 1000, distance - nearest * 0.55, distance + nearest
        fuzz = 0.036 * 3 / 1920
        dof = cam.data.dof
        dof.use_dof, dof.focus_object = True, focus
        dof.aperture_fstop = min(max(f * f * (behind - ahead) / (fuzz * max(ahead - f, 1e-6) * behind) / blur, 0.5), 128)
        dof.aperture_blades = 9
    scene.frame_set(now)
    _framed.update(subject=thing, part=part)
    return cam


_framed = {}  # what shoot() framed, for the placement report


# ---------- checking a scene ----------


def look_over():
    """What is where, measured: the size and place of every thing, what the camera sees, and what looks wrong (floating,
    sunk, through each other, out of frame, too small, out of focus). joEdit puts it in its answer."""
    scene = bpy.context.scene
    graph = bpy.context.evaluated_depsgraph_get()
    things = _separate_things()
    on_set = [o for o in scene.objects if o.type == "MESH" and _is_stage(o) and not o.hide_render and not _is_copies(o) and o.name.split(".")[0] not in ("fog", "glow", "window shadow")]
    faults, listed = [], []

    def fault(code, level, evidence, fix):
        faults.append({"code": code, "level": level, "at": round((scene.frame_current - 1) / FPS, 2), "evidence": evidence, "fix": fix})

    boxes = {name: bounds(thing) for name, thing in things.items()}
    for name, thing in things.items():
        low, high = boxes[name]
        size = high - low
        listed.append({"thing": name, "size": [_short(v) for v in size], "at": [_short((low.x + high.x) / 2), _short((low.y + high.y) / 2), _short(low.z)]})
        flies = any(_root(o).get("floats") or o.animation_data or _root(o).animation_data or o.rigid_body for o in thing) or any(o.get("person") for o in {_root(o) for o in thing})
        under = [o.evaluated_get(graph) for o in on_set + [p for other, t in things.items() if other != name for p in parts(t)] if o.type == "MESH"]
        slack = max(0.006, 0.03 * size.z)
        # From the lowest points of the thing (its feet) straight down to whatever is below them.
        points = _points(thing) if not flies else np.empty((0, 3))
        feet = points[points[:, 2] < low.z + 0.3 * slack] if len(points) else points
        gaps = []
        for foot in feet[:: max(1, len(feet) // 24)]:
            hit = _first_hit(under, Vector(foot) + Vector((0, 0, slack)), Vector((0, 0, -1)))
            if hit:
                gaps.append(foot[2] - hit[0].z)
            elif _first_hit(under, Vector(foot), Vector((0, 0, 1))):
                gaps.append(0)  # it stands a little in uneven ground
        if not flies and gaps and min(gaps) > slack:
            fault("floating", "P1", f"{name} hangs {_short(min(gaps))} m above what is under it", f"place({_name(name)}, on=...), or lift=... if it is meant to float")
        elif not flies and not gaps and on_set and low.z > 0.01:
            fault("floating", "P1", f"nothing is under {name} (its lowest point is {_short(low.z)} m up)", "place(...) it, or place(..., lift=...) if it is meant to float")
        floor = [o for o in on_set if o.name.split(".")[0] in ("ground", "floor", "backdrop", "table top")]
        for ground_ in floor[:1]:
            level = _first_hit([ground_.evaluated_get(graph)], Vector(((low.x + high.x) / 2, (low.y + high.y) / 2, high.z + 1)), Vector((0, 0, -1)))
            if level and level[0].z - low.z > max(0.01, 0.06 * size.z) and not flies:
                fault("sunk", "P1", f"{name} goes {_short(level[0].z - low.z)} m into the floor", "place() it")
    faults += _overlaps(things, boxes, scene.frame_current)
    trees = [slot.material.node_tree for o in scene.objects if not o.hide_render for slot in o.material_slots if slot.material and slot.material.node_tree]
    for image in {node.image for tree in trees for node in tree.nodes if node.type == "TEX_IMAGE" and node.image}:
        if image.source == "FILE" and not image.packed_file and not os.path.exists(bpy.path.abspath(image.filepath)):
            fault("missing-picture", "P0", f"{os.path.basename(image.filepath)} is not there, so its surface is pink", "give the file's full path")
    answer = {"things": listed[:16]}
    cam = scene.camera
    if cam:
        answer["camera"] = _what_the_camera_sees(cam, things, fault, graph)
    answer["faults"] = faults
    return answer


def _name(name):
    return name.split(".")[0].replace(" ", "_")


def _short(value):
    return float(f"{value:.3g}")


def _separate_things():
    """The things in the scene, by name: groups, assets and people as they are; loose parts that touch are one thing."""
    loose, found = [], {}

    def add(name, solids):
        unique, n = name, 2
        while unique in found:
            unique, n = f"{name} {n}", n + 1
        found[unique] = solids

    for obj in bpy.context.scene.objects:
        if obj.parent or _is_stage(obj):
            continue
        solids = parts(obj)
        if solids and (obj.get("asset") or obj.get("person") or obj.type == "EMPTY"):
            add(obj.name.split(".")[0], solids)
        elif solids:
            loose.append((obj.name.split(".")[0], solids, bounds(solids)))
    while loose:
        name, solids, (low, high) = loose.pop()
        grew = True
        while grew:
            grew = False
            for other in list(loose):
                near = 0.002 * max((high - low).length, (other[2][1] - other[2][0]).length)
                if all(other[2][0][i] <= high[i] + near and other[2][1][i] >= low[i] - near for i in range(3)):
                    if (other[2][1] - other[2][0]).length > (high - low).length:
                        name = other[0]
                    solids = solids + other[1]
                    low, high = Vector(map(min, low, other[2][0])), Vector(map(max, high, other[2][1]))
                    loose.remove(other)
                    grew = True
        add(name, solids)
    return found


def _overlaps(things, boxes, frame):
    """Things that go through each other: only where both are whole things (assets, groups, people), since the parts of
    one modelled object are meant to overlap."""
    from mathutils.bvhtree import BVHTree

    whole = [n for n, solids in things.items() if any(o.get("asset") or o.get("person") or o.parent for o in {_root(s) for s in solids} | set(solids))]
    graph = bpy.context.evaluated_depsgraph_get()
    trees, found = {}, []

    def tree(name):
        if name not in trees:
            verts, faces = [], []
            for part in things[name]:
                ready = part.evaluated_get(graph)
                mesh = ready.to_mesh()
                start = len(verts)
                verts += [ready.matrix_world @ v.co for v in mesh.vertices]
                faces += [tuple(start + i for i in p.vertices) for p in mesh.polygons]
                ready.to_mesh_clear()
            trees[name] = BVHTree.FromPolygons(verts, faces)
        return trees[name]

    for i, a in enumerate(whole):
        for b in whole[i + 1 :]:
            (al, ah), (bl, bh) = boxes[a], boxes[b]
            deep = min(min(ah[k], bh[k]) - max(al[k], bl[k]) for k in range(3))
            if deep < 0.04 * min(min(ah - al), min(bh - bl)) or deep < 0.004:
                continue
            if sum(len(p.data.polygons) for n in (a, b) for p in things[n] if p.type == "MESH") > 400000:
                continue  # a tree against a tree: branches may cross
            roots = [{_root(p) for p in things[n]} for n in (a, b)]
            if any(one.get("seat") in {o.name for o in others} for one_side, others in (roots, roots[::-1]) for one in one_side):
                continue  # someone on their chair
            touching = len(tree(a).overlap(tree(b)))
            if touching > 12:
                found.append({"code": "overlap", "level": "P2", "at": round((frame - 1) / FPS, 2), "evidence": f"{a} and {b} go through each other (up to {_short(deep)} m)", "fix": "move one with place(..., at=...), seat a person with place(person, on=chair); fine if one rests in the other"})
    return found[:6]


def _what_the_camera_sees(cam, things, fault, graph):
    from bpy_extras.object_utils import world_to_camera_view

    scene = bpy.context.scene
    wanted = _framed.get("subject") or _subject or [p for solids in things.values() for p in solids]
    try:
        solids = [o for o in parts(wanted)]
        corners = _corners(solids)
    except (ReferenceError, ValueError):
        solids = [p for group_ in things.values() for p in group_]
        if not solids:
            return {}
        corners = _corners(solids)
    spots = [world_to_camera_view(scene, cam, c) for c in corners]
    left, right = min(s.x for s in spots), max(s.x for s in spots)
    low, high = min(s.y for s in spots), max(s.y for s in spots)
    ahead = [s.z for s in spots]
    place_ = cam.matrix_world.translation
    data = cam.data
    seen = {"lens": _short(data.lens), "from": [_short(v) for v in place_], "subject": {"fills": [_short(right - left), _short(high - low)], "middle": [_short((left + right) / 2), _short(1 - (low + high) / 2)]}}
    if max(ahead) <= 0:
        fault("behind-camera", "P0", "the subject is behind the camera", "shoot() frames it, or give camera() another target")
        return seen
    inside = max(0, min(right, 1) - max(left, 0)) * max(0, min(high, 1) - max(low, 0))
    whole = max((right - left) * (high - low), 1e-9)
    if inside / whole < 0.05 and inside < 0.2:
        fault("out-of-frame", "P0", "the subject is outside the picture", "shoot() frames it, or give camera() another target")
    elif max(right - left, high - low) < 0.2:
        fault("tiny-subject", "P1", f"the subject takes {inside * 100:.1f}% of the picture", "come closer: a higher fill in shoot(), or a longer lens")
    elif inside / whole < 0.8 and inside < 0.6 and not _framed.get("part"):
        fault("cropped", "P2", f"{100 - inside / whole * 100:.0f}% of the subject is cut off by the edge", "a lower fill, or another at=; fine for a close-up")
    # Does something stand in the way? Rays from the camera to points on the subject.
    solids_seen = [o.evaluated_get(graph) for o in scene.objects if o.type == "MESH" and not o.hide_render and o.visible_camera and not _is_copies(o) and o.name.split(".")[0] != "fog"]
    own = {o.name for o in solids}
    middle = sum(corners, Vector()) / len(corners)
    size = max((c - middle).length for c in corners)
    blocked, by = 0, ""
    rng = random.Random(3)
    for _ in range(24):
        goal = middle + Vector((rng.uniform(-0.4, 0.4), rng.uniform(-0.4, 0.4), rng.uniform(-0.4, 0.4))) * size
        hit = _first_hit(solids_seen, place_, (goal - place_).normalized())
        if hit and hit[2].name not in own and (hit[0] - place_).length < (goal - place_).length - size * 0.6:
            blocked, by = blocked + 1, hit[2].name
    if blocked > 12:
        fault("hidden-subject", "P0", f"{by} stands between the camera and the subject", "move it, or change shoot(angle=...)")
    if data.dof.use_dof:
        at = data.dof.focus_distance
        if data.dof.focus_object:
            at = -(cam.matrix_world.inverted() @ data.dof.focus_object.evaluated_get(graph).matrix_world.translation).z
        seen["focus"], seen["fstop"] = _short(at), _short(data.dof.aperture_fstop)
        f = data.lens / 1000
        nearest = min(max(min(ahead), 1e-3), max(ahead))
        target = min(max(at, nearest), max(ahead))
        smear = f * f / data.dof.aperture_fstop / max(at - f, 1e-6) * abs(target - at) / target / 0.036 * WIDTH
        if smear > 8:
            fault("out-of-focus", "P1", f"focus is at {_short(at)} m and the subject at {_short(nearest)} to {_short(max(ahead))} m (blurred by {smear:.0f} pixels)", "shoot() focuses on the subject, or move the focus object")
    return seen


# ---------- render settings (called by joEdit before the scene script) ----------


def _engine_name(engine):
    names = [item.identifier for item in bpy.types.RenderSettings.bl_rna.properties["engine"].enum_items]
    if engine == "cycles":
        return "CYCLES"
    return "BLENDER_EEVEE_NEXT" if "BLENDER_EEVEE_NEXT" in names else "BLENDER_EEVEE"


def setup(settings):
    """Size, frame rate, length, engine and quality for this render."""
    global FPS, FRAMES, WIDTH, HEIGHT, LETTERS, ASSETS
    FPS, FRAMES = settings["fps"], settings["frames"]
    WIDTH, HEIGHT = settings["width"], settings["height"]
    LETTERS = settings["letters"]
    ASSETS = settings.get("assets", "")
    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "assets.json"), encoding="utf8") as file:
        CATALOGUE.update(json.load(file))
    scene = bpy.context.scene
    render = scene.render
    render.resolution_x, render.resolution_y = WIDTH, HEIGHT
    render.resolution_percentage = 100
    # Blender counts in whole frames a second and a divisor: 29.97 is 30 / 1.001.
    render.fps = max(1, round(FPS))
    render.fps_base = render.fps / FPS
    scene.frame_start, scene.frame_end = 1, FRAMES
    render.engine = _engine_name(settings["engine"])
    render.film_transparent = settings["transparent"]
    render.image_settings.file_format = "PNG"
    render.image_settings.color_mode = "RGBA" if render.film_transparent else "RGB"
    render.image_settings.compression = 5  # these frames are only passed on: writing them fast matters, not their size
    if render.engine == "CYCLES":
        cycles_quality(settings["samples"])
    else:
        scene.eevee.taa_render_samples = settings["samples"]
        if hasattr(scene.eevee, "use_raytracing"):
            scene.eevee.use_raytracing = True  # real reflections and refraction (glass, chrome, wet floors)
    # Soft motion blur makes movement look filmed rather than computed.
    render.use_motion_blur = True
    color_view(settings["view"])


device = "CPU"  # what Cycles renders on, for joEdit's answer


def cycles_quality(samples):
    """Cycles, set up for film frames in seconds: the GPU traces and cleans up the picture, what does not change between
    frames is kept, and a pixel stops when it is clean. Measured on an M5 Pro at 1080p and 64 samples: 5.8 s a frame
    with Blender's own settings, 1.7 s with these."""
    global device
    scene = bpy.context.scene
    cycles = scene.cycles
    device = _use_gpu()
    cycles.device = "CPU" if device == "CPU" else "GPU"
    cycles.samples = samples
    cycles.use_adaptive_sampling, cycles.adaptive_threshold = True, 0.05 if samples <= 32 else 0.03
    cycles.use_denoising = True
    cycles.denoising_input_passes = "RGB_ALBEDO_NORMAL"
    if hasattr(cycles, "denoising_use_gpu"):
        cycles.denoising_use_gpu = device != "CPU"
    scene.render.use_persistent_data = True
    # Enough bounces for a full glass in front of a mirror; light focused by glass (caustics) would only add sparks.
    cycles.max_bounces, cycles.diffuse_bounces, cycles.glossy_bounces = 12, 3, 4
    cycles.transmission_bounces, cycles.transparent_max_bounces, cycles.volume_bounces = 12, 16, 0
    cycles.caustics_reflective = cycles.caustics_refractive = False
    cycles.sample_clamp_indirect = 6


def _use_gpu():
    """Turn on the GPU (Metal on Apple, OptiX or CUDA on NVIDIA, HIP on AMD, oneAPI on Intel) and answer its name, or
    "CPU". Only the GPU: sharing frames with the processor was slower."""
    addon = bpy.context.preferences.addons.get("cycles")
    for kind in ("METAL", "OPTIX", "CUDA", "HIP", "ONEAPI") if addon else ():
        try:
            addon.preferences.compute_device_type = kind
            addon.preferences.get_devices()
        except TypeError:
            continue  # not in this Blender
        found = [d for d in addon.preferences.devices if d.type == kind]
        if found:
            for one in addon.preferences.devices:
                one.use = one.type == kind
            return f"{found[0].name} ({kind.capitalize() if kind != 'ONEAPI' else 'oneAPI'})"
    return "CPU"


def color_view(name="Standard"):
    """How colors are shown. "Standard": exactly as given ("#FFFFFF" is white, brand colors match 2D graphics).
    "AgX" (the default for scenes): soft, film-like highlights that never clip, but every color a little duller."""
    settings = bpy.context.scene.view_settings
    known = {"standard": "Standard", "agx": "AgX", "filmic": "Filmic", "khronos pbr neutral": "Khronos PBR Neutral"}
    try:
        settings.view_transform = known.get(name.lower(), name)
    except TypeError:
        raise ValueError(f"Unknown color view {name!r}. Views: Standard, AgX, Filmic, Khronos PBR Neutral") from None
    settings.look = "None"
    if settings.view_transform == "AgX":
        settings.look = "AgX - Medium High Contrast"  # plain AgX is made to be graded and looks flat as it is
    settings.exposure = 0
    settings.gamma = 1
