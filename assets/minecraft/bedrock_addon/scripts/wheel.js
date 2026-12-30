// Cars a player drives, as the Java pack's driving does: whoever sits in a car and presses
// forward or back takes the wheel, and the car moves every tick with speed, steering and
// grip, on the ground and out of walls, other cars and people. It parks where its driver
// gets out. Distances are in blocks and times in ticks; the numbers come from the data.
import { ButtonState, InputButton } from "@minecraft/server";
import { ahead, distance, raised, warn } from "./util.js";

const BRAKE = "arnis:brake";
const SPEED = "arnis:speed";
const SPEED_MAX = 255;
const DEG = 180 / Math.PI;
/** A stick or key pressed at least this far counts. */
const PRESSED = 0.35;
/** Ground this far under the wheels or more is a drop the car falls down. */
const DROP = 4;

/** Blocks a car rolls over or through, by name. */
const PASS = /(^minecraft:(air|cave_air|void_air|light_block.*|snow_layer|redstone_wire|tripwire|lever|ladder|vine|seagrass|kelp|leaf_litter|wildflowers|pink_petals|dead_bush|fern|short_grass|tall_grass|large_fern|deadbush|sweet_berry_bush))|carpet|flower|sapling|tulip|orchid|allium|bluet|daisy|poppy|dandelion|cornflower|lily_of|rose|peony|lilac|pitcher|torch|_sign|sign$|rail|button|pressure_plate|mushroom$|grass$/;
/** Blocks that stop a car though they are thin or low: fences, walls, leaves, panes, bars. */
const WALL = /fence|_wall$|^minecraft:(cobblestone_wall|border_block)|leaves|pane|iron_bars|chain$/;

export function passable(block) {
  if (!block) return false;
  if (block.isAir || block.isLiquid) return true;
  return PASS.test(block.typeId) && !WALL.test(block.typeId);
}

export function wall(block) {
  return !!block && WALL.test(block.typeId) && !/_sign|sign$/.test(block.typeId);
}

export function bottomSlab(block) {
  if (!block || !block.typeId.includes("slab") || block.typeId.includes("double")) return false;
  try {
    return block.permutation.getState("minecraft:vertical_half") === "bottom";
  } catch {
    return false;
  }
}

function clamp(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
}

/** Brings a speed `d` nearer a standstill, and no further. */
function slow(v, d) {
  return v > 0 ? Math.max(0, v - d) : Math.min(0, v + d);
}

export class Wheel {
  constructor(dimension, cars, drive, glide) {
    this.dim = dimension;
    this.cars = cars;
    this.glide = glide;
    this.rules = drive.rules;
    this.bodySpan = Math.max(...this.rules.body.map(Math.abs));
    this.fullSpan = Math.max(...this.rules.full_body.map(Math.abs));
    this.longSpan = Math.max(...this.rules.long_body.map(Math.abs));
    this.carReach = Math.max(
      this.longSpan + this.rules.long_body_r,
      this.fullSpan + this.rules.full_body_r,
    ) + 0.1;
    this.kinds = drive.kinds;
    this.kindNames = Object.keys(drive.kinds).sort((a, b) => b.length - a.length);
    // The police chase hears of what drivers do, when it runs.
    this.police = undefined;
    this.ticks = 0;
    this.hinted = new Set();
  }

  /** A car's size: half length, half width, axles from its middle, radius it turns round. */
  kindOf(car) {
    if (car.kind) return car.kind;
    const type = car.e.typeId ?? "";
    const name = this.kindNames.find((k) => type.startsWith(`arnis:car_${k}_`));
    car.race = name === "formula" || name === "gt";
    car.kind = this.kinds[name] ?? (this.police ? this.police.kind : this.kinds[this.kindNames[0]]);
    return car.kind;
  }

  /** What a player holds down, as the Java pack's keys. */
  keysOf(player) {
    const keys = { f: false, b: false, l: false, r: false, hand: false };
    try {
      const move = player.inputInfo.getMovementVector();
      keys.f = move.y > PRESSED;
      keys.b = move.y < -PRESSED;
      // The movement vector's x is to the player's left.
      keys.l = move.x > PRESSED;
      keys.r = move.x < -PRESSED;
      keys.hand = player.inputInfo.getButtonState(InputButton.Jump) === ButtonState.Pressed;
    } catch (e) {
      warn("reading what a driver presses", e);
    }
    return keys;
  }

