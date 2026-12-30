// Cars on the lanes Arnis planned, driven as the Java pack's cars functions drive them:
// speeds are thousandths of a block per step and a step is every second tick. The rules
// Arnis writes into the Java pack come in the data; the rest are the pack's own numbers.
import { Bits, ahead, distance, lowered, numbers, randInt, raised, turnBetween, warn, yawOf } from "./util.js";
import { bottomSlab, passable, wall } from "./wheel.js";

const FAMILY = "arnis_car";
/** Police cars are looked for further out: they come from out of sight to chase someone. */
const POLICE_FAMILY = "arnis_police";
const POLICE_REACH = 230;
const BRAKE = "arnis:brake";
// Speed in half blocks a second, as far as the client turns the wheels by it: it changes
// only when that does, so a car cruising sends nothing.
const SPEED = "arnis:speed";
// As bedrock_addon/mod.rs declares it: room for 130 km/h at the largest scale.
const SPEED_MAX = 255;
/** Cars this close to a player move. */
const DRIVE_REACH = 96;
/** A car placed at the start appears once a player comes this close. */
const PLACE_REACH = 104;
// Lots can dwarf the traffic network. Only visit nearby cells and spread
// the cost of bringing in a dense garage across multiple steps.
const BAY_REACH = 48;
const BAY_CELL = 64;
const BAY_BATCH = 12;
/** Standing this many steps with nothing to wait for is stuck. */
const STUCK = 600;
/** A new car starts no closer to a player than this, and this far from other cars. */
const RESPAWN_CLEAR = 64;
const RESPAWN_GAP = 12;
/** Tries at a new car each second per player, in map cells this far round them. */
const RESPAWN_TRIES = 32;
const RESPAWN_CELLS = 2;
/** A cell this full always gets its car, an emptier one in proportion. */
const RESPAWN_FULL_CELL = 8;
const CELL = 16;

function cellKey(x, z) {
  return Math.floor(x / CELL) * 4194304 + Math.floor(z / CELL);
}

/** A small number that tells cars apart when they give way to each other. */
function tieBreak(id) {
  let h = 0;
  for (let i = 0; i < id.length; i++) h = (h * 31 + id.charCodeAt(i)) | 0;
  return Math.abs(h) % 32;
}

export class Cars {
  constructor(dimension, data, glide) {
    this.dim = dimension;
    this.glide = glide;
    this.k = data.size;
    this.accel = data.accel;
    this.raw = data.lanes;
    this.lanes = new Array(data.lanes.length);
    this.start = data.start;
    this.bodies = data.bodies;
    this.colours = data.colours;
    this.rules = data.rules;
    // Cars this far out count as traffic: as far as a car that moves looks ahead, and at
    // least as far as a car is placed or brought back with room around it.
    // A bus or truck looking for another looks two body lengths' worth further.
    const longest = Math.max(...this.rules.look.map(([at, reach]) => at + reach)) + 2 * this.rules.long_extra;
    const sight = longest * this.k;
    this.seeReach = Math.max(DRIVE_REACH + sight, PLACE_REACH + 3 * this.k, DRIVE_REACH + RESPAWN_GAP);
    this.spots = data.spots;
    this.spotCells = new Map();
    this.cars = new Map();
    this.grid = new Map();
    this.placed = new Bits("arnis:cars_placed", this.start.length);
    this.parking = data.parking ?? {};
    this.bayBits = new Map();
    this.steps = 0;
  }

  /** A lane, read from its lists the first time a car needs it. */
  lane(s) {
    let lane = this.lanes[s];
    if (lane) return lane;
    const raw = this.raw[s];
    const p = numbers(raw.p);
    const n = p.length / 3;
    const x = new Float64Array(n);
    const y = new Float64Array(n);
    const z = new Float64Array(n);
    let ax = 0;
    let ay = 0;
    let az = 0;
    for (let i = 0; i < n; i++) {
      ax += p[3 * i];
      ay += p[3 * i + 1];
      az += p[3 * i + 2];
      x[i] = ax / 10;
      y[i] = ay / 10;
      z[i] = az / 10;
    }
    const caps = new Int32Array(n).fill(-1);
    const m = numbers(raw.m);
    for (let k = 0; k + 1 < m.length; k += 2) caps[m[k]] = m[k + 1];
    const turns = numbers(raw.n);
    const next = [];
    for (let k = 0; k + 2 < turns.length; k += 3) next.push([turns[k], turns[k + 1], turns[k + 2]]);
    lane = { n, x, y, z, caps, next, speed: raw.v, merge: raw.merge ?? 0 };
    this.lanes[s] = lane;
    // Read once, the lists are only memory.
    delete raw.p;
    delete raw.m;
    delete raw.n;
    return lane;
  }

