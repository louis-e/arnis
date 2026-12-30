"""Circuit cars at 1:1, with a paintable team colour and fixed racing trim."""
import math

from kit import (
    CHROME_DARK, DRL, GLOSS, HOUSING, LENS, MIRROR_GLASS, STEEL, TAIL_BRIGHT, TAIL_DARK,
    TRIM, UNDER, Box, Model, Paint, glass, hexc, pair,
)
from models.cars_light import (
    TYRES, backlight_pillar, backlight_slab, pixel_wheel, steps, wheel_painter, wheels,
    windscreen_pillar, windscreen_slab, z_at,
)

CARBON = hexc("#252932")
EDGE = hexc("#474d59")
WHITE = hexc("#f4f4ed")
GOLD = hexc("#f6c231")

# Large centre-locks. A thin yellow ring on the slicks and bronze spokes on the coupe.
SLICK = pixel_wheel([
    "ttTyyyyTtt",
    "tTyTTTTyTt",
    "TyTDDDDTyT",
    "yTDdkkdDTy",
    "yTDkLLkDTy",
    "yTDkLLkDTy",
    "yTDdkkdDTy",
    "TyTDDDDTyT",
    "tTyTTTTyTt",
    "ttTyyyyTtt",
], dict(TYRES, y=GOLD, D=EDGE, d=CHROME_DARK, k=GLOSS, L=STEEL))

BRONZE = pixel_wheel([
    "ttTbbbbTtt",
    "tTbhhhhbTt",
    "TbhbDDbhbT",
    "bhDbDDbDhb",
    "bhbbLLbbhb",
    "bhbbLLbbhb",
    "bhDbDDbDhb",
    "TbhbDDbhbT",
    "tTbhhhhbTt",
    "ttTbbbbTtt",
], dict(TYRES, h=hexc("#dbb172"), b=hexc("#986839"), D=GLOSS, L=CHROME_DARK))


def carbon(c):
    return EDGE if c.top else UNDER if c.bottom else CARBON


def paint(c):
    return Paint("body", 0.12 if c.top else -0.35 if c.bottom else 0)


def mirror(c):
    return MIRROR_GLASS if c.back else paint(c)


# Number panels read upright from either side. Use the horizontal face axis in
# the same direction the viewer reads it and the same 1-unit pixel grid as the car.
SEVEN = ("###", "..#", ".#.", ".#.", ".#.")
TWENTY_THREE = ("###.###", "..#...#", "###.###", "#.....#", "###.###")


def panel(number, x, y):
    i = math.floor(x + len(number[0]) / 2)
    j = math.floor(len(number) / 2 - y)
    if -1 <= i <= len(number[0]) and -1 <= j <= len(number):
        if 0 <= i < len(number[0]) and 0 <= j < len(number) and number[j][i] == "#":
            return GLOSS
        return WHITE
    return None


def formula_body(c):
    x, y, z = c.p
    if c.bottom:
        return UNDER
    if c.top:
        if c.box.name == "nose":
            # The number is read from the front of the car.
            mark = panel(SEVEN, -x, c.loc[2] + 30.5)
            if mark:
                return mark
        if abs(x) < 1 and z < -13:
            return WHITE
        edge = max(abs(c.box.frm[0]), abs(c.box.to[0]))
        return Paint("body", 0.20 if abs(x) > edge - 1.1 else 0.06)
    if y < 3 or c.back:
        return CARBON
    if c.side and 4 < y + 0.18 * z < 5.75:
        return WHITE
    return Paint("body", -0.18 if y < 6 else 0)


def sidepod(c):
    x, y, z = c.p
    if c.front:
        if 7.5 < abs(x) < 12.5 and 6.0 < y < 9.0:
            return GLOSS
        return Paint("body", -0.1)
    if c.side:
        mark = panel(SEVEN, -math.copysign(1, x) * (z - 1.5), y - 6.5)
        if mark:
            return mark
        d = y - 0.38 * z
        if 1 < d < 3.5:
            return WHITE
        if d < 1 or y < 4:
            return CARBON
    if c.top and 7 < abs(x) < 11 and 3 < z < 12 and math.floor(z) % 2:
        return CARBON
    return paint(c)


def foil(c):
    if c.side and (abs(c.x) > 15 or c.box.name.startswith("rear_fence")):
        # Sweep the same white flash across both endplates.
        d = c.z - c.box.frm[2] - 0.6 * (c.y - c.box.frm[1])
        if 1 <= d < 3:
            return WHITE
        if d < 1:
            return CARBON
    if c.bottom:
        return UNDER
    if c.front:
        return WHITE
    if abs(c.x) < 5:
        return CARBON
    return paint(c)