  /** Every tick: who sits where, what they press, and every car someone drives. */
  tick(players) {
    this.ticks++;
    const riders = new Map();
    const seated = new Set();
    for (const p of players) {
      const car = p.mount?.isValid ? this.cars.cars.get(p.mount.id) : undefined;
      if (!car || car.police) continue;
      const keys = this.keysOf(p.entity);
      seated.add(p.entity.id);
      riders.set(car.id, { driver: p.entity, keys });
      p.car = car;
      p.driving = car.driven;
      if (!car.driven) {
        if (!this.hinted.has(p.entity.id)) {
          this.hinted.add(p.entity.id);
          // Face the road once on entry, even when approaching from the nose.
          try {
            p.entity.setRotation({ x: 5, y: car.yaw });
          } catch (e) {
            warn("facing the car forward", e);
          }
          this.say(p.entity, "§7Move forward to drive, sneak to get out");
        }
        if (keys.f || keys.b) {
          this.take(car, p.entity);
          p.driving = true;
        }
      }
    }
    // Shown again next time they get in.
    for (const id of this.hinted) {
      if (!seated.has(id)) this.hinted.delete(id);
    }
    for (const car of this.cars.cars.values()) {
      if (!car.driven || car.police) continue;
      const rider = riders.get(car.id);
      try {
        this.driveCar(car, rider?.keys, rider?.driver, players);
      } catch (e) {
        warn("driving a car", e);
      }
    }
    if (this.ticks % 20 === 0) this.second(players);
  }

  say(player, text) {
    try {
      player.onScreenDisplay.setActionBar(text);
    } catch {
      // Gone between two looks.
    }
  }

  /** The car leaves the traffic, at the speed it had, if nobody drives it yet. */
  take(car, player) {
    const stolen = !car.parked;
    if (car.home) {
      car.home = false;
      car.e.setDynamicProperty("arnis:home", false);
    }
    this.kindOf(car);
    // The rest of the step it was gliding through would pull it back.
    this.glide?.pending.delete(car.id);
    car.driven = true;
    car.parked = false;
    car.yieldTicks = 0;
    // The traffic counts thousandths of a block per two-tick step.
    car.dv = stolen ? Math.min(car.race ? this.rules.race.top : this.rules.top, (car.c ?? 0) / 2000) : 0;
    car.steer = 0;
    car.fall = 0;
    car.pitch = 0;
    car.hint = this.rules.hint * 20;
    car.q = 0;
    car.e.setDynamicProperty("arnis:driven", true);
    car.e.setDynamicProperty("arnis:parked", false);
    if (stolen) this.police?.stolen(player);
  }

