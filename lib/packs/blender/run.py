# Runs inside Blender (started by 3d.rs): sets up the render, runs the scene script, renders PNG frames.
# Usage: blender -b --factory-startup --python run.py -- <settings.json>
# settings: {script, folder, width, height, fps, frames, engine, samples, transparent, fonts, assets, still, printed, view,
#            result, passes, check}
# It writes the frames to folder/, each pass to folder/<pass>/, and what it found out (the placement report, the device,
# seconds a frame, credits) to `result` as JSON.
import contextlib
import json
import math
import os
import sys
import time
import traceback

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import bpy
import kit
import numpy as np
from mathutils import Vector

settings = json.load(open(sys.argv[sys.argv.index("--") + 1], encoding="utf8"))
folder = settings["folder"]
os.makedirs(folder, exist_ok=True)
scene = bpy.context.scene


# ---------- the scene script ----------


def alive(obj):
    """False if the script already deleted this object (for example with clear() or rig())."""
    try:
        return obj.name in bpy.data.objects
    except ReferenceError:
        return False


def run_script():
    kit.clear()
    kit.setup(settings)
    # Default stage, so even a script that only adds objects gives a good-looking picture.
    # Scripts replace any of it by calling camera() or shoot(), sky() or rig(), studio_light() themselves.
    kit.sky("#101014")
    default_world = scene.world.node_tree.nodes[0]
    default_camera = kit.camera()
    default_lights = kit.studio_light("soft")

    # Run the scene script with the whole kit (and bpy) ready to use.
    script = settings["script"]
    scope = {name: getattr(kit, name) for name in dir(kit) if not name.startswith("_")}
    scope.update({"bpy": bpy, "kit": kit, "__name__": "__main__", "__file__": script})
    # The script's print() output goes to a file that joEdit shows (Blender's own log is not shown).
    with open(settings["printed"], "w", encoding="utf8") as printed, contextlib.redirect_stdout(printed):
        try:
            exec(compile(open(script, encoding="utf8").read(), script, "exec"), scope)
        except Exception as error:
            # Show the error from the scene script itself (skipping this file's line), then stop.
            lines = traceback.format_exception(type(error), error, error.__traceback__.tb_next)
            print("Error in the scene script:\n" + "".join(lines), file=sys.stderr)
            sys.exit(2)

    # If the script made its own camera or lights, the defaults step aside.
    own_lights = any(o.type == "LIGHT" and o not in [light for light in default_lights if alive(light)] for o in scene.objects)
    own_camera = scene.camera is not None and not (alive(default_camera) and scene.camera is default_camera)
    if not own_camera:
        try:
            kit.shoot(move="static", fill=0.55)  # frames whatever the script made
        except ValueError:
            pass  # nothing solid to frame
        if scene.camera is None:
            kit.camera()
    if alive(default_camera) and scene.camera is not default_camera:
        target = default_camera.constraints[0].target
        bpy.data.objects.remove(default_camera, do_unlink=True)
        bpy.data.objects.remove(target, do_unlink=True)
    if own_lights:
        for light in [light for light in default_lights if alive(light)]:
            bpy.data.objects.remove(light, do_unlink=True)
    else:
        try:
            untouched = scene.world.node_tree.nodes[0] == default_world
        except ReferenceError:
            untouched = False
        if untouched and all(alive(light) for light in default_lights) and not any(kit._is_stage(o) for o in scene.objects):
            with contextlib.suppress(ValueError):
                kit.rig("soft_product")
    if scene.rigidbody_world or any(m.type == "CLOTH" for o in scene.objects for m in o.modifiers):
        with contextlib.suppress(RuntimeError):
            bpy.ops.ptcache.bake_all(bake=True)  # falling and folding, worked out before the first frame


def middle_frame():
    return 1 + (scene.frame_end - 1) // 2


def render_to(path):
    """Render the frame the scene is at; answers the seconds it took."""
    scene.render.filepath = path
    started = time.time()
    bpy.ops.render.render(write_still=True)
    return time.time() - started


