// The timetable flies a plane until its passenger takes the controls. From then on the
// main wheels, where the model pitches, are our position. Speeds are metres per second,
// angles degrees (tenths on the entity), positions blocks, time ticks.
import { ButtonState, GameMode, InputButton } from "@minecraft/server";
import { ahead, distance, lowered, mod, raised, warn } from "./util.js";

const RAD = Math.PI / 180;
const DOWN = { x: 0, y: -1, z: 0 };
const PRESSED = 0.35;
const REVERSE = 3;
// Keep this on the player so bailing out also works after a disconnect or a world reload.
const RIDER = "arnis:plane_rider";

function clamp(x, min, max) {
  return Math.min(max, Math.max(min, x));
}

export function pose(e, pitch, gear, bank) {
  pitch = clamp(Math.round(pitch), -450, 450);
  bank = clamp(Math.round(bank), -450, 450);
  if (e.getProperty("arnis:pitch") !== pitch) e.setProperty("arnis:pitch", pitch);
  if (e.getProperty("arnis:gear") !== gear) e.setProperty("arnis:gear", gear);
  if (e.getProperty("arnis:bank") !== bank) e.setProperty("arnis:bank", bank);
}

/** Ease into turns. The stick points left at positive x, yaw and bank right at positive angles. */
function steer(f, move, climb, look) {
  const { frame, ground } = f;
  if (move.y > PRESSED) {
    f.speed = Math.min(frame.top, f.speed + frame.accel / 20);
  } else if (move.y < -PRESSED) {
    if (!ground) f.speed = Math.max(frame.takeoff * 0.5, f.speed - frame.brake / 20);
    else if (f.speed > 0) f.speed = Math.max(0, f.speed - frame.brake / 20);
    else if (f.stopped >= 10) f.speed = Math.max(-REVERSE, f.speed - frame.accel / 20);
  } else if (f.speed < 0) {
    f.speed = Math.min(0, f.speed + frame.brake / 20);
  }
  // Give the pilot half a second at rest before pushback, even after a hard landing.
  if (f.speed > 0 || move.y >= -PRESSED) f.stopped = 0;
  else f.stopped++;

  const turn = Math.abs(move.x) > PRESSED ? clamp(-move.x / 0.7, -1, 1) : 0;
  f.stick += clamp(turn - f.stick, -0.2, 0.2);
  // Nose-wheel steering reverses in pushback and loses authority on the takeoff roll.
  const rate = ground ? clamp(f.speed / 3, -1, 1) * 2 / (1 + Math.abs(f.speed) / 8) : 1;
  f.yaw = mod(f.yaw + f.stick * frame.turn * rate / 20 + 180, 360) - 180;
  const target = climb ? 15 : -Math.sign(look) * clamp(Math.abs(look) - 8, 0, 20);
  f.stall = !ground && f.speed < frame.takeoff * 0.75;
  let pitch = f.stall ? -15 : target;
  if (ground && (pitch < 0 || f.speed < frame.takeoff)) pitch = 0;
  f.pitch += clamp(pitch - f.pitch, -2, 2);
}

export class Flight {
  constructor(dimension, data, glide) {
    this.dim = dimension;
    this.glide = glide;
    this.frames = data.frames;
    this.size = data.size;
    this.bounds = data.bounds;
    this.speeds = new Map();
    this.taken = new Map();
    this.ticks = 0;
  }

  /** A timetable step lasts two ticks. Keep its speed, including pushback, for handover. */
  track(c, from, at, yaw) {
    const forward = (at.z - from.z) * Math.cos(yaw * RAD) - (at.x - from.x) * Math.sin(yaw * RAD);
    this.speeds.set(c, (forward * 10) / this.size);
  }

  /** The surface under the wheels, including water and one step up. A short ray also
   * gives enough warning to lower the gear, without scanning down a whole column. */
  surface(at, frame) {
    const hit = this.dim.getBlockFromRay({ ...at, y: at.y + 1.05 }, DOWN, {
      maxDistance: Math.min(56, 4 + 16 * this.size + frame.wing * 0.5),
      includeLiquidBlocks: true,
    });
    return hit ? hit.block.y + hit.faceLocation.y : -Infinity;
  }