  /**
   * A car someone drives, one tick: the pedals, the wheel, where it goes and what is in the
   * way there, its height and pitch over the ground, and its lights. With nobody at the
   * wheel the handbrake holds it, and it parks once it stands on the ground.
   */
  driveCar(car, keys, driver, players, aim) {
    const R = this.rules;
    const kind = this.kindOf(car);
    const tune = car.race ? R.race : R;
    const top = car.police ? this.police.speeds.top : tune.top;
    const k = keys ?? { f: false, b: false, l: false, r: false, hand: true };
    let v = car.dv ?? 0;
    const was = v;
    if (k.f && !k.b) {
      if (v < 0) v = slow(v, tune.brake);
      else v = Math.min(top, v + Math.max((tune.gas * (top - v)) / top, tune.gas / 10));
    } else if (k.b && !k.f) {
      if (v > 0) v = slow(v, tune.brake);
      else v = Math.max(-R.reverse, v - R.rgas);
    } else {
      v = slow(v, (v * v * R.air) / (R.top * R.top) + R.roll);
    }
    if (k.hand) v = slow(v, tune.hand);
    // The wheel: towards where it aims for the police, else by the keys.
    let s = car.steer ?? 0;
    if (aim !== undefined) {
      s += clamp(aim - s, -this.police.wheelRate, this.police.wheelRate);
    } else {
      // Unwind first on release or reversal. Crossing centre takes at most one tap
      // of new lock, even when coming out of a tight turn.
      const direction = (k.r ? 1 : 0) - (k.l ? 1 : 0);
      if (s * direction <= 0) s = slow(s, R.steer_back);
      s += direction * R.steer_rate;
    }
    s = clamp(s, -1, 1);
    // Round the tightest circle it makes, and at speed no faster than its tyres grip.
    const av = Math.abs(v);
    let turn = 0;
    if (av > 0 && s !== 0) {
      const grip = car.long || car.police ? R.grip : tune.car_grip;
      turn = Math.min(av / kind[3], grip / av) * DEG * s;
      if (v < 0) turn = -turn;
      if (k.hand && av >= R.slide) turn *= 1.7;
    }
    const yawWas = car.yaw;
    let yaw = yawWas + turn;
    if (yaw >= 180) yaw -= 360;
    if (yaw < -180) yaw += 360;
    // In water it wades.
    try {
      if (this.dim.getBlock({ x: car.x, y: car.y + 0.5, z: car.z })?.isLiquid) v *= 0.8;
    } catch {
      // Not loaded: the probes below stop it.
    }
    const to = ahead(car, yaw, v);
    // Reuse the leading axle's height when the car gets there.
    const axle = v >= 0 ? kind[2] : -kind[2];
    const leading = this.ground(ahead(to, yaw, axle), car.y);
    let hit = this.probe(car, kind, to, yaw, v, players, leading);
    if (!hit && av >= R.sweep_from) {
      // At least the midpoint, with extra samples for fast cars on large-scale roads.
      const steps = Math.max(2, Math.ceil((Math.abs(v) - 1e-9) / R.sweep_step));
      for (let i = 1; i < steps && !hit; i++) {
        const mid = ahead(car, yaw, v * i / steps);
        hit = this.probe(car, kind, mid, yaw, v, players, this.ground(ahead(mid, yaw, axle), car.y));
      }
    }
    let at = to;
    if (hit) {
      // Stopped where it stood, as it was turned. Into a wall or a car it knocks.
      at = { x: car.x, y: car.y, z: car.z };
      yaw = yawWas;
      if (hit.what === 1 && av >= R.knock) {
        try {
          this.dim.playSound("random.anvil_land", car, { volume: 0.5, pitch: 0.7 });
        } catch {
          // A sound is a nicety.
        }
      }
      this.police?.bump(car, hit, av, driver);
      v = 0;
    }
    car.dv = v;
    car.steer = s;
    car.hit = hit ? hit.what : 0;
    // Resting on both axles: between them, or on the higher one over a drop.
    const front = !hit && v >= 0 ? leading : this.ground(ahead(at, yaw, kind[2]), car.y);
    const rear = !hit && v < 0 ? leading : this.ground(ahead(at, yaw, -kind[2]), car.y);
    const sf = front ?? rear ?? car.y;
    const sr = rear ?? front ?? car.y;
    let dh = sf - sr;
    let gt = (sf + sr) / 2;
    if (dh > 1.2) gt = sf;
    if (dh < -1.2) gt = sr;
    dh = clamp(dh, -1.2, 1.2);
    let y = car.y;
    if (gt >= y) {
      y += Math.min(gt - y, R.climb);
      car.fall = 0;
    } else {
      car.fall = (car.fall ?? 0) - R.gravity;
      y = Math.max(gt, y + car.fall);
      if (y <= gt) car.fall = 0;
    }
    // Nose up or down with the ground, eased in.
    const previous = car.pitch ?? 0;
    const target = dh === 0 ? 0 : -Math.atan2(dh, 2 * kind[2]) * DEG;
    // Let a stopped car finish settling on a slope, then stop sending updates.
    const pitch = Math.abs(target - previous) < 0.02 ? target : previous + (target - previous) / 3;
    car.pitch = pitch;
    const moved = at.x !== car.x || at.z !== car.z || y !== car.y || yaw !== car.yaw;
    car.x = at.x;
    car.y = y;
    car.z = at.z;
    car.yaw = yaw;
    if (moved || pitch !== previous) {
      car.e.teleport(raised(car), { rotation: { x: pitch, y: yaw } });
      if (moved) this.cars.reindex(car);
    }
    // Brake lights while braking and standing, and the wheels by the speed.
    const brake = v === 0 || (k.b && was > 0) || (k.f && was < 0) || k.hand;
    if (brake !== (car.b === 1)) {
      car.b = brake ? 1 : 0;
      car.e.setProperty(BRAKE, brake);
    }
    this.cars.wheels(car, Math.min(SPEED_MAX, Math.round((Math.abs(v) * 20) / 0.5)));
    car.still = v === 0;
    if (driver) {
      this.speedo(car, driver, v);
    } else if (!car.police && v === 0 && Math.abs(y - gt) < 1e-3) {
      this.park(car);
    }
  }

  /** The speed on screen, with the chase's stars, a few times a second. */
  speedo(car, driver, v) {
    car.hint = (car.hint ?? 0) - 1;
    if (this.ticks % 4 !== 0) return;
    if (car.hint > 0) {
      this.say(driver, car.hint >= this.rules.hint * 10
        ? "§fForward§7 Gas   §fBack§7 Brake / reverse   §fLeft / right§7 Steer"
        : "§fJump§7 Handbrake   §fSneak§7 Exit");
      return;
    }
    const kmh = Math.round(Math.abs(v) * this.rules.kmh);
    this.police?.speeding(driver, kmh);
    const speed = `${v < 0 ? "§6R  " : ""}§f${kmh}§7 km/h`;
    const stars = this.police?.starsText(driver);
    this.say(driver, stars ? `${stars}   ${speed}` : speed);
  }