  loaded(at) {
    return this.dim.isChunkLoaded(at);
  }

  step(players) {
    this.steps++;
    this.gather(players);
    if (this.steps % 4 === 1) this.parkedBays(players);
    for (const car of [...this.cars.values()]) {
      if (!car.drives || !this.cars.has(car.id)) continue;
      // Someone drives it, it stands parked, or it pulls over for the police.
      if (car.driven || car.parked || car.yieldTicks > 0) continue;
      try {
        this.drive(car, players);
      } catch (e) {
        warn("driving a car", e);
        if (!car.e.isValid) this.forget(car);
      }
    }
    if (this.steps % 10 === 0) {
      this.leave();
      this.place(players);
      this.respawn(players);
    }
  }

  /** Every car near a player, each picked up again from what it carries if it is new here. */
  gather(players) {
    const found = new Map();
    for (const p of players) {
      for (const e of this.dim.getEntities({
        families: [FAMILY],
        location: p.location,
        maxDistance: this.seeReach,
      })) {
        found.set(e.id, e);
      }
      for (const e of this.dim.getEntities({
        families: [POLICE_FAMILY],
        location: p.location,
        maxDistance: POLICE_REACH,
      })) {
        found.set(e.id, e);
      }
    }
    const cars = new Map();
    this.grid.clear();
    for (const [id, e] of found) {
      let car = this.cars.get(id);
      if (car) {
        car.e = e;
      } else {
        try {
          car = this.adopt(e);
        } catch (err) {
          warn("picking up a car", err);
        }
      }
      if (!car) continue;
      car.drives = players.some((p) => distance(p.location, car) <= DRIVE_REACH);
      // The wheels turn by the speed last sent, saved with the car: one that no longer
      // drives, or comes back from a save, stands still.
      if (!car.drives && !car.driven) this.wheels(car, 0);
      cars.set(id, car);
      this.index(car);
    }
    // A car that drove got out of sight between two looks, as when a player moves away
    // fast: take it away, as it would have been on leaving reach. So is a police car; a
    // car someone parked stays where they left it.
    for (const [id, car] of this.cars) {
      if (cars.has(id) || car.parked || !(car.live || car.police)) continue;
      try {
        if (car.e.isValid) car.e.remove();
      } catch (e) {
        warn("taking away a car", e);
      }
    }
    this.cars = cars;
  }

  adopt(e) {
    // Cars originally parked in a bay have no lane, even after driving,
    // unloading their chunk and loading it again.
    const bay = e.getDynamicProperty("arnis:bay") === true;
    const parked = e.getDynamicProperty("arnis:parked") === true;
    const driven = e.getDynamicProperty("arnis:driven") === true;
    const s = e.getDynamicProperty("arnis:s");
    const i = e.getDynamicProperty("arnis:i");
    const p = e.getDynamicProperty("arnis:p");
    const valid =
      Number.isInteger(s) && s >= 0 && s < this.raw.length && Number.isInteger(i) && typeof p === "number";
    if (bay ? !(parked || driven) : !valid || i < 0 || i >= this.lane(s).n) {
      e.remove();
      return undefined;
    }
    const at = lowered(e.location);
    const police = e.typeId === "arnis:car_police";
    const car = {
      e,
      id: e.id,
      police,
      driven: police || driven,
      parked: !police && parked,
      race: bay && (e.typeId.startsWith("arnis:car_formula_") || e.typeId.startsWith("arnis:car_gt_")),
      full: bay && e.typeId.startsWith("arnis:car_park_"),
      home: bay && e.getDynamicProperty("arnis:home") === true,
      s,
      i,
      p,
      j: e.getDynamicProperty("arnis:j") === true,
      fallen: e.getDynamicProperty("arnis:fallen") === true,
      long: this.isLong(e),
      x: at.x,
      y: at.y,
      z: at.z,
      yaw: e.getRotation().y,
      c: 0,
      w: 0,
      q: 0,
      b: e.getProperty(BRAKE) === true ? 1 : 0,
      ws: e.getProperty(SPEED) ?? 0,
      n: tieBreak(e.id),
    };
    if (!bay) this.enter(car);
    return car;
  }