  take(c, e, frame) {
    const at = lowered(e.location);
    const ground = at.y - this.surface(at, frame) <= 0.25;
    const min = ground ? -REVERSE : frame.takeoff * 0.85;
    const speed = clamp(this.speeds.get(c) ?? 0, min, frame.top);
    this.glide.pending.delete(e.id);
    const f = {
      e, frame, ground, speed, yaw: e.getRotation().y, pitch: ground ? 0 : e.getProperty("arnis:pitch") / 10,
      stick: 0, stopped: 0, parked: false, stall: false,
    };
    this.taken.set(c, f);
    return f;
  }

  tick(players) {
    this.ticks++;
    for (const f of this.taken.values()) f.occupied = false;
    for (const { entity: player, mount: e, spectator } of players) {
      try {
        const role = player.getDynamicProperty(RIDER);
        const frame = !spectator && e?.isValid && this.frames[e.typeId];
        if (!frame) {
          if (role !== undefined) this.protect(player, spectator || e?.isValid);
          continue;
        }
        const c = e.getDynamicProperty("arnis:c");
        if (!Number.isInteger(c)) continue;
        let f = this.taken.get(c);
        if (f && f.e.id !== e.id) continue; // An old copy, about to be swept away.
        if (f) f.occupied = true;
        const move = player.inputInfo.getMovementVector();
        const climb = player.inputInfo.getButtonState(InputButton.Jump) === ButtonState.Pressed;
        if (!f && role !== e.id && Math.abs(move.y) <= PRESSED && !climb) {
          if (role !== "passenger") player.setDynamicProperty(RIDER, "passenger");
          if (role !== "passenger" || this.ticks % 80 === 0) {
            player.onScreenDisplay.setActionBar("§7Forward / back to pilot • Left / right to turn • Sneak to exit");
          }
          continue;
        }
        f ??= this.take(c, e, frame);
        if (role !== e.id) player.setDynamicProperty(RIDER, e.id);
        f.occupied = true;
        f.parked = false;
        steer(f, move, climb, player.getRotation().x);
        const warning = this.fly(f);
        if (role !== e.id || this.ticks % 4 === 0) this.hud(player, f, warning);
      } catch (e) {
        warn("piloting an aircraft", e);
      }
    }
    for (const [c, f] of this.taken) {
      if (f.occupied) continue;
      // Leave the aircraft parked for reboarding until everyone walks away. An aircraft
      // abandoned in flight returns to its timetable instead of hanging in the sky.
      if (f.ground && f.e.isValid && players.some((p) => distance(p.location, f.e.location) < 96)) {
        if (!f.parked) {
          f.speed = f.stick = f.pitch = 0;
          f.parked = true;
          pose(f.e, 0, true, 0);
        }
      } else {
        this.taken.delete(c);
        this.speeds.delete(c);
        if (f.e.isValid) f.e.remove();
      }
    }
  }

  /** Refresh a short parachute only until touchdown, also for passengers on the timetable. */
  protect(player, safe) {
    if (safe || player.isInWater || player.isFlying || player.isGliding || player.getGameMode() === GameMode.Creative) {
      player.setDynamicProperty(RIDER);
      return;
    }
    const parachute = player.getEffect("slow_falling");
    if (parachute && !player.isOnGround) return;
    // At dismount the feet may still be just off the apron. On reconnect the player
    // can report being on the ground even in midair. Check underneath in both cases.
    const { x, y, z } = player.location;
    if (this.dim.getBlockFromRay({ x, y: y + 0.1, z }, DOWN, { maxDistance: 3 })) {
      player.setDynamicProperty(RIDER);
    } else if (!parachute) {
      player.addEffect("slow_falling", 40, { showParticles: false });
    }
  }