# ---------- passes: the same shot as clay, depth, normals, mask, pose ----------
# For picture and video models that follow a layout, and for compositing. Sharp (no lens or motion blur), solid (glass
# too), and lined up with the picture pixel for pixel.


def write_png(path, pixels):
    """Save 0..1 values as an 8-bit PNG, exactly as given (no color management)."""
    import OpenImageIO as oiio

    pixels = np.ascontiguousarray(np.clip(pixels * 255 + 0.5, 0, 255).astype(np.uint8))
    height, width, channels = pixels.shape
    os.makedirs(os.path.dirname(path), exist_ok=True)
    file = oiio.ImageOutput.create(path)
    spec = oiio.ImageSpec(width, height, channels, "uint8")
    spec.attribute("png:compressionLevel", 3)
    file.open(path, spec)
    file.write_image(pixels)
    file.close()


def read_layers(path):
    """The layers of an EXR: {"Combined": array, "Depth": array, "Normal": array}."""
    import OpenImageIO as oiio

    file = oiio.ImageInput.open(path)
    layers, index = {}, 0
    while file.seek_subimage(index, 0):
        spec = file.spec()
        pixels = file.read_image(index, 0, 0, spec.nchannels, "float").reshape(spec.height, spec.width, spec.nchannels)
        for i, name in enumerate(spec.channelnames):
            place = name.split(".")
            layers.setdefault(place[-2] if len(place) > 1 else "Combined", {})[place[-1]] = pixels[..., i]
        index += 1
    file.close()
    return layers


def stack(layer, names):
    return np.stack([layer[name] for name in names], axis=-1)


# Bones of a person by OpenPose's joints, for the skeletons joEdit's people and Mixamo's use.
JOINTS = {
    "neck": ("Bip01 Neck", "mixamorig:Neck"), "r_shoulder": ("Bip01 R UpperArm", "mixamorig:RightArm"), "r_elbow": ("Bip01 R Forearm", "mixamorig:RightForeArm"),
    "r_wrist": ("Bip01 R Hand", "mixamorig:RightHand"), "l_shoulder": ("Bip01 L UpperArm", "mixamorig:LeftArm"), "l_elbow": ("Bip01 L Forearm", "mixamorig:LeftForeArm"),
    "l_wrist": ("Bip01 L Hand", "mixamorig:LeftHand"), "r_hip": ("Bip01 R Thigh", "mixamorig:RightUpLeg"), "r_knee": ("Bip01 R Calf", "mixamorig:RightLeg"),
    "r_ankle": ("Bip01 R Foot", "mixamorig:RightFoot"), "l_hip": ("Bip01 L Thigh", "mixamorig:LeftUpLeg"), "l_knee": ("Bip01 L Calf", "mixamorig:LeftLeg"),
    "l_ankle": ("Bip01 L Foot", "mixamorig:LeftFoot"), "head": ("Bip01 Head", "mixamorig:Head"),
}
LIMBS = [("neck", "r_shoulder"), ("neck", "l_shoulder"), ("r_shoulder", "r_elbow"), ("r_elbow", "r_wrist"), ("l_shoulder", "l_elbow"), ("l_elbow", "l_wrist"), ("neck", "r_hip"), ("r_hip", "r_knee"), ("r_knee", "r_ankle"), ("neck", "l_hip"), ("l_hip", "l_knee"), ("l_knee", "l_ankle"), ("neck", "nose"), ("nose", "r_eye"), ("r_eye", "r_ear"), ("nose", "l_eye"), ("l_eye", "l_ear")]
COLORS = [(255, 0, 0), (255, 85, 0), (255, 170, 0), (255, 255, 0), (170, 255, 0), (85, 255, 0), (0, 255, 0), (0, 255, 85), (0, 255, 170), (0, 255, 255), (0, 170, 255), (0, 85, 255), (0, 0, 255), (85, 0, 255), (170, 0, 255), (255, 0, 255), (255, 0, 170), (255, 0, 85)]
ORDER = ["nose", "neck", "r_shoulder", "r_elbow", "r_wrist", "l_shoulder", "l_elbow", "l_wrist", "r_hip", "r_knee", "r_ankle", "l_hip", "l_knee", "l_ankle", "r_eye", "l_eye", "r_ear", "l_ear"]