  /** One persistent bit per occupied bay. A driven car never leaves a copy
   * behind in the lot. Failed spawns and unloaded chunks can be retried. */
  parkedBays(players) {
    for (const { location } of players) {
      let left = BAY_BATCH;
      const cx = Math.floor(location.x / BAY_CELL);
      const cz = Math.floor(location.z / BAY_CELL);
      for (let x = cx - 1; x <= cx + 1 && left; x++) {
        for (let z = cz - 1; z <= cz + 1 && left; z++) {
          const key = `${x}_${z}`;
          const bays = this.parking[key];
          if (!bays) continue;
          let placed = this.bayBits.get(key);
          if (!placed) {
            placed = new Bits(`arnis:bays_${key}`, bays.length);
            this.bayBits.set(key, placed);
          }
          let changed = false;
          let complete = true;
          for (let i = 0; i < bays.length; i++) {
            if (placed.has(i)) continue;
            complete = false;
            if (!left) break;
            const [bx, y, bz, yaw, name] = bays[i];
            const at = { x: bx, y, z: bz };
            if (distance(location, at) > BAY_REACH || !this.loaded(at)) continue;
            left--;
            let e;
            try {
              e = this.dim.spawnEntity(`arnis:${name}`, raised(at), { initialRotation: yaw });
              e.setDynamicProperty("arnis:bay", true);
              e.setDynamicProperty("arnis:home", true);
              e.setDynamicProperty("arnis:parked", true);
              const car = this.adopt(e);
              this.cars.set(car.id, car);
              this.index(car);
              placed.add(i);
              changed = true;
            } catch (error) {
              if (e?.isValid) e.remove();
              warn("placing a parked car", error);
            }
          }
          if (changed) placed.save();
          if (complete) {
            delete this.parking[key];
            this.bayBits.delete(key);
          }
        }
      }
    }
  }

  index(car) {
    const key = cellKey(car.x, car.z);
    car.cell = key;
    let list = this.grid.get(key);
    if (!list) this.grid.set(key, (list = []));
    list.push(car);
  }

  /** Into the cell it stands in now, after it moved. */
  reindex(car) {
    if (cellKey(car.x, car.z) === car.cell) return;
    this.unindex(car);
    this.index(car);
  }

  unindex(car) {
    const list = this.grid.get(car.cell);
    if (!list) return;
    const at = list.indexOf(car);
    if (at >= 0) list.splice(at, 1);
  }

  /** Whether a car other than `self` is within `reach` of `at`, and passes `test`. */
  any(at, reach, self, test) {
    const cx = Math.floor(at.x / CELL);
    const cz = Math.floor(at.z / CELL);
    const span = Math.ceil(reach / CELL);
    for (let dx = -span; dx <= span; dx++) {
      for (let dz = -span; dz <= span; dz++) {
        const list = this.grid.get((cx + dx) * 4194304 + cz + dz);
        if (!list) continue;
        for (const o of list) {
          if (o !== self && distance(o, at) <= reach && (!test || test(o))) return true;
        }
      }
    }
    return false;
  }

  /** How close the car ahead is: 3 stop a couple of metres behind it, 2 and 1 ease off. */
  look(car) {
    // Right in front, closer than the look ahead below starts: wait. Two on one spot, as
    // where two lanes merge into one, do not see each other there: one of them waits.
    const [closeAt, closeRound] = this.rules.close_ahead.map((m) => m * this.k);
    if (this.any(ahead(car, car.yaw, closeAt), closeRound, car)) return 3;
    if (car.long) {
      const [longAt, longRound] = this.rules.long_close_ahead.map((m) => m * this.k);
      if (this.any(ahead(car, car.yaw, longAt), longRound, car)) return 3;
    }
    const behind = ahead(car, car.yaw, -closeAt);
    const older = (o) => o.id < car.id && distance(o, behind) > closeRound;
    if (this.any(car, this.rules.stacked * this.k, car, older)) return 3;
    const same = (o) => turnBetween(o.yaw, car.yaw) <= this.rules.same_way;
    const long = (o) => o.long && same(o);
    const extra = this.rules.long_extra * this.k;
    const own = car.long ? extra : 0;
    for (const [at, reach, close] of this.rules.look) {
      const from = at * this.k + own;
      if (this.any(ahead(car, car.yaw, from), reach * this.k, car, same)) return close;
      if (this.any(ahead(car, car.yaw, from + extra), reach * this.k, car, long)) return close;
    }
    return 0;
  }