  /** Sweep the pilot and a small set of fuselage and wing points through the full step.
   * In particular, even a fast jet on a large scale cannot skip a one-block wall. */
  blocked(f, from, to) {
    const { frame, yaw, speed } = f;
    const d = distance(from, to);
    if (d < 0.001) return false;
    const dir = { x: (to.x - from.x) / d, y: (to.y - from.y) / d, z: (to.z - from.z) / d };
    const hits = (p, h, reach = d, direction = dir) =>
      this.dim.getBlockFromRay({ x: p.x, y: p.y + h, z: p.z }, direction, { maxDistance: reach });
    // Limit outlying probes to the chunks around the player on very large airliners.
    const tip = Math.min(24, frame.wing * 0.85);
    const nose = Math.min(24, speed < 0 ? frame.tail : frame.nose);
    const body = Math.max(1.1, frame.seat * 0.5);
    // At 3:1 a jet's belly clears a wall its gear cannot. On an uphill step
    // keep the gear sweep level and check ahead of the nose at the new height.
    // Extending the steep step vector by the length of the nose hits hangar roofs.
    const step = f.ground && f.pitch === 0 && dir.y > 0;
    if (step) {
      if (to.y - from.y > 1.001) return true;
      const run = Math.hypot(to.x - from.x, to.z - from.z);
      if (run > 0) {
        const level = { x: (to.x - from.x) / run, y: 0, z: (to.z - from.z) / run };
        if (hits(from, 1.05, run, level) || hits(to, body, nose, level)) return true;
      }
    } else if (f.ground && hits(from, 1.05)) return true;
    // The light plane's seat can be below one block on small-scale maps.
    const seat = f.ground ? Math.max(1.05, frame.seat) : frame.seat;
    return hits(from, seat) || hits(from, frame.seat + 1.6) ||
      hits(from, body, dir.y < 0 || step ? d : d + nose) ||
      hits(ahead(from, yaw - 90, tip), body) || hits(ahead(from, yaw + 90, tip), body);
  }

  fly(f) {
    const { e, yaw, frame } = f;
    if (f.ground && f.speed === 0 && this.ticks % 20 !== 0) return "";
    const at = lowered(e.location);
    const travel = (f.speed * this.size) / 20;
    const next = ahead(at, yaw, travel * Math.cos(f.pitch * RAD));
    const [x0, z0, x1, z1] = this.bounds;
    // A scheduled circuit can extend beyond the generated area. If the passenger takes
    // over out there, let them fly back toward the map instead of stranding the plane.
    const gap = (p) => Math.hypot(p.x - clamp(p.x, x0, x1 + 1), p.z - clamp(p.z, z0, z1 + 1));
    const outside = (next.x < x0 || next.z < z0 || next.x >= x1 + 1 || next.z >= z1 + 1) && gap(next) >= gap(at);
    const rotation = { x: 0, y: yaw };
    if (outside || !this.dim.isChunkLoaded(next)) {
      // Keep steering live so the pilot can turn back, or wait for terrain to load.
      e.teleport(e.location, { rotation });
      return outside ? "Turn back" : "Loading terrain";
    }
    const { min, max } = this.dim.heightRange;
    const floor = this.surface(next, frame);
    const ceiling = max - frame.seat - 2;
    next.y += travel * Math.sin(f.pitch * RAD);
    // When rolling off a ledge at taxi speed there is too little lift even to glide.
    if (f.stall) next.y = Math.min(next.y, at.y - 0.15 * this.size);
    // Ease out of a steep descent over the last few metres.
    if (!f.ground && at.y - floor < 6 * this.size) {
      next.y = Math.max(next.y, at.y - Math.max(0.1 * this.size, travel * 0.12));
    }
    const ground = next.y <= floor || (f.ground && f.pitch <= 0 && at.y - floor <= 1.05);
    if (ground) next.y = floor;
    let warning = "";
    if (next.y >= ceiling) warning = "Ceiling";
    next.y = clamp(next.y, min + 2, ceiling);
    if (this.blocked(f, at, next)) {
      if (f.ground) f.speed = 0;
      e.teleport(e.location, { rotation });
      return "Obstacle";
    }
    f.ground = ground;
    if (ground) f.pitch = 0;
    const clearance = Math.max(0, next.y - floor);
    // Flare and level the wings near touchdown.
    const nose = Math.max(f.pitch, -Math.atan2(clearance, frame.nose) / RAD);
    const bank = f.stick * Math.min(20, Math.atan2(clearance, frame.wing) / RAD);
    const gear = frame.fixedGear || clearance <= 12 * this.size || f.pitch < -3;
    e.teleport(raised(next), { rotation });
    pose(e, nose * 10, gear, bank * 10);
    return warning;
  }

  hud(player, f, warning) {
    const kmh = Math.round(f.speed * 3.6);
    const target = Math.round(f.frame.takeoff * 3.6);
    let hint = f.ground ? `Lift at ${target} km/h • Jump to climb` : "Look up/down to pitch";
    if (f.stall) hint = "§cStall • Accelerate";
    if (warning) hint = "§e" + warning;
    player.onScreenDisplay.setActionBar(`§f${kmh} km/h  §7Y ${Math.round(lowered(f.e.location).y)}  •  ${hint}`);
  }
}