def people():
    return [o for o in scene.objects if o.type == "ARMATURE" and not o.hide_render and any(name in o.pose.bones for name in JOINTS["neck"])]


def draw_pose(path, width, height):
    """The people's skeletons as OpenPose draws them, on black."""
    from bpy_extras.object_utils import world_to_camera_view

    canvas = np.zeros((height, width, 3), np.float32)
    thick = max(2.0, 0.004 * max(width, height))
    ys, xs = np.mgrid[0:height, 0:width].astype(np.float32)
    for body in people():
        spots = {}
        for joint, names in JOINTS.items():
            bone = next((body.pose.bones[n] for n in names if n in body.pose.bones), None)
            if bone:
                spots[joint] = body.matrix_world @ bone.head
        # The face, from the head: its bone sits at the top of the neck.
        if "head" in spots and "r_shoulder" in spots and "l_shoulder" in spots:
            head = next(body.pose.bones[n] for n in JOINTS["head"] if n in body.pose.bones)
            rest = (body.matrix_world.to_3x3() @ body.data.bones[head.name].matrix_local.to_3x3()).inverted()
            turned = (body.matrix_world.to_3x3() @ head.matrix.to_3x3()) @ rest @ kit._root(body).matrix_world.to_3x3().normalized()
            up, front = (turned @ Vector((0, 0, 1))).normalized(), (turned @ Vector((0, -1, 0))).normalized()
            side = front.cross(up)
            size = (spots["r_shoulder"] - spots["l_shoulder"]).length / 0.36
            to_camera = (scene.camera.matrix_world.translation - spots["head"]).normalized()
            # out, high, across; and which way the point looks: one turned away from the camera is left out, as OpenPose
            # does, or a picture model paints a face on the back of the head.
            face = {"nose": (0.12, 0.06, 0, front), "r_eye": (0.1, 0.1, 0.032, front + side * 0.5), "l_eye": (0.1, 0.1, -0.032, front - side * 0.5), "r_ear": (0.0, 0.08, 0.075, side), "l_ear": (0.0, 0.08, -0.075, -side)}
            for joint, (out, high, across, looks) in face.items():
                if looks.normalized().dot(to_camera) > -0.3:
                    spots[joint] = spots["head"] + (front * out + up * high + side * across) * size
        flat = {}
        for joint, point in spots.items():
            seen = world_to_camera_view(scene, scene.camera, point)
            if seen.z > 0:
                flat[joint] = (seen.x * width, (1 - seen.y) * height)
        for (a, b), color in zip(LIMBS, COLORS):
            if a in flat and b in flat:
                (x0, y0), (x1, y1) = flat[a], flat[b]
                along = np.clip(((xs - x0) * (x1 - x0) + (ys - y0) * (y1 - y0)) / max((x1 - x0) ** 2 + (y1 - y0) ** 2, 1e-6), 0, 1)
                near = np.hypot(xs - x0 - along * (x1 - x0), ys - y0 - along * (y1 - y0)) < thick * np.sqrt(np.maximum(1 - (2 * along - 1) ** 2, 0.1))
                canvas[near] = np.array(color, np.float32) / 255 * 0.6
        for joint, color in zip(ORDER, COLORS):
            if joint in flat:
                canvas[np.hypot(xs - flat[joint][0], ys - flat[joint][1]) < thick] = np.array(color, np.float32) / 255
    write_png(path, canvas)