  /** Whether an entity is a bus or a truck. */
  isLong(e) {
    const type = e.typeId ?? "";
    return this.rules.long_kinds.some((kind) => type.includes(`car_${kind}_`));
  }

  /** Chunks may unload between the car census and a block read. Unknown is never air. */
  block(x, y, z) {
    try {
      return this.dim.getBlock({ x: Math.floor(x), y: Math.floor(y), z: Math.floor(z) });
    } catch {
      return undefined;
    }
  }

  /** Leave room for the lane's interpolation between steps, including slab ramps. */
  gap(at) {
    for (let i = 0; i < 3; i++) {
      if (!passable(this.block(at.x, at.y - 0.1 - i, at.z))) return false;
    }
    return true;
  }

  obstructed(x, y, z) {
    const here = this.block(x, y, z);
    if (!here || wall(here)) return true;
    const over = this.block(x, y + 1.1, z);
    return !passable(over) && !bottomSlab(over);
  }

  /** Sweep the lane in the direction the car is about to move, including after a turn. */
  blocked(car, length) {
    const dx = car.tx - car.x;
    const dy = car.ty - car.y;
    const dz = car.tz - car.z;
    const span = Math.hypot(dx, dy, dz);
    if (span < 1e-6) return false;
    // Walk back from the next bumper position. Never extrapolate the
    // current pitch past a short bend or a change of grade.
    const probe = length * 0.5 + car.c / 1000;
    for (let d = Math.min(probe, span); d > 1e-6; d -= 0.8) {
      const t = d / span;
      if (this.obstructed(car.x + dx * t, car.y + dy * t, car.z + dz * t)) return true;
    }
    return false;
  }

  /** Stay below the old lane after a collapse. A player can still take the wheel. */
  fall(car) {
    if (!car.fallen) {
      car.e.setDynamicProperty("arnis:fallen", true);
      car.fallen = true;
      car.c = 0;
      car.q = 0;
      car.b = 1;
      car.e.setProperty(BRAKE, true);
      this.wheels(car, 0);
    }
    if (++car.q >= STUCK) return this.despawn(car);
    let y = car.y;
    const steps = 1 + Number(car.q >= 2) + Number(car.q >= 4) + Number(car.q >= 6);
    for (let i = 0; i < steps; i++) {
      const below = this.block(car.x, y - 0.5, car.z);
      if (!below) break;
      if (!passable(below)) {
        y = Math.floor(y - 0.5) + (bottomSlab(below) ? 0.5 : 1);
        break;
      }
      y -= 0.5;
    }
    if (y === car.y) return;
    const from = { x: car.x, y: car.y, z: car.z };
    car.y = y;
    this.glide.move(car.e, from, car, car.yaw);
  }

  drive(car, players) {
    car.live = true;
    const k = this.k;
    const length = this.rules.traffic_lengths[car.long ? 1 : 0] * k;
    // One block read on an intact lane. A car bridges small holes between its axles.
    if (car.fallen || (this.gap(car) && this.gap(ahead(car, car.yaw, 0.3 * length)) &&
        this.gap(ahead(car, car.yaw, -0.3 * length)))) {
      return this.fall(car);
    }
    let t = car.v;
    const half = Math.floor(car.v / 2);
    const quarter = Math.floor(car.v / 4);
    if (car.m >= 0) t = Math.min(t, car.m);
    const close = this.look(car);
    if (close === 2) t = Math.min(t, quarter);
    if (close === 1) t = Math.min(t, half);
    // Crossing a junction, a car close ahead is a conflict to give way to for a while; on a
    // lane it is a queue to wait in.
    let jam = false;
    if (close === 3) {
      if (car.j) jam = true;
      else t = 0;
    }
    // Crossing traffic right in front: give way, but not for ever, since cars can block
    // each other in a circle there. Which goes first is down to its number.
    let give = jam;
    // A bus or truck looks from its longer front.
    const front = car.long ? this.rules.long_extra * k : 0;
    const [crossAt, crossReach] = this.rules.crossing;
    if (t >= 1 && this.any(ahead(car, car.yaw, crossAt * k + front), crossReach * k, car)) give = true;
    car.w = give ? car.w + 1 : 0;
    if (give && car.w <= car.n + this.rules.give_way) t = 0;
    // Never through a player.
    const [nearAt, farAt, reach] = this.rules.player;
    const near = ahead(car, car.yaw, nearAt * k + front);
    const far = ahead(car, car.yaw, farAt * k + front);
    const blocks = (p) => distance(p.location, near) <= reach * k || distance(p.location, far) <= reach * k;
    if (players.some((p) => p.walks && blocks(p))) {
      t = 0;
    }
    // At a two-to-one join both drivers can have a clear lane ahead.
    // Wait for the one already moving into the shared lane. A car still
    // waiting at its own gate cannot block the other.
    const gap = car.j && this.lane(car.s).merge;
    if (t >= 1 && gap) {
      const target = { x: car.tx, y: car.ty, z: car.tz };
      const entering = (o) => o.s === car.s && !o.j && !o.driven && !o.parked;
      if (this.any(target, gap, car, entering)) {
        t = 0;
      } else {
        car.j = false;
        car.e.setDynamicProperty("arnis:j", false);
      }
    }
    // Gentle on the throttle, firm on the brake.
    const was = car.c;
    car.c = Math.min(car.c + this.accel, t);
    if (car.c > 0 && this.blocked(car, length)) car.c = 0;
    // Standing for a minute is stuck: it leaves and another car comes.
    car.q = car.c >= 1 ? 0 : car.q + 1;
    if (car.q >= STUCK) {
      this.despawn(car);
      return;
    }
    // Bright while slowing down or standing, dim while driving on.
    const b = car.c < was || car.c <= 0 ? 1 : 0;
    if (b !== car.b) {
      car.b = b;
      car.e.setProperty(BRAKE, b === 1);
    }
    // c is in thousandths of a block per step, ten steps a second.
    this.wheels(car, Math.min(SPEED_MAX, Math.max(0, Math.round(car.c / 50))));
    if (car.c <= 0) return;
    this.move(car, car.c * 0.001);
  }

