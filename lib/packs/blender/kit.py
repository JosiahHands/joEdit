# joEdit's 3D kit: short helpers for building Blender scenes in a few lines.
# Scene scripts run with everything here already imported, plus `bpy` (Blender's full Python API).
# Sizes are in meters, angles in degrees, colors are "#RRGGBB", times are frames (use seconds(s) to convert).
import math
import os

import bpy
from mathutils import Vector
from mathutils.geometry import interpolate_bezier

# Filled in by setup() from the render settings, so scripts can plan their animation.
FPS = 30
FRAMES = 1
WIDTH = 1920
HEIGHT = 1080
FONTS = ""  # folder with joEdit's fonts (install fonts), may be empty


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


def material(color="#FFFFFF", metal=0.0, rough=0.4, glow=0.0, glass=False, name=None):
    """A surface: color, how metallic (0..1), how rough (0 mirror .. 1 matte), glow (light it gives off), glass."""
    mat = bpy.data.materials.new(name or f"material {color}")
    try:
        mat.use_nodes = True
    except AttributeError:
        pass
    shader = mat.node_tree.nodes.get("Principled BSDF")
    shader.inputs["Base Color"].default_value = hex_color(color)
    shader.inputs["Metallic"].default_value = metal
    shader.inputs["Roughness"].default_value = rough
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


def shape(kind="cube", location=(0, 0, 0), size=1.0, rotation=(0, 0, 0), material=None, bevel=0.0):
    """A basic shape: cube, sphere, cylinder, cone, torus, plane or monkey. size = about its width in meters."""
    add = {
        "cube": lambda: bpy.ops.mesh.primitive_cube_add(size=size),
        "sphere": lambda: bpy.ops.mesh.primitive_uv_sphere_add(radius=size / 2, segments=64, ring_count=32),
        "cylinder": lambda: bpy.ops.mesh.primitive_cylinder_add(radius=size / 2, depth=size, vertices=64),
        "cone": lambda: bpy.ops.mesh.primitive_cone_add(radius1=size / 2, depth=size, vertices=64),
        "torus": lambda: bpy.ops.mesh.primitive_torus_add(major_radius=size / 2, minor_radius=size / 6, major_segments=64, minor_segments=24),
        "plane": lambda: bpy.ops.mesh.primitive_plane_add(size=size),
        "monkey": lambda: bpy.ops.mesh.primitive_monkey_add(size=size),
    }
    if kind not in add:
        raise ValueError(f"Unknown shape {kind!r}. Shapes: {', '.join(add)}")
    add[kind]()
    obj = bpy.context.active_object
    if kind != "cube" and kind != "plane":
        bpy.ops.object.shade_smooth()
    if bevel:
        modifier = obj.modifiers.new("bevel", "BEVEL")
        modifier.width = bevel
        modifier.segments = 4
        bpy.ops.object.shade_smooth()
    return _finish(obj, location, rotation, material)


def _plain(name):
    return "".join(c for c in name.lower() if c.isalnum())


def font_path(font):
    """A font file from a .ttf/.otf path or a joEdit font name ("Bebas Neue", "BebasNeue", "inter")."""
    if os.path.isfile(font):
        return font
    wanted = _plain(os.path.splitext(font)[0] if font.lower().endswith((".ttf", ".otf")) else font)
    names = sorted(os.listdir(FONTS)) if FONTS and os.path.isdir(FONTS) else []
    for name in names:
        if name.lower().endswith((".ttf", ".otf")) and _plain(os.path.splitext(name)[0]) == wanted:
            return os.path.join(FONTS, name)
    known = ", ".join(os.path.splitext(n)[0] for n in names if n.lower().endswith((".ttf", ".otf")))
    raise ValueError(f"Unknown font {font!r}. joEdit's fonts: {known}. Or give the path of a .ttf or .otf file.")


