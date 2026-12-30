"""Centre-cab diesel shunter. Two low hoods leave a view along the track either way."""

import math

from kit import AMBER, CHROME_DARK, GLOSS, TRIM, UNDER, Box, Model, Paint, glass, hexc, pair
from models.trains_mainline import (
    BOGIE_PAINTERS, FRAME, FRAME_HI, FRAME_LO, STEEL_DARK, STEEL_LIGHT, YELLOW,
    both_ends, flo, loco_bogie, loco_grille, paint_buffer, paint_loco_lamp,
    paint_loco_tail, paint_plough, paint_roof_kit, paint_tank, paint_transformer,
)

RUST = hexc("#805737")


def side_band(y):
    if 26 <= y <= 29:
        return Paint("stripe", -0.13 if y == 26 else 0.0)
    return Paint("body", -0.23 if y == 22 else 0.0)


def cab(c):
    if c.top or c.bottom:
        return UNDER
    # A side door above the ladder. Split the windscreen down the middle.
    y = flo(c.y)
    s = flo(c.z) if c.side else flo(c.x)
    if c.side:
        if s in (4, 18) and 23 <= y <= 56:
            return Paint("door", -0.55)
        if s in (6, 7) and y == 37:
            return CHROME_DARK
        if 5 <= s < 18 and 30 <= y < 39:
            return Paint("door", 0.05)
        spans = [(-18, -8), (-7, 3), (6, 16)]
    else:
        spans = [(-20, -1), (0, 19)]
    for left, right in spans:
        if left <= s <= right and 39 <= y <= 55:
            if s in (left, right) or y in (39, 55):
                return GLOSS
            return glass(c.y, s, y, top=55, bottom=40)
    return Paint("body", -0.18) if y == 57 else side_band(y)


def hood(c):
    y, z = flo(c.y), flo(abs(c.z))
    if c.top:
        return Paint("body", 0.14)
    if c.side:
        grille = loco_grille(z, y, 56, 76, 30, 37)
        if grille:
            return grille
        if z in (21, 32, 43, 54, 77):
            return Paint("body", -0.32)
        if z in (23, 34, 45) and y in (32, 33):
            return CHROME_DARK
        if z < 54 and z % 11 in (5, 6, 7, 8) and y in (35, 37):
            return Paint("body", -0.48)
        # Oil streaks below the radiator.
        if z in (57, 59, 72) and 27 + (z % 3) <= y <= 29:
            return Paint("stripe", -0.35)
    elif c.front or c.back:
        grille = loco_grille(flo(c.x), y, -7, 7, 29, 37)
        if grille:
            return grille
    return side_band(y)


def fan_cover(c):
    if not c.top:
        return Paint("body", -0.22)
    d = math.hypot(c.x, abs(c.z) - 66)
    if d < 2:
        return STEEL_LIGHT
    if d < 9:
        return FRAME if flo(c.x) % 3 == 0 else GLOSS
    return STEEL_DARK if d < 10 else Paint("body", 0.08)


def beam(c):
    if c.front or c.back:
        return YELLOW if flo(abs(c.x) - c.y) % 8 < 4 else TRIM
    return FRAME_LO


def deck(c):
    z, y = flo(abs(c.z)), flo(c.y)
    if c.top:
        return FRAME_HI if (flo(c.x) + z) % 4 == 1 else FRAME
    if c.side:
        if y == 21:
            return Paint("stripe")
        if y == 18:
            return RUST if z % 31 in (3, 4, 19) else FRAME_LO
        if z % 9 == 0 and y == 20:
            return STEEL_LIGHT
    return Paint("lower", -0.15)