def build_formula():
    # 84 × 32 units, wheels centred 54 units apart. The cockpit is open and
    # the forward halo sits below the horizon from the driver's eye.
    boxes, bones = wheels(13, 5.5, -27, 27, 10, 16, 5.5, ((5.5, 3), (3, 5.5), (5, 5)))
    add = boxes.append
    add(Box("floor", (-15, 0.75, -10), (15, 1.75, 20.5), "carbon"))
    add(Box("keel", (-5, 1.75, -20), (5, 5, 20), "carbon"))
    add(Box("tub", (-6, 3, -15), (6, 9.5, 15), "body"))
    add(Box("scuttle", (-5.5, 9.5, -13), (5.5, 11, -8), "body"))
    add(Box("cockpit", (-4.5, 9.5, -8), (4.5, 10, 7), "trim"))
    boxes += pair(Box("coaming_right", (4.5, 9.5, -8), (6, 11, 8), "body"))
    boxes += pair(Box("pod_right", (6, 3, -7), (13.5, 10, 11), "pod"))
    boxes += pair(Box("pod_tail_right", (6, 2, 11), (11.5, 8.5, 15.5), "body"))
    boxes += pair(Box("pod_exit_right", (4.5, 2, 15.5), (8.5, 7, 18.5), "carbon"))
    boxes += pair(Box("floor_edge_right", (14, 1.75, -10), (15, 2.5, 17), "body"))
    boxes += pair(Box("turning_vane_right", (11, 1.75, -10), (12, 6, -8), "carbon"))

    # Two short nose pylons carry a low wing with independently stepped flaps.
    add(Box("front_wing", (-15, 1, -42), (15, 2, -34), "carbon"))
    boxes += pair(Box("front_fence_right", (15, 0.75, -42), (16, 5, -33.5), "foil"))
    boxes += pair(Box("flap_right", (3, 2, -39), (15, 3, -35), "foil"))
    boxes += pair(Box("flap_lip_right", (5, 3, -36), (15, 4, -33.5), "carbon"))
    boxes += pair(Box("pylon_right", (1.25, 2, -40), (2.5, 4, -36), "trim"))
    add(Box("nose_beam", (-2.5, 4, -40), (2.5, 6, -15), "body"))
    add(Box("nose", (-3.5, 4, -40), (3.5, 6, -12), "body",
            origin=(0, 6, -40), rot=(-10, 0, 0)))
    add(Box("bulkhead", (-4.5, 3, -23), (4.5, 8.5, -15), "body"))
    for name, z in (("front", -27), ("rear", 27)):
        add(Box(f"{name}_axle", (-11, 4.5, z - 0.5), (11, 5.5, z + 0.5), "trim"))
        for arm, direction in (("leading", -1), ("trailing", 1)):
            h = 6.25 + 0.25 * direction
            boxes += pair(Box(f"{name}_{arm}_right", (2, h, z - 0.5), (11, h + 1, z + 0.5),
                              "carbon", origin=(10, h, z), rot=(0, direction * 24, 0)))

    boxes += pair(Box("mirror_mount_right", (5.5, 10, -9), (9, 10.75, -8), "trim"))
    boxes += pair(Box("mirror_right", (8, 10.75, -10), (11, 12.5, -8), "mirror"))
    add(Box("halo_stem", (-0.5, 11, -10), (0.5, 12.75, -9), "trim"))
    add(Box("halo_front", (-5.5, 12.75, -10), (5.5, 13.75, -9), "carbon"))
    boxes += pair(Box("halo_arm_right", (4.5, 12.75, -9), (5.5, 13.75, 6), "carbon"))
    boxes += pair(Box("halo_post_right", (4.5, 11, 5), (5.5, 12.75, 6), "carbon"))
    add(Box("steering", (-2.5, 10, -7.5), (2.5, 12, -6.5), "wheel_grip"))
    add(Box("headrest", (-3.5, 10, 5), (3.5, 12.5, 7), "carbon"))

    # Air scoop behind the driver and a spine narrowing into the gearbox.
    add(Box("cowling", (-4.5, 9.5, 7), (4.5, 13, 16), "body"))
    add(Box("airbox", (-3, 13, 8), (3, 17.5, 14), "intake"))
    add(backlight_slab("spine", "body", 2.5, (27, 8), (14, 17), 6.5))
    add(Box("engine", (-4, 3, 15), (4, 10, 21), "body"))
    add(Box("gearbox", (-3.5, 2, 21), (3.5, 8, 33), "carbon"))
    add(Box("diffuser", (-9, 1, 21), (9, 2, 37), "carbon"))
    for i in range(-2, 3):
        add(Box(f"diffuser_fin_{i}", (4 * i - 0.5, 2, 31), (4 * i + 0.5, 4.5, 37), "trim"))
    add(Box("rain_light", (-1.5, 5, 33), (1.5, 7, 34), "red", lamp="brake"))
    boxes += pair(Box("rear_pylon_right", (2, 2, 34), (3, 11, 37), "trim"))
    add(Box("rear_wing", (-11.5, 11, 34), (11.5, 12.5, 42), "carbon"))
    add(Box("rear_flap", (-11.5, 13.5, 37), (11.5, 15.5, 42), "foil"))
    boxes += pair(Box("rear_fence_right", (11.5, 9, 34), (12.5, 16, 42), "foil"))

    return Model("car_formula", boxes, {
        "body": formula_body, "pod": sidepod, "carbon": carbon, "foil": foil, "mirror": mirror,
        "trim": lambda c: TRIM, "red": lambda c: TAIL_BRIGHT,
        "wheel_grip": lambda c: GOLD if c.top and abs(c.x) < 1 else GLOSS,
        "intake": lambda c: GLOSS if c.front and abs(c.x) < 2 and 14 < c.y < 17 else paint(c),
        "wheel": wheel_painter(SLICK, 5.5, ()),
    }, {"body": "minecraft:red_concrete"}, bones=bones, eye=(0, 1.02 * 16, -0.1 * 16))