def text3d(text, size=1.0, depth=0.15, bevel=0.02, font=None, material=None, location=(0, 0, 0), rotation=(90, 0, 0)):
    """Solid 3D letters, centered on `location`, standing up and facing the camera (-Y) by default.
    font: a .ttf/.otf path, or a joEdit font name like "Bebas Neue" or "Montserrat" (an unknown name is an error)."""
    script = _unshaped_script(text)
    if script:
        raise ValueError(
            f"3D text cannot write {script} letters: Blender does not join them or write right to left, so they would "
            "come out broken. Make the words with joEdit's graphics title (2D, shaped correctly; a see-through .mov) "
            "and lay them over the 3D render with video overlay."
        )
    letters = bpy.data.curves.new("letters", type="FONT")
    letters.body = text
    letters.size = size
    letters.align_x = "CENTER"
    letters.align_y = "CENTER"
    if font:
        letters.font = bpy.data.fonts.load(font_path(font), check_existing=True)
    # The letters' outlines, cleaned: fonts have tiny back-and-forth steps and specks in their outlines that a
    # bevel turns into long spikes (Bebas Neue's "A", hand-drawn fonts). Steps smaller than the bevel are merged.
    source = bpy.data.objects.new("letters", letters)
    bpy.context.scene.collection.objects.link(source)
    curve = bpy.data.curves.new("text", type="CURVE")
    curve.dimensions = "2D"
    curve.fill_mode = "BOTH"
    _clean_outlines(source, curve, tolerance=max(0.004 * size, 0.6 * bevel))
    bpy.data.objects.remove(source, do_unlink=True)
    bpy.data.curves.remove(letters)
    curve.extrude = depth / 2
    curve.bevel_depth = bevel
    curve.bevel_resolution = 4
    obj = bpy.data.objects.new("text", curve)
    bpy.context.scene.collection.objects.link(obj)
    return _finish(obj, location, rotation, material)


def _unshaped_script(text):
    """The writing system Blender's text cannot shape (right-to-left, or letters that join or stack), or None.
    The same ranges as unshaped_script in 3d.rs."""
    ranges = [
        ("Hebrew", 0x0590, 0x05FF), ("Hebrew", 0xFB1D, 0xFB4F),
        ("Arabic", 0x0600, 0x06FF), ("Arabic", 0x0750, 0x077F), ("Arabic", 0x0870, 0x08FF), ("Arabic", 0xFB50, 0xFDFF), ("Arabic", 0xFE70, 0xFEFF),
        ("right-to-left", 0x0700, 0x074F), ("right-to-left", 0x0780, 0x086F), ("right-to-left", 0x10800, 0x10FFF), ("right-to-left", 0x1E800, 0x1EFFF),
        ("Indic", 0x0900, 0x0DFF), ("Thai and Lao", 0x0E00, 0x0EFF),
        ("Tibetan, Myanmar, Khmer and Mongolian", 0x0F00, 0x109F), ("Tibetan, Myanmar, Khmer and Mongolian", 0x1780, 0x18AF),
    ]
    for char in text:
        for name, low, high in ranges:
            if low <= ord(char) <= high:
                return name
    return None


