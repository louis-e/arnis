"""Police cars for the chase: the estate as a German patrol car, and its roof light bar.

The body is the estate's, with the livery's `body` slot for the silver and `stripe` for the
blue: the bonnet, a band along the doors with "POLIZEI" on it, and the bumpers. The word
reads the right way round from either side.

The light bar is a model of its own, a state each (dark, its left half lit, its right
half lit), drawn by a display of its own that the pack switches between them, as the
level crossings' lamps are. It stands on the roof rails, in the estate's frame.
"""
import math

from kit import UNDER, Box, Model, Paint, hexc, mix
from models import cars_light as cl

# The band along the doors, in units up the side: its edges, the word between them.
BAND = (4, 12)
# A reflective white edge above and below the band.
EDGE = hexc("#e9edf1")
INK = hexc("#f4f7fa")

# Seven units high, as wide as each letter needs; rows top to bottom.
FONT = {
    "P": ["####", "#..#", "#..#", "####", "#...", "#...", "#..."],
    "O": [".##.", "#..#", "#..#", "#..#", "#..#", "#..#", ".##."],
    "L": ["#...", "#...", "#...", "#...", "#...", "#...", "####"],
    "I": ["#", "#", "#", "#", "#", "#", "#"],
    "Z": ["####", "...#", "...#", "..#.", ".#..", "#...", "####"],
    "E": ["####", "#...", "#...", "###.", "#...", "#...", "####"],
}


def lettering(word):
    """The word's texels as (column from its start, row from its top), a unit between
    letters, and its width."""
    cells, at = set(), 0
    for ch in word:
        glyph = FONT[ch]
        for row, line in enumerate(glyph):
            for col, on in enumerate(line):
                if on == "#":
                    cells.add((at + col, row))
        at += len(glyph[0]) + 1
    return cells, at - 1


def stripe(k):
    return Paint("stripe", k)


def police_body(word):
    cells, width = lettering(word)
    # Centred on the doors, between the wheel arches.
    start = -width / 2.0

    def side(x, y, z):
        iy = math.floor(y)
        if BAND[0] <= iy <= BAND[1] and -30 < z < 30 and not cl.es_arch(z, y):
            if iy in BAND:
                return EDGE
            # The door shut lines stop at the band, as the foil runs across them. On the
            # right (+x) the front is to the reader's right, so the word runs from the back
            # towards it; on the left the other way.
            along = (-z if x > 0 else z) - start
            col, row = math.floor(along), BAND[1] - 1 - iy
            if (col, row) in cells:
                return INK
            return stripe(-0.06 if iy == BAND[0] + 1 else 0.0)
        return cl.es_side(x, y, z)

    def paint(c):
        x, y, z = c.p
        if c.top and not c.bottom:
            ws_z = cl.ES_WS[0][0]
            if z < ws_z - 1.5:
                # The bonnet, blue, its crease lighter.
                return stripe(0.16 if math.floor(abs(x)) == 8 else 0.04)
        if c.side and not (c.top or c.bottom):
            return side(x, y, z)
        if (c.front and z < -37.5) or (c.back and z > 36.9):
            iy = math.floor(y)
            if iy in (6, 7, 8) and not (c.front and math.floor(abs(x)) <= 5 and iy >= 7):
                return stripe(0.0 if iy != 8 else 0.12)
        return cl.es_body(c)
    return paint


def build_police(word, id):
    estate = cl.build_estate()
    painters = dict(estate.painters)
    painters["body"] = police_body(word)
    return Model(
        id, estate.boxes, painters,
        {"body": "minecraft:light_gray_concrete", "stripe": "minecraft:blue_concrete"},
        bones=estate.bones, eye=estate.eye,
    )


# ---------------------------------------------------------------- light bar

# Across the roof rails, a little ahead of the middle of the roof.
BAR_Z = (-2.0, 2.5)
BAR_X = 12.0
BAR_Y = 24.25
LENS_TOP = 26.5
# The lens modules, inner and outer each side, from the middle out; a white work light
# between the two halves.
MODULES = ((1.75, 5.75), (6.25, 11.5))
BASE = hexc("#16171a")
BASE_HI = hexc("#2a2c31")
# Lit and dark lens colours: (edge, core).
BLUE_LIT = (hexc("#2f6bff"), hexc("#a9c8ff"))
BLUE_DARK = (hexc("#0d1a3d"), hexc("#18306a"))
WORK = (hexc("#c7ccd2"), hexc("#eef1f4"))


def bar_base(c):
    if c.top:
        return BASE_HI
    return BASE if not c.bottom else UNDER


def lens(lit, colours=None):
    edge, core = colours or (BLUE_LIT if lit else BLUE_DARK)

    def paint(c):
        x, y, z = c.loc
        # Facets: a bright core band, ribs every other unit, the edges darker.
        lo, hi = c.box.frm, c.box.to
        near_edge = min(y - lo[1], hi[1] - y) < 0.6
        if c.top:
            rib = math.floor(x) % 2 == 0
            base = core if lit else mix(edge, core, 0.35)
            return base if rib else mix(base, edge, 0.4)
        if near_edge:
            return edge
        rib = math.floor(x if (c.front or c.back) else z) % 2 == 0
        base = core if lit else mix(edge, core, 0.5)
        return base if rib else mix(base, edge, 0.3)
    return paint


def light_bar(state):
    """The bar dark, or with its left (a) or right (b) half lit."""
    z0, z1 = BAR_Z
    boxes = [
        Box("base", (-BAR_X, BAR_Y, z0), (BAR_X, BAR_Y + 0.75, z1), "base"),
        Box("work", (-1.25, BAR_Y + 0.75, z0 + 0.5), (1.25, LENS_TOP - 0.5, z1 - 0.5), "work"),
    ]
    # Feet on the roof rails, which stand at x 11 to 12.5.
    for side in (1, -1):
        x0, x1 = sorted((side * 11.25, side * 12.25))
        boxes.append(Box(f"foot_{'right' if side > 0 else 'left'}", (x0, BAR_Y - 0.25, z0 + 1.0),
                         (x1, BAR_Y, z1 - 1.0), "base"))
    painters = {"base": bar_base, "work": lens(True, WORK)}
    for side, name in ((1, "right"), (-1, "left")):
        lit = (state == "a" and side < 0) or (state == "b" and side > 0)
        mat = "lit" if lit else "dark"
        painters[mat] = lens(lit)
        for k, (a, b) in enumerate(MODULES):
            x0, x1 = sorted((side * a, side * b))
            boxes.append(Box(f"lens_{k}_{name}", (x0, BAR_Y + 0.75, z0 + 0.25), (x1, LENS_TOP, z1 - 0.25),
                             mat, lamp="glow" if lit else None))
    return Model(f"police_bar_{state}", boxes, painters, {"body": "minecraft:black_concrete"})


MODELS = [
    lambda: build_police("POLIZEI", "car_police"),
    lambda: [light_bar(s) for s in ("off", "a", "b")],
]