def camera_facts():
    """Where the camera is at this frame, as other programs expect it: pixels, and meters."""
    cam, render = scene.camera, scene.render
    width, height = render.resolution_x, render.resolution_y
    pixels = cam.data.lens / cam.data.sensor_width * max(width, height)
    return {
        "frame": scene.frame_current,
        "cameraToWorld": [[round(v, 6) for v in row] for row in cam.matrix_world],
        "fx": round(pixels, 3), "fy": round(pixels, 3),
        "cx": round(width / 2 - cam.data.shift_x * max(width, height), 3), "cy": round(height / 2 + cam.data.shift_y * max(width, height), 3),
    }


def clay_material(color="#B4B4B4"):
    return kit.material(color, rough=0.85, name="clay")


def make_passes(frames, wanted):
    """Render the asked passes for these frames, each into folder/<pass>/<frame>.png."""
    render, layer, cam = scene.render, bpy.context.view_layer, scene.camera
    width, height = render.resolution_x, render.resolution_y
    name = lambda what, frame: os.path.join(folder, what, f"{frame:04d}.png")
    report = {}
    if "pose" in wanted and not people():
        raise ValueError("The pose pass needs a person in the scene: person(\"man_coat\", \"walk\").")
    subject = {o.name for o in kit.parts(kit._framed.get("subject") or kit._subject_or_all())} if "mask" in wanted else set()
    render.use_motion_blur = False
    cam.data.dof.use_dof = False
    render.engine = "CYCLES"
    for obj in scene.objects:
        if obj.name.split(".")[0] in ("fog", "glow", "window shadow"):
            obj.hide_render = True
    facts = []
    if wanted & {"clay", "depth", "normal"}:
        # One render gives all three: every surface clay, in plain even light.
        kit.cycles_quality(24 if "clay" in wanted else 4)
        scene.cycles.max_bounces = 2
        layer.material_override = clay_material()
        layer.use_pass_z = layer.use_pass_normal = True
        hidden = [o for o in scene.objects if o.type == "LIGHT" and not o.hide_render]
        for light in hidden:
            light.hide_render = True
        nodes, links, output = kit._world()
        sky = nodes.new("ShaderNodeBackground")
        sky.inputs["Color"].default_value, sky.inputs["Strength"].default_value = (0.8, 0.8, 0.8, 1), 0.7
        links.new(sky.outputs[0], output.inputs["Surface"])
        key = kit.sun(45, -40, 1.6, "#FFFFFF", 12)
        style = render.image_settings
        if hasattr(style, "media_type"):
            style.media_type = "MULTI_LAYER_IMAGE"
        style.file_format, style.color_depth = "OPEN_EXR_MULTILAYER", "32"
        render.film_transparent = False
        exr = os.path.join(folder, "layers.exr")
        near, far = 0.0, np.inf
        for frame in frames:
            scene.frame_set(frame)
            turn = cam.matrix_world.to_quaternion().to_matrix()
            key.rotation_euler = (turn @ Vector((-0.45, 0.6, 0.66))).to_track_quat("Z", "Y").to_euler()
            render_to(exr)
            layers = read_layers(exr)
            if "clay" in wanted:
                light = np.clip(stack(layers["Combined"], "RGB"), 0, 1)
                write_png(name("clay", frame), np.where(light <= 0.0031308, light * 12.92, 1.055 * np.power(np.maximum(light, 1e-9), 1 / 2.4) - 0.055))
            if "normal" in wanted:
                world = stack(layers["Normal"], "XYZ")
                toward = world @ np.array(turn, np.float32)  # as the camera sees them: x right, y up, z to the camera
                length = np.linalg.norm(world, axis=-1, keepdims=True)
                write_png(name("normal", frame), np.where(length > 0.1, toward / np.maximum(length, 1e-6) * 0.5 + 0.5, np.array([0.5, 0.5, 1.0], np.float32)))
            if "depth" in wanted:
                away = next(iter(next(layers[k] for k in ("Depth", "Z") if k in layers).values()))
                closeness = np.where(away < 1e9, 1 / np.maximum(away, 1e-4), 0).astype(np.float32)
                solid = closeness[closeness > 0]
                if solid.size:
                    near, far = max(near, float(np.percentile(solid, 99.8))), min(far, float(np.percentile(solid, 2)))
                os.makedirs(os.path.join(folder, "depth"), exist_ok=True)
                np.save(os.path.join(folder, "depth", f"{frame:04d}.npy"), closeness.astype(np.float16) if closeness.max() < 6e4 else closeness)
        if "depth" in wanted:
            # One range for the whole shot, so the map does not pulse: near = white, far = black.
            far = 0.0 if far == np.inf else far * 0.85
            for frame in frames:
                raw = os.path.join(folder, "depth", f"{frame:04d}.npy")
                closeness = np.load(raw).astype(np.float32)
                write_png(name("depth", frame), np.repeat(np.clip((closeness - far) / max(near - far, 1e-9), 0, 1)[..., None], 3, axis=-1))
                os.remove(raw)
            report["depthMeters"] = {"white": kit._short(1 / max(near, 1e-9)), "black": kit._short(1 / far) if far else None}
        layer.material_override = None
        os.remove(exr)
        bpy.data.objects.remove(key, do_unlink=True)
        for light in hidden:
            light.hide_render = False
        if hasattr(style, "media_type"):
            style.media_type = "IMAGE"
        style.file_format = "PNG"
        style.color_depth = "8"
    if "mask" in wanted:
        # Everything but the subject cuts it out where it stands in front.
        for obj in scene.objects:
            obj.is_holdout = obj.name not in subject
        render.film_transparent = True
        render.image_settings.color_mode = "RGBA"
        kit.cycles_quality(12)
        scene.cycles.use_denoising, scene.cycles.max_bounces = False, 0
        layer.material_override = clay_material()
        png = os.path.join(folder, "mask.png")
        for frame in frames:
            scene.frame_set(frame)
            render_to(png)
            import OpenImageIO as oiio

            alpha = oiio.ImageBuf(png).get_pixels(oiio.FLOAT)[..., 3:4]
            write_png(name("mask", frame), np.repeat(alpha, 3, axis=-1))
        layer.material_override = None
        os.remove(png)
    for frame in frames:
        scene.frame_set(frame)
        if "pose" in wanted:
            draw_pose(name("pose", frame), width, height)
        facts.append(camera_facts())
    with open(os.path.join(folder, "camera.json"), "w", encoding="utf8") as file:
        json.dump({"width": width, "height": height, "fps": settings["fps"], "axes": "Blender: x right, y up, the camera looks along -z; the world is z up, in meters", "frames": facts}, file)
    return report