def _clean_outlines(source, curve, tolerance):
    """Copy the outlines of a text object into `curve` as the lines Blender would draw them with, cleaned for a
    bevel. Font outlines have tiny back-and-forth steps, curls and specks (Bebas Neue's "A", hand-drawn fonts) and
    needle-sharp corners, and a bevel turns each into a long spike: points closer than `tolerance` are merged,
    lines that turn straight back are cut, sharp corners are blunted and specks dropped."""
    depsgraph = bpy.context.evaluated_depsgraph_get()
    evaluated = source.evaluated_get(depsgraph)
    outlines = evaluated.to_curve(depsgraph)
    for spline in outlines.splines:
        given = spline.bezier_points
        line = []
        for i, start in enumerate(given):
            end = given[(i + 1) % len(given)]
            if start.handle_right_type == "VECTOR" and end.handle_left_type == "VECTOR":
                line.append(start.co.xy.copy())  # a straight step
            else:
                steps = interpolate_bezier(start.co, start.handle_right, end.handle_left, end.co, spline.resolution_u + 1)
                line.extend(point.xy.copy() for point in steps[:-1])
        line = _clean_line(line, tolerance)
        xs, ys = [p.x for p in line], [p.y for p in line]
        if len(line) < 3 or (max(xs) - min(xs) < 2 * tolerance and max(ys) - min(ys) < 2 * tolerance):
            continue  # a speck
        copy = curve.splines.new("POLY")
        copy.points.add(len(line) - 1)
        for target, point in zip(copy.points, line):
            target.co = (point.x, point.y, 0, 1)
        copy.use_cyclic_u = True
        copy.use_smooth = spline.use_smooth
    evaluated.to_curve_clear()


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
    if kind in ("glb", "gltf"):
        bpy.ops.import_scene.gltf(filepath=path)
    elif kind == "obj":
        bpy.ops.wm.obj_import(filepath=path)
    elif kind == "fbx":
        bpy.ops.import_scene.fbx(filepath=path)
    elif kind == "stl":
        bpy.ops.wm.stl_import(filepath=path)
    elif kind == "ply":
        bpy.ops.wm.ply_import(filepath=path)
    else:
        raise ValueError(f"Can't load .{kind} models. Use .glb, .gltf, .obj, .fbx, .stl or .ply")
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
    """A camera circling `target` over the whole render (or `frames` frames). turns 1 = full circle."""
    cam = camera(target=target, lens=lens)
    frames = frames or FRAMES
    for frame in range(1, frames + 1, max(1, frames // 48)):
        angle = math.radians(start + 360 * turns * (frame - 1) / max(1, frames - 1))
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


# ---------- render settings (called by joEdit before the scene script) ----------


def _engine_name(engine):
    names = [item.identifier for item in bpy.types.RenderSettings.bl_rna.properties["engine"].enum_items]
    if engine == "cycles":
        return "CYCLES"
    return "BLENDER_EEVEE_NEXT" if "BLENDER_EEVEE_NEXT" in names else "BLENDER_EEVEE"


def setup(settings):
    """Size, frame rate, length, engine and quality for this render."""
    global FPS, FRAMES, WIDTH, HEIGHT, FONTS
    FPS, FRAMES = settings["fps"], settings["frames"]
    WIDTH, HEIGHT = settings["width"], settings["height"]
    FONTS = settings.get("fonts", "")
    scene = bpy.context.scene
    render = scene.render
    render.resolution_x, render.resolution_y = WIDTH, HEIGHT
    render.resolution_percentage = 100
    render.fps = FPS
    scene.frame_start, scene.frame_end = 1, FRAMES
    render.engine = _engine_name(settings["engine"])
    render.film_transparent = settings.get("transparent", False)
    render.image_settings.file_format = "PNG"
    render.image_settings.color_mode = "RGBA" if render.film_transparent else "RGB"
    samples = settings["samples"]
    if render.engine == "CYCLES":
        scene.cycles.samples = samples
        scene.cycles.use_denoising = True
        try:  # use the GPU when there is one (Metal on Apple, CUDA/OptiX on NVIDIA)
            prefs = bpy.context.preferences.addons["cycles"].preferences
            for kind in ("METAL", "OPTIX", "CUDA", "HIP", "ONEAPI"):
                try:
                    prefs.compute_device_type = kind
                    prefs.get_devices()
                    if any(d.type == kind for d in prefs.devices):
                        for d in prefs.devices:
                            d.use = True
                        scene.cycles.device = "GPU"
                        break
                except TypeError:
                    continue
        except Exception:
            pass
    else:
        scene.eevee.taa_render_samples = samples
        if hasattr(scene.eevee, "use_raytracing"):
            scene.eevee.use_raytracing = True  # real reflections and refraction (glass, chrome, wet floors)
    # Soft motion blur makes movement look filmed rather than computed.
    render.use_motion_blur = settings.get("motion_blur", True)
    color_view(settings.get("view", "AgX"))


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
    settings.exposure = 0
    settings.gamma = 1