# The coupe carries two unequal white bands offset to the driver's left.
def gt_bands(x):
    return -8 < x < -5 or -4 < x < -3


def gt_body(c):
    x, y, z = c.p
    ax = abs(x)
    if c.bottom:
        return UNDER
    if c.top:
        if gt_bands(x):
            return WHITE
        if c.box.name == "roof":
            mark = panel(TWENTY_THREE, x - 4.5, 3 - z)
            if mark:
                return mark
        if -31 < z < -21 and (0 < x < 6 or -3 < x < -1):
            # A bank of cooling louvres beside the racing stripe.
            return GLOSS if math.floor(z) % 2 else EDGE
        if 11 < ax < 14 and -25 < z < -18:
            return CARBON if math.floor(z) % 2 else paint(c)
        if 9 < ax < 10 and -32 < z < -19:
            return Paint("body", -0.5)
        return Paint("body", 0.18 if ax > 13 else 0.06)
    if c.side:
        if -15 < z < 15:
            mark = panel(TWENTY_THREE, -math.copysign(1, x) * (z + 2.5), y - 7.5)
            if mark:
                return mark
            if 9 < z < 14 and 4 < y < 9 and y > 15 - z:
                return CARBON if z < 12 else GLOSS
            if -14 < z < -9 and 5 < y < 11 and 0.5 * y - z < 17:
                return CARBON if math.floor(z) % 2 else Paint("body", -0.3)
            if math.floor(z) in (-9, 8) and y > 5:
                return Paint("body", -0.46)
            if 5 < z < 8 and 10 < y < 11:
                return CHROME_DARK
        if y < 4:
            return CARBON
        if 4 < y < 5 or (5 < y < 6 and z > 9):
            return WHITE
        return Paint("body", 0.22 if y > 11 else -0.15 if y < 7 else 0)
    if c.front:
        if y < 8 and ax < 9 - 0.5 * (y - 4):
            if -6 < x < -4 and 4 < y < 6:
                return GOLD
            return GLOSS if y < 7 and math.floor(y) % 2 else CARBON
        if y < 7 and 9 < ax < 14:
            return TRIM if y < 6 else HOUSING
    if c.back:
        if y < 6:
            return CARBON
        if 7 < y < 11:
            return GLOSS
    return WHITE if gt_bands(x) else paint(c)


def gt_glass(c):
    x, y, z = c.p
    if c.side:
        if z > 16 or (z > 11 and y > 17) or (z > 8 and y > 19):
            return Paint("body", 0.05)
        if 7 < z < 9 or y < 13 or y > 19:
            return TRIM
        return glass(y, z, y, top=19, bottom=13)
    if c.top and abs(x) < 11 and y > 13:
        if z < 0 and y > 18:
            return WHITE if abs(x) < 7 or (math.floor(abs(x)) + math.floor(c.loc[2])) % 2 else TRIM
        if z > 0 and y > 19:
            return TRIM
        return glass(y, x, c.loc[2], top=19, bottom=13)
    return GLOSS


def gt_lamp(c):
    if c.front:
        if c.y > 10 or abs(c.x) > 12:
            return DRL
        return LENS if math.floor(abs(c.x)) in (8, 10) else HOUSING
    return DRL if c.y > 10 else HOUSING


def gt_tail(c):
    if c.y > 9 or abs(c.x) > 12 or abs(c.x) < 6:
        return TAIL_BRIGHT
    return TAIL_DARK