def end_platform():
    # Keep a way onto the walkway between the side rail and the end rail.
    boxes = [
        Box("front_beam", (-23, 10, -98), (23, 18, -94), "beam"),
        Box("front_coupler", (-2, 13, -104), (2, 17, -98), "buffer"),
        Box("front_plough", (-17, 4, -96), (17, 10, -94), "plough"),
        Box("front_crossbar", (-23, 37, -96), (23, 38.5, -94.5), "rail"),
        Box("front_headlamp", (-3, 57, -24), (3, 61, -22), "lamp", lamp="head"),
    ]
    boxes += pair(Box("front_buffer_right", (12, 12, -102), (16, 16, -98), "buffer"))
    boxes += pair(Box("front_plate_right", (10.5, 11, -104), (17.5, 17, -102), "buffer", head=True))
    boxes += pair(Box("front_lamp_right", (8, 31, -81), (13, 36, -80), "lamp", lamp="head"))
    boxes += pair(Box("front_tail_right", (9, 27, -81), (12, 30, -80), "tail", lamp="glow"))
    boxes += pair(Box("front_endpost_right", (21.5, 22, -96), (23, 37, -94.5), "rail"))
    boxes += pair(Box("front_rail_right", (21.5, 37, -83), (23, 38.5, -22), "rail"))
    for z in (22, 52, 81.5):
        boxes += pair(Box(f"front_post{z}_right", (21.5, 22, -z - 1.5), (23, 37, -z), "rail"))
    boxes += pair(Box("front_riser_right", (18, 5, -94), (19, 18, -82), "bframe"))
    for y in (5, 11, 17):
        boxes += pair(Box(f"front_step{y}_right", (19, y, -94), (25, y + 1, -82), "tread"))
    return both_ends(boxes)


def build():
    boxes = [
        Box("deck", (-24, 18, -98), (24, 22, 98), "deck"),
        Box("fuel_tank", (-17, 5, -24), (17, 18, 24), "transformer"),
        Box("cab", (-22, 22, -20), (22, 58, 20), "cab"),
        Box("eaves", (-24, 58, -23), (24, 60, 23), "roof"),
        Box("roof", (-21, 60, -21), (21, 62, 21), "roof"),
        Box("vent", (-11, 62, -6), (11, 64, 6), "roof_kit", grille=True),
        Box("beacon_mount", (-18, 62, 14), (-15, 63, 17), "bframe"),
        Box("beacon", (-18, 63, 14), (-15, 66, 17), "beacon", lamp="glow"),
        Box("exhaust", (8, 39, -30), (13, 44, -24), "bframe"),
        Box("stack", (8.5, 44, -29.5), (12.5, 45, -24.5), "stack"),
    ]
    boxes += pair(Box("reservoir_right", (16, 8, -20), (20, 14, 20), "tank"))
    for z in (3, 18):
        boxes += pair(Box(f"ladder{z}_right", (20, 5, z), (24, 18, z + 1), "bframe"))
        boxes += pair(Box(f"grab{z}_right", (22, 27, z), (23, 42, z + 1), "rail"))
    for y in (5, 11, 17):
        boxes += pair(Box(f"rung{y}_right", (20, y, 4), (25, y + 1, 18), "tread"))
    boxes += both_ends([
        Box("front_hood", (-14, 22, -80), (14, 39, -20), "hood"),
        Box("front_fan", (-11, 39, -77), (11, 40, -55), "fan"),
    ])
    boxes += end_platform()
    boxes += loco_bogie("front_bogie", -55, wb=32, r=8, top=18)
    boxes += loco_bogie("rear_bogie", 55, wb=32, r=8, top=18)
    painters = {
        **BOGIE_PAINTERS,
        "cab": cab, "hood": hood, "fan": fan_cover, "beam": beam, "deck": deck,
        "buffer": paint_buffer, "plough": paint_plough, "lamp": paint_loco_lamp,
        "tail": paint_loco_tail, "tank": paint_tank, "transformer": paint_transformer,
        "roof_kit": paint_roof_kit, "roof": lambda c: Paint("roof", 0.08 if c.top else -0.24),
        "rail": lambda c: YELLOW if c.y > 35 else STEEL_LIGHT,
        "tread": lambda c: STEEL_DARK if c.top else YELLOW,
        "stack": lambda c: GLOSS if c.top else FRAME_LO,
        "beacon": lambda c: AMBER,
    }
    return Model(
        "train_shunter", boxes, painters,
        {"body": "minecraft:green_concrete", "stripe": "minecraft:yellow_concrete",
         "lower": "minecraft:gray_concrete", "roof": "minecraft:light_gray_concrete"},
        eye=(0, 48, 0), notes="diesel yard locomotive, 13 m, centre cab",
    )


MODELS = [build]