  move(car, d) {
    const target = { x: car.tx, y: car.ty, z: car.tz };
    // A target in a chunk that is not loaded waits, rather than the car leaving the world it can be seen in.
    if (!this.loaded(target)) return;
    const from = { x: car.x, y: car.y, z: car.z };
    const dx = target.x - from.x;
    const dy = target.y - from.y;
    const dz = target.z - from.z;
    const dist = Math.hypot(dx, dy, dz);
    if (dist <= d) {
      car.x = target.x;
      car.y = target.y;
      car.z = target.z;
      if (!this.arrive(car)) return;
    } else {
      car.x += (dx / dist) * d;
      car.y += (dy / dist) * d;
      car.z += (dz / dist) * d;
      if (Math.hypot(dx, dz) > 1e-6) car.yaw = yawOf(dx, dz);
    }
    this.glide.move(car.e, from, car, car.yaw);
    const key = cellKey(car.x, car.z);
    if (key !== car.cell) {
      this.unindex(car);
      this.index(car);
    }
  }

  /** At the target: on to the next point, or onto the next lane. False if the car left. */
  arrive(car) {
    car.j = false;
    car.i += 1;
    if (car.i >= this.lane(car.s).n) return this.turn(car);
    this.target(car);
    this.save(car);
    return true;
  }

  turn(car) {
    const next = this.lane(car.s).next;
    if (next.length === 0) {
      this.despawn(car);
      return false;
    }
    const [s, i, crossing] = next[randInt(0, 999) % next.length];
    car.s = s;
    car.i = i;
    car.j = crossing === 1 || this.lane(s).merge > 0;
    this.enter(car);
    this.save(car);
    return true;
  }

  /** The new lane's speed, at this driver's pace. */
  enter(car) {
    car.v = Math.floor((this.lane(car.s).speed * car.p) / 1000);
    this.target(car);
  }

  target(car) {
    const lane = this.lane(car.s);
    car.tx = lane.x[car.i];
    car.ty = lane.y[car.i];
    car.tz = lane.z[car.i];
    car.m = lane.caps[car.i];
  }

  save(car) {
    car.e.setDynamicProperty("arnis:s", car.s);
    car.e.setDynamicProperty("arnis:i", car.i);
    car.e.setDynamicProperty("arnis:j", car.j);
  }

  forget(car) {
    this.unindex(car);
    this.cars.delete(car.id);
  }

  despawn(car) {
    this.forget(car);
    try {
      if (car.e.isValid) car.e.remove();
    } catch (e) {
      warn("removing a car", e);
    }
  }

  /** Tells the client how fast the wheels turn, when that changes. */
  wheels(car, ws) {
    if (ws === car.ws) return;
    car.ws = ws;
    car.e.setProperty(SPEED, ws);
  }