def build_gt():
    # 76 x 32 units, wide arches over a short wheelbase, with a sunken
    # passenger cell and a rear wing just below the top of the roof.
    boxes, bones = wheels(13, 5.5, -22, 22, 10.5, 15.75, 5.5, ((5.5, 3), (3, 5.5), (5, 5)))
    add = boxes.append
    add(Box("splitter", (-16, 1, -38), (16, 2, -30), "carbon"))
    add(Box("nose", (-14, 2, -37), (14, 11, -34), "body"))
    add(Box("front_corners", (-16, 2, -34), (16, 12, -29), "body"))
    add(Box("bonnet", (-10, 11, -36), (10, 12, -34), "body"))
    add(Box("doors", (-15, 2, -15), (15, 13, 15), "body"))
    add(Box("rear_corners", (-16, 2, 29), (16, 12, 33), "body"))
    add(Box("tail", (-15, 2, 33), (15, 12, 37), "body"))
    add(Box("floor", (-10, 1.5, -32), (10, 11.5, 32), "under"))
    boxes += pair(Box("sill_right", (10, 1, -15), (16, 2, 15), "carbon"))
    boxes += pair(Box("canard_right", (14, 3, -37), (15, 7, -34), "carbon"))
    boxes += pair(Box("headlight_right", (7, 8, -37.25), (14, 11, -37), "headlight", lamp="head"))
    boxes += pair(Box("wrap_right", (14, 8, -37), (14.5, 11, -34), "headlight", lamp="head"))
    for name, z in (("front", -22), ("rear", 22)):
        add(Box(f"{name}_deck", (-16, 11.5, z - 7), (16, 13, z + 7), "body"))
        for i in (-7, 6):
            add(Box(f"{name}_arch_{i}", (-16, 10, z + i), (16, 11.5, z + i + 1), "body"))

    # Sloped glass and flush pillars, using one-unit steps behind them for
    # side windows. The central shell never puts a wall in the rider's view.
    ws, rw = ((-17, 13), (-4, 20)), ((27, 13), (11, 20))
    add(Box("cabin", (-12, 13, -4), (12, 20, 11), "glass"))
    boxes += steps("front_step", "glass", 12, range(13, 20), lambda y: z_at(*ws, y), -4)
    boxes += steps("rear_step", "glass", 12, range(13, 20), lambda y: z_at(*rw, y), 11, ahead=False)
    add(windscreen_slab("windscreen", "glass", 11.5, *ws))
    add(backlight_slab("rear_glass", "glass", 11.5, *rw))
    boxes += pair(windscreen_pillar("a_pillar_right", "paint", 11.25, 12.5, *ws))
    boxes += pair(backlight_pillar("c_pillar_right", "paint", 11.25, 12.5, *rw))
    # Keep the underside entirely inside the cabin. At small scales the
    # rider's eyes can be just below the roof regardless of the seat offset.
    add(Box("roof", (-12, 20, -4), (12, 21, 11), "body"))
    boxes += pair(Box("mirror_mount_right", (12, 13, -11), (15, 14, -10), "carbon"))
    boxes += pair(Box("mirror_right", (15, 13.5, -12), (17.5, 15.5, -9), "mirror"))

    # Projecting wing and a deep diffuser flanked by polished exhaust outlets.
    boxes += pair(Box("brake_right", (5, 8, 37), (14, 11, 37.25), "tail", lamp="brake"))
    boxes += pair(Box("exhaust_right", (10, 3, 37), (13, 5, 37.5), "exhaust"))
    add(Box("diffuser", (-9, 1, 32), (9, 2, 38), "carbon"))
    for i in range(-2, 3):
        add(Box(f"fin_{i}", (4 * i - 0.5, 2, 37), (4 * i + 0.5, 5, 38), "carbon"))
    boxes += pair(Box("stay_right", (7, 12, 30), (8, 19, 33), "carbon",
                      origin=(7, 12, 30), rot=(20, 0, 0)))
    add(Box("wing", (-14, 18, 31), (14, 19.5, 38), "wing"))
    boxes += pair(Box("wingtip_right", (14, 17, 31), (15, 20.5, 38), "paint"))
    return Model("car_gt", boxes, {
        "body": gt_body, "glass": gt_glass, "carbon": carbon, "paint": paint, "mirror": mirror,
        "under": lambda c: UNDER, "headlight": gt_lamp, "tail": gt_tail,
        "wing": lambda c: WHITE if c.top and gt_bands(c.x) else carbon(c),
        "exhaust": lambda c: GLOSS if c.back and 11 < abs(c.x) < 12 else STEEL,
        "wheel": wheel_painter(BRONZE, 5.5, (11, 14)),
    }, {"body": "minecraft:blue_concrete"}, bones=bones, eye=(0, 1.05 * 16, -0.1 * 16))


MODELS = [build_formula, build_gt]