# ---------- check: a look at the whole scene before the long render ----------


def check(result):
    """Pictures for the check sheet (first, middle and last frame, clay, from above, from the left) and the seconds a
    finished frame takes."""
    render, cam = scene.render, scene.camera
    width, height = render.resolution_x, render.resolution_y
    middle = middle_frame()
    small = max(10, round(100 * 640 / max(width, height)))
    # The middle at full quality, twice: the first render of a scene also loads it.
    scene.frame_set(middle)
    loading = render_to(os.path.join(folder, "middle.png"))
    scene.frame_set(min(middle + 1, scene.frame_end) if scene.frame_end > 1 else 1)
    each = render_to(os.path.join(folder, "again.png"))
    result["secondsPerFrame"] = round(each, 2)
    result["secondsToRenderAll"] = round(max(loading - each, 0) + each * scene.frame_end + 6)
    render.resolution_percentage = small
    if render.engine == "CYCLES":
        kit.cycles_quality(24)
    for name, frame in (("first", 1), ("last", scene.frame_end)):
        scene.frame_set(frame)
        render_to(os.path.join(folder, name + ".png"))
    # Clay views: through the camera, straight down (the camera's side at the bottom), and from the left.
    render.engine = "CYCLES"
    kit.cycles_quality(16)
    scene.cycles.max_bounces = 2
    render.use_motion_blur = render.film_transparent = False
    kit.color_view("Standard")
    for obj in scene.objects:
        if obj.name.split(".")[0] in ("fog", "glow", "window shadow") or obj.type == "LIGHT":
            obj.hide_render = True
    nodes, links, output = kit._world()
    sky = nodes.new("ShaderNodeBackground")
    sky.inputs["Strength"].default_value = 0.7
    links.new(sky.outputs[0], output.inputs["Surface"])
    key = kit.sun(50, -40, 1.6, "#FFFFFF", 8)
    kit.stage(key)
    bpy.context.view_layer.material_override = clay_material()
    scene.frame_set(middle)
    cam.data.dof.use_dof = False
    render_to(os.path.join(folder, "clay.png"))
    try:
        low, high = kit.bounds([p for solids in kit._separate_things().values() for p in solids])
    except ValueError:
        low, high = Vector((-1, -1, 0)), Vector((1, 1, 2))
    size = max((high - low).length, 1e-3)
    # The camera and its path as a small arrow and a line, when it is near enough to show.
    path = []
    for frame in range(1, scene.frame_end + 1, max(1, scene.frame_end // 12)):
        scene.frame_set(frame)
        path.append(cam.matrix_world.translation.copy())
    scene.frame_set(middle)
    at = cam.matrix_world.translation
    if (at - (low + high) / 2).length < 3 * size:
        arrow = kit.shape("cone", size=(0.05 * size, 0.05 * size, 0.12 * size), location=at)
        arrow.rotation_euler = (cam.matrix_world.to_quaternion() @ Vector((0, 0, -1))).to_track_quat("Z", "Y").to_euler()
        if max((p - path[0]).length for p in path) > 0.02 * size:
            kit.tube(path, radius=0.006 * size, smooth=False)
        low, high = Vector(map(min, low, at)), Vector(map(max, high, at))
    center, reach = (low + high) / 2, high - low
    for obj in scene.objects:
        if obj.name.split(".")[0] in ("ceiling", "left wall"):
            obj.hide_render = True
    data = bpy.data.cameras.new("plan")
    data.type, data.clip_end = "ORTHO", 10000
    plan = bpy.data.objects.new("plan", data)
    scene.collection.objects.link(plan)
    scene.camera = plan
    shape_ = width / height
    for name, out, across, tall in (("above", Vector((0, 0, 1)), reach.x, reach.y), ("left", Vector((-1, 0, 0)), reach.y, reach.z)):
        plan.location = center + out * (size * 20 + 20)
        plan.rotation_euler = (0, 0, 0) if name == "above" else (math.radians(90), 0, math.radians(-90))
        wide = max(across, tall * shape_, size * 0.6) * 1.25
        data.ortho_scale = wide if shape_ >= 1 else wide / shape_
        render_to(os.path.join(folder, name + ".png"))


# ---------- go ----------

run_script()
result = {}
scene.frame_set(settings.get("still") or (middle_frame() if settings.get("check") else 1))
try:
    result["scene"] = kit.look_over()
except Exception as error:  # a report that fails must not stop the render
    result["scene"] = {"faults": [], "note": f"the placement report failed: {error}"}
if settings["engine"] == "cycles":
    result["device"] = kit.device
if kit.used_assets:
    result["assets"] = kit.used_assets
if settings.get("check"):
    check(result)
elif settings.get("still"):
    scene.frame_set(int(settings["still"]))
    render_to(os.path.join(folder, "still.png"))
else:
    scene.render.filepath = os.path.join(folder, "")
    started = time.time()
    bpy.ops.render.render(animation=True)
    result["secondsPerFrame"] = round((time.time() - started) / scene.frame_end, 2)
if settings.get("passes"):
    try:
        frames = [int(settings["still"])] if settings.get("still") else range(1, scene.frame_end + 1)
        result.update(make_passes(frames, set(settings["passes"])))
    except ValueError as error:
        print(f"Error in the scene script:\n{error}", file=sys.stderr)
        sys.exit(2)
with open(settings["result"], "w", encoding="utf8") as file:
    json.dump(result, file)