  /** Nobody at the wheel any more: the car stands where it was left, lights off. */
  park(car) {
    car.driven = false;
    car.parked = true;
    car.q = 0;
    car.c = 0;
    car.dv = 0;
    car.e.setDynamicProperty("arnis:driven", false);
    car.e.setDynamicProperty("arnis:parked", true);
    if (car.b !== 0) {
      car.b = 0;
      car.e.setProperty(BRAKE, false);
    }
    // Level again.
    if (car.pitch) {
      car.pitch = 0;
      car.e.teleport(raised(car), { rotation: { x: 0, y: car.yaw } });
    }
  }

  /**
   * The ground under a spot, from the layer the wheels are in down to three below, a bottom
   * slab as half; undefined for a wall there, no room over it, or a chunk not loaded.
   */
  ground(at, y) {
    const y0 = Math.floor(y + 1e-6);
    const block = (dy) => this.dim.getBlock({ x: at.x, y: y0 + dy, z: at.z });
    try {
      if (!this.dim.isChunkLoaded(at)) return undefined;
      const over = block(1);
      if (!passable(over)) return undefined;
      const here = block(0);
      if (wall(here)) return undefined;
      if (bottomSlab(here)) return y0 + 0.5;
      if (!passable(here)) return y0 + 1;
      for (let dy = 1; dy <= 3; dy++) {
        const below = block(-dy);
        if (bottomSlab(below)) return y0 - dy + 0.5;
        if (!passable(below)) return y0 - dy + 1;
      }
      return y0 - DROP;
    } catch {
      return undefined;
    }
  }

  /**
   * What the car would run into standing at `at`, turned `yaw`, going `v`: its axles on no
   * ground, a wall at its bumper's corners, another car, or someone on foot. Undefined if
   * nothing; else { what: 1 for a wall or a car, 2 for a person, car: the car hit }.
   */
  probe(car, kind, at, yaw, v, players, leading) {
    if (leading === undefined) return { what: 1 };
    if (v === 0) return undefined;
    const end = ahead(at, yaw, v > 0 ? kind[0] : -kind[0]);
    const side = ahead({ x: 0, y: 0, z: 0 }, yaw + 90, kind[1]);
    for (const k of [0, 1, -1]) {
      const spot = { x: end.x + side.x * k, y: car.y, z: end.z + side.z * k };
      if (this.ground(spot, car.y) === undefined) return { what: 1 };
      const other = this.carAt(spot, car);
      if (other) return { what: 1, car: other };
      for (const p of players) {
        if (!p.walks) continue;
        const l = p.location;
        if (Math.hypot(l.x - spot.x, l.z - spot.z) <= this.rules.person && Math.abs(l.y - car.y) < 2.5) {
          return { what: 2 };
        }
      }
    }
    // A one-block post can fit between the middle and a wide bumper's corner.
    // Only check the ground here, without repeating vehicle or player searches.
    const step = this.rules.sweep_step;
    for (let offset = step; offset < kind[1]; offset += step) {
      const k = offset / kind[1];
      if (this.ground({ x: end.x + side.x * k, y: car.y, z: end.z + side.z * k }, car.y) === undefined ||
          this.ground({ x: end.x - side.x * k, y: car.y, z: end.z - side.z * k }, car.y) === undefined) {
        return { what: 1 };
      }
    }
    return undefined;
  }

  /** The car whose body a spot is inside, turned as it stands, if any but `self`. */
  carAt(spot, self) {
    const R = this.rules;
    let found;
    this.cars.any(spot, this.carReach, self, (o) => {
      if (Math.abs(o.y - spot.y) > 2) return false;
      const r = o.full ? R.full_body_r : o.long ? R.long_body_r : R.body_r;
      const max = o.full ? this.fullSpan : o.long ? this.longSpan : this.bodySpan;
      // Its body as a capsule along its heading.
      const rad = o.yaw / DEG;
      const fx = -Math.sin(rad);
      const fz = Math.cos(rad);
      const dx = spot.x - o.x;
      const dz = spot.z - o.z;
      const t = clamp(dx * fx + dz * fz, -max, max);
      if (Math.hypot(dx - fx * t, dz - fz * t) > r) return false;
      found = o;
      return true;
    });
    return found;
  }

  /** Once a second: a parked car nobody has come near for a while is towed away. */
  second(players) {
    for (const car of this.cars.cars.values()) {
      // A race car has no replacement in the traffic pool. Keep it where the driver left it.
      if (!car.parked || car.home || car.race) continue;
      if (players.some((p) => distance(p.location, car) <= this.rules.tow_near)) {
        car.q = 0;
        continue;
      }
      car.q = (car.q ?? 0) + 1;
      if (car.q >= this.rules.tow_after) this.cars.despawn(car);
    }
  }
}