  /** A car that has driven out of everyone's reach is gone, and a new one joins nearer. */
  leave() {
    for (const car of [...this.cars.values()]) {
      if (car.live && !car.drives && !car.driven && !car.parked) this.despawn(car);
    }
  }

  spawn(name, at, s, i, pace) {
    const lane = this.lane(s);
    const yaw = yawOf(lane.x[i] - at.x, lane.z[i] - at.z);
    const e = this.dim.spawnEntity(`arnis:${name}`, raised(at), { initialRotation: yaw });
    e.setDynamicProperty("arnis:p", pace);
    const car = {
      e,
      id: e.id,
      s,
      i,
      p: pace,
      j: false,
      long: this.isLong(e),
      x: at.x,
      y: at.y,
      z: at.z,
      yaw,
      c: 0,
      w: 0,
      q: 0,
      b: 0,
      ws: 0,
      n: tieBreak(e.id),
      drives: false,
    };
    this.enter(car);
    this.save(car);
    this.cars.set(car.id, car);
    this.index(car);
    return car;
  }

  /** The cars Arnis placed, each brought in when a player first comes near its spot. */
  place(players) {
    let changed = false;
    for (let idx = 0; idx < this.start.length; idx++) {
      if (this.placed.has(idx)) continue;
      const [s, i, x, y, z, body, pace] = this.start[idx];
      const at = { x, y, z };
      if (!players.some((p) => distance(p.location, at) <= PLACE_REACH) || !this.loaded(at)) continue;
      this.placed.add(idx);
      changed = true;
      // Another car got there first, or a wall overlaps the planned lane.
      if (this.any(at, 3 * this.k) || this.obstructed(x, y, z) || this.gap(at)) continue;
      try {
        const car = this.spawn(this.bodies[body], at, s, i, pace);
        // Already on its way, as the Java pack places it.
        car.c = car.m >= 0 ? Math.min(car.v, car.m) : car.v;
      } catch (e) {
        warn("placing a car", e);
      }
    }
    if (changed) this.placed.save();
  }

  /** A kind of car, each as often as its weight. */
  pickKind() {
    const kinds = this.rules.kinds;
    let roll = randInt(0, kinds.reduce((sum, [, weight]) => sum + weight, 0) - 1);
    for (const [kind, weight] of kinds) {
      if (roll < weight) return kind;
      roll -= weight;
    }
    return kinds[0][0];
  }

  /** The (lane, point) pairs new cars can start from in a map cell. */
  spotsIn(cx, cz) {
    const key = `${cx}_${cz}`;
    let list = this.spotCells.get(key);
    if (!list) {
      list = numbers(this.spots[key]);
      this.spotCells.set(key, list);
    }
    return list;
  }

  /** Once a second, new cars on the roads around each player, so the traffic never runs dry. */
  respawn(players) {
    const size = this.rules.spot_cell;
    for (const player of players) {
      const at = player.location;
      let near = 0;
      for (const car of this.cars.values()) {
        if (!car.home && !car.race && distance(at, car) <= DRIVE_REACH) near++;
      }
      for (let tries = 0; tries < RESPAWN_TRIES && near < this.rules.near; tries++) {
        const cx = Math.floor(at.x / size) + randInt(-RESPAWN_CELLS, RESPAWN_CELLS);
        const cz = Math.floor(at.z / size) + randInt(-RESPAWN_CELLS, RESPAWN_CELLS);
        const spots = this.spotsIn(cx, cz);
        if (randInt(0, RESPAWN_FULL_CELL - 1) >= spots.length / 2) continue;
        const k = randInt(0, spots.length / 2 - 1);
        const s = spots[2 * k];
        const i = spots[2 * k + 1];
        const lane = this.lane(s);
        const spot = { x: lane.x[i], y: lane.y[i], z: lane.z[i] };
        if (!this.loaded(spot)) continue;
        if (players.some((p) => distance(p.location, spot) <= RESPAWN_CLEAR)) continue;
        if (!players.some((p) => distance(p.location, spot) <= DRIVE_REACH)) continue;
        if (this.any(spot, RESPAWN_GAP) || this.obstructed(spot.x, spot.y, spot.z) || this.gap(spot)) continue;
        const kind = this.pickKind();
        const colours = this.colours[kind];
        const colour = colours[randInt(0, 9999) % colours.length];
        try {
          this.spawn(`car_${kind}_${colour}`, spot, s, i + 1, randInt(...this.rules.pace));
          near++;
        } catch (e) {
          warn("bringing in a car", e);
        }
      }
    }
  }
}
