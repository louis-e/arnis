// The police chase, as the Java pack's: offences make a player wanted, police cars come with
// lights and sirens and chase them by the lanes and straight at them once close, the traffic
// pulls over for them, and standing still beside one for a few seconds is getting caught.
// The police drive with the same physics as players (wheel.js); this decides what they press.
import { world } from "@minecraft/server";
import { ahead, distance, numbers, randInt, raised, warn, yawOf } from "./util.js";

const SIREN = "arnis:siren";
const SOUND = "arnis.police.siren";
const DEG = 180 / Math.PI;
/** The police car's entity, `arnis:` and this. */
const POLICE_CAR = "car_police";

function clamp(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
}

/** A least-first queue of lanes by their way, for working out the way to a player. */
class Heap {
  constructor() {
    this.cost = [];
    this.lane = [];
  }

  get size() {
    return this.cost.length;
  }

  push(c, s) {
    const a = this.cost;
    const b = this.lane;
    let k = a.length;
    a.push(c);
    b.push(s);
    while (k > 0) {
      const up = (k - 1) >> 1;
      if (a[up] <= c) break;
      a[k] = a[up];
      b[k] = b[up];
      k = up;
    }
    a[k] = c;
    b[k] = s;
  }

  pop() {
    const a = this.cost;
    const b = this.lane;
    const top = [a[0], b[0]];
    const c = a.pop();
    const s = b.pop();
    if (a.length > 0) {
      let k = 0;
      for (;;) {
        let down = 2 * k + 1;
        if (down >= a.length) break;
        if (down + 1 < a.length && a[down + 1] < a[down]) down++;
        if (a[down] >= c) break;
        a[k] = a[down];
        b[k] = b[down];
        k = down;
      }
      a[k] = c;
      b[k] = s;
    }
    return top;
  }
}

/** Whether `at` lies behind the car, as it faces. */
function behind(car, at) {
  const h = ahead(car, car.yaw, 1);
  return (at.x - car.x) * (h.x - car.x) + (at.z - car.z) * (h.z - car.z) < 0;
}

/** How far yaw `to` is from yaw `from`, -180 to 180 degrees. */
function offBy(to, from) {
  let d = (to - from) % 360;
  if (d > 180) d -= 360;
  if (d < -180) d += 360;
  return d;
}

export class Police {
  constructor(dimension, cars, wheel, rules) {
    this.dim = dimension;
    this.cars = cars;
    this.wheel = wheel;
    this.r = rules;
    this.kind = rules.kind;
    this.speeds = rules.speeds;
    this.wheelRate = rules.wheel_rate;
    // Each player's standing, by id: heat, seconds out of sight, being caught, grace.
    this.wanted = new Map();
    // The way by road to each wanted player, by id: blocks from each lane's start.
    this.ways = new Map();
    this.roads = undefined;
    this.ticks = 0;
    wheel.police = this;
    world.afterEvents.entityDie.subscribe((event) => {
      try {
        if (event.deadEntity.typeId === "minecraft:player") this.clear(event.deadEntity);
      } catch (e) {
        warn("a player died", e);
      }
    });
  }

  stateOf(player) {
    let st = this.wanted.get(player.id);
    if (!st) {
      const saved = player.getDynamicProperty("arnis:heat");
      st = { heat: typeof saved === "number" ? saved : 0, stars: 0, lost: 0, bust: 0, grace: 0 };
      st.stars = this.starsFor(st.heat);
      this.wanted.set(player.id, st);
    }
    return st;
  }

  starsFor(heat) {
    return this.r.heat.stars.filter((h) => heat >= h).length;
  }

  add(player, heat) {
    const st = this.stateOf(player);
    if (st.grace > 0) return;
    st.heat = Math.min(this.r.heat.max, st.heat + heat);
  }

  clear(player) {
    const st = this.stateOf(player);
    st.heat = 0;
    st.stars = 0;
    st.lost = 0;
    st.bust = 0;
    this.ways.delete(player.id);
    player.setDynamicProperty("arnis:heat", 0);
  }

  // The way by road to a wanted player from every lane around them, worked out once every
  // few seconds, and the lanes the police take by it.

  /** The lanes as the police find their way: their lengths, the lanes into each and back. */
  roadsOf() {
    if (this.roads) return this.roads;
    const w = this.r.way;
    const flat = numbers(w.pre);
    const pre = [];
    for (let k = 0; k < flat.length; ) {
      const n = flat[k++];
      pre.push(flat.slice(k, k + n));
      k += n;
    }
    this.roads = { len: numbers(w.len), rev: numbers(w.rev), pre };
    return this.roads;
  }

  /** From the lane points by the player outwards, as far as the way reaches. */
  workOutWay(p) {
    const reach = this.r.way.reach;
    const roads = this.roadsOf();
    const cost = new Float64Array(roads.len.length).fill(Infinity);
    const heap = new Heap();
    const size = this.cars.rules.spot_cell;
    const cx = Math.floor(p.location.x / size);
    const cz = Math.floor(p.location.z / size);
    for (let dx = -1; dx <= 1; dx++) {
      for (let dz = -1; dz <= 1; dz++) {
        const spots = this.cars.spotsIn(cx + dx, cz + dz);
        for (let k = 0; k + 1 < spots.length; k += 2) {
          const s = spots[k];
          const i = spots[k + 1];
          if (s >= cost.length) continue;
          const lane = this.cars.lane(s);
          if (i >= lane.n) continue;
          // Along the lane to the point, then on to the player, counted twice as it is off it.
          const off = Math.hypot(lane.x[i] - p.location.x, lane.z[i] - p.location.z);
          const c = 2 * off + Math.hypot(lane.x[i] - lane.x[0], lane.z[i] - lane.z[0]);
          if (c < reach && c < cost[s]) {
            cost[s] = c;
            heap.push(c, s);
          }
        }
      }
    }
    while (heap.size > 0) {
      const [c, s] = heap.pop();
      if (c > cost[s]) continue;
      for (const q of roads.pre[s] ?? []) {
        const via = c + roads.len[q];
        if (via < reach && via < cost[q]) {
          cost[q] = via;
          heap.push(via, q);
        }
      }
    }
    return cost;
  }

  /** Every few seconds, and at once when they have gone far from where it was from. */
  keepWay(p) {
    const w = this.r.way;
    const way = this.ways.get(p.entity.id);
    if (way) {
      way.age++;
      const moved = Math.hypot(p.location.x - way.x, p.location.z - way.z);
      if (way.age < w.seconds && moved < w.moved) return;
    }
    this.ways.set(p.entity.id, { cost: this.workOutWay(p), x: p.location.x, z: p.location.z, age: 0 });
  }

  wayTo(target) {
    return target ? this.ways.get(target.entity.id)?.cost : undefined;
  }

  /** Of the lanes lane `s` leads on to: the one with the shortest way to the player, else the
   * one ending nearest them, or any on patrol. */
  choose(s, target) {
    const next = this.cars.lane(s).next;
    if (next.length === 0) return undefined;
    if (!target) return next[randInt(0, next.length - 1)];
    const cost = this.wayTo(target);
    let pick;
    let best = Infinity;
    if (cost) {
      for (const n of next) {
        if (cost[n[0]] < best) {
          best = cost[n[0]];
          pick = n;
        }
      }
      if (pick) return pick;
    }
    for (const n of next) {
      const lane = this.cars.lane(n[0]);
      const d = Math.hypot(lane.x[lane.n - 1] - target.location.x, lane.z[lane.n - 1] - target.location.z);
      if (d < best) {
        best = d;
        pick = n;
      }
    }
    return pick;
  }

  /** The junction at the end of lane `s` and how sharp the turn there onto `pick` is: straight,
   * a bend, a corner or sharper. */
  junctionAt(u, s, pick) {
    const lane = this.cars.lane(s);
    const m = lane.n - 1;
    u.pj = { x: lane.x[m], y: lane.y[m], z: lane.z[m] };
    u.pa = 0;
    const onto = this.cars.lane(pick[0]);
    const a = pick[1];
    if (m < 1 || a >= onto.n) return;
    let from = { x: onto.x[a], z: onto.z[a] };
    let to = { x: onto.x[a + 1], z: onto.z[a + 1] };
    if (a + 1 >= onto.n) {
      to = from;
      from = u.pj;
    }
    const ux = lane.x[m] - lane.x[m - 1];
    const uz = lane.z[m] - lane.z[m - 1];
    const vx = to.x - from.x;
    const vz = to.z - from.z;
    const n = Math.hypot(ux, uz) * Math.hypot(vx, vz);
    if (n < 1e-9) return;
    const cos = (ux * vx + uz * vz) / n;
    u.pa = cos > 0.94 ? 0 : cos > 0.7 ? 1 : cos > -0.17 ? 2 : 3;
  }

  /** Within the way it takes to slow from its speed for a corner: the lane on is chosen now. */
  commitAhead(u, target) {
    const lane = this.cars.lane(u.s);
    const m = lane.n - 1;
    const v = Math.max(0, u.dv ?? 0);
    const c = this.speeds.corner;
    const reach = Math.max(0, v * v - c * c) / (2 * this.r.brake) + this.r.look[0] + 4;
    if (Math.hypot(lane.x[m] - u.x, lane.z[m] - u.z) > reach) return;
    const pick = this.choose(u.s, target);
    if (!pick) {
      u.ns = -1;
      return;
    }
    u.ns = pick[0];
    u.ni = pick[1];
    this.junctionAt(u, u.s, pick);
  }

  /** No faster than it could still brake from, over the way left, for the turn ahead. */
  cornerCap(u, want) {
    if (!u.pj || !(u.pa > 0)) return want;
    const s = this.speeds;
    const cap = [s.bend, s.corner, s.creep][Math.min(u.pa, 3) - 1];
    const d = Math.max(0, Math.hypot(u.pj.x - u.x, u.pj.z - u.z) - 2);
    const v = u.dv ?? 0;
    return v * v - cap * cap > 2 * this.r.brake * d ? Math.min(want, cap) : want;
  }

  forgetJunction(u) {
    u.ns = undefined;
    u.ni = undefined;
    u.pj = undefined;
    u.pa = 0;
  }

  /** With the player out of reach behind it and the way back that much shorter, it turns round. */
  turnCheck(u, players) {
    if (u.s === undefined || u.s < 0 || u.astray || u.turnT > 0) return;
    let target;
    let best = this.r.give_up;
    for (const p of players) {
      if (p.spectator || this.stateOf(p.entity).stars <= 0) continue;
      const d = distance(p.location, u);
      if (d <= best) {
        best = d;
        target = p;
      }
    }
    if (!target || best <= this.r.hunt || !behind(u, target.location)) return;
    const cost = this.wayTo(target);
    const r = this.roadsOf().rev[u.s];
    if (!cost || r === undefined || r < 0) return;
    const lane = this.cars.lane(u.s);
    const m = lane.n - 1;
    let on = Infinity;
    for (const n of lane.next) on = Math.min(on, cost[n[0]]);
    on += Math.hypot(lane.x[m] - u.x, lane.z[m] - u.z);
    const back = this.cars.lane(r);
    const turn = cost[r] - Math.hypot(back.x[0] - u.x, back.z[0] - u.z) + this.r.way.turn;
    if (!(turn < on)) return;
    // Onto the lane back from its first point past the car, which it swings round to.
    let i = 0;
    while (i < back.n) {
      const at = { x: back.x[i], z: back.z[i] };
      if (Math.hypot(at.x - u.x, at.z - u.z) > 4 && behind(u, at)) break;
      i++;
    }
    this.forgetJunction(u);
    u.s = r;
    u.i = i;
    u.turnT = this.r.way.turn_seconds;
  }

  // Offences, as the driving reports them.

  stolen(player) {
    this.add(player, this.r.heat.steal);
  }

  bump(car, hit, speed, driver) {
    if (car.police) {
      // A police car ramming a driven car slows it down.
      if (hit.car && hit.car.driven && !hit.car.police && speed >= this.wheel.rules.knock) hit.car.dv *= 0.6;
      return;
    }
    if (!driver) return;
    if (hit.what === 2 && speed >= this.r.near_miss) this.add(driver, this.r.heat.near_miss);
    if (hit.what === 1 && hit.car && speed >= this.wheel.rules.knock) {
      this.add(driver, hit.car.police ? this.r.heat.ram : this.r.heat.crash);
    }
  }

  /** Every fifth of a second from the speedometer: speeding counts while the police see you. */
  speeding(player, kmh) {
    const st = this.stateOf(player);
    if (st.lost >= this.r.heat.lost_after) return;
    for (const [limit, heat] of this.r.heat.speeding) {
      if (kmh >= limit) this.add(player, heat);
    }
  }

  starsText(player) {
    const st = this.stateOf(player);
    if (st.stars <= 0) return "";
    const stop = st.bust > 0 ? "   §cStop, police!" : "";
    return `§6${"★".repeat(st.stars)}§8${"★".repeat(5 - st.stars)}${stop}`;
  }

  units() {
    return [...this.cars.cars.values()].filter((c) => c.police);
  }

  tick(players) {
    this.ticks++;
    const units = this.units();
    for (const u of units) {
      try {
        this.brain(u, players);
      } catch (e) {
        warn("a police car", e);
      }
    }
    if (this.ticks % 6 === 3) {
      for (const u of units) if (u.on) this.clearWay(u);
    }
    for (const car of [...this.cars.cars.values()]) {
      if (car.yieldTicks > 0) this.yielding(car);
    }
    if (this.ticks % this.r.siren_ticks === 0) {
      for (const u of units) {
        if (!u.on) continue;
        try {
          this.dim.playSound(SOUND, raised(u), { volume: 1 });
        } catch {
          // A sound is a nicety.
        }
      }
    }
    if (this.ticks % 20 === 0) this.second(players, units);
  }

  siren(u, on) {
    if (u.on === on) return;
    u.on = on;
    u.e.setProperty(SIREN, on);
  }

  // A police car's mind, each tick: whom it is after, where it goes, and what it presses.

  brain(u, players) {
    const R = this.r;
    let target;
    let best = R.give_up;
    for (const p of players) {
      if (p.spectator) continue;
      if (this.stateOf(p.entity).stars <= 0) continue;
      const d = distance(p.location, u);
      if (d <= best) {
        best = d;
        target = p;
      }
    }
    u.target = target;
    const keys = { f: false, b: false, l: false, r: false, hand: false };
    let aim = 0;
    if (!target) {
      this.siren(u, false);
      u.backOut = 0;
      aim = this.route(u, undefined, keys, this.speeds.patrol);
    } else {
      this.siren(u, true);
      u.idle = 0;
      if ((u.times ?? 0) >= R.hold && best <= R.spawn[2]) {
        // Stuck again and again by the player: it stands there, lights on, as a roadblock.
        keys.hand = true;
      } else if (u.backOut > 0) {
        u.backOut--;
        aim = -this.face(u, target.location) / 20;
        keys.b = true;
      } else {
        if (u.roads > 0) u.roads--;
        const seen = best <= R.hunt && this.sight(u, target.location);
        // Up against something with its foot down and getting nowhere: it backs out.
        u.stuck = u.hitGas && Math.abs(u.dv ?? 0) <= 0.03 ? (u.stuck ?? 0) + 1 : 0;
        // Waiting behind cars with no way round, as in a jam, counts too, if longer.
        u.waited = u.blocked ? (u.waited ?? 0) + 1 : 0;
        if (this.waits(u, best, seen, players)) {
          u.stuck = 0;
          u.waited = 0;
        }
        if (u.stuck >= R.stuck[0] || u.waited >= R.stuck[3]) {
          // Stuck driving straight at the player, as at a wall between them: roads for a while.
          if (seen) u.roads = R.roads_after_stuck;
          u.stuck = 0;
          u.waited = 0;
          u.backOut = R.stuck[1];
          if (!(u.turnT > 0)) u.times = (u.times ?? 0) + 1;
        }
        if (seen && !(u.roads > 0)) aim = this.hunt(u, target, best, keys);
        else aim = this.route(u, target, keys, this.speeds.top);
      }
    }
    this.wheel.driveCar(u, keys, undefined, players, clamp(aim, -1, 1));
    u.hitGas = keys.f && u.hit > 0;
  }

  /** It waits rather than backs off where it has arrived, behind another police car, and where
   * it sees the player and cars or people are in its way. */
  waits(u, best, seen, players) {
    if (best <= this.r.arrived) return true;
    const front = ahead(u, u.yaw, 4);
    if (this.cars.any(front, 2.5, u, (o) => o.police)) return true;
    if (!seen) return false;
    if (this.cars.any(front, 2.5, u)) return true;
    return players.some((p) => !p.spectator && distance(p.location, front) <= 2.5);
  }

  /** How far it has to turn to face `at`, in degrees. */
  face(u, at) {
    return offBy(yawOf(at.x - u.x, at.z - u.z), u.yaw);
  }

  /** Nothing solid between it and the player, a block over the ground. */
  sight(u, at) {
    const from = { x: u.x, y: u.y + 1, z: u.z };
    const to = { x: at.x, y: at.y + 1, z: at.z };
    const d = distance(from, to);
    if (d < 1) return true;
    try {
      const hit = this.dim.getBlockFromRay(
        from,
        { x: (to.x - from.x) / d, y: (to.y - from.y) / d, z: (to.z - from.z) / d },
        { maxDistance: d, includeLiquidBlocks: false, includePassableBlocks: false },
      );
      return !hit;
    } catch {
      return false;
    }
  }

  /** Straight at the player: fast from afar, slower closing in, to a stop beside them. */
  hunt(u, target, d, keys) {
    const off = this.face(u, target.location);
    const s = this.speeds;
    let want = s.bend;
    if (d <= 14) want = s.close;
    if (d <= 9) want = s.near;
    if (d <= 6) want = s.creep;
    if (d <= 4.5) want = 0;
    // Up against something close by, it stops pushing.
    if (u.hitGas && d <= this.r.arrived) want = 0;
    return this.pedals(u, off, want, keys, true);
  }

  /** Slower the further it has to turn and for cars close ahead; the pedals for the speed. */
  pedals(u, off, want, keys, hunting) {
    const s = this.speeds;
    const turn = Math.abs(off);
    if (turn >= 15) want = Math.min(want, s.bend);
    if (turn >= 35) want = Math.min(want, s.corner);
    if (turn >= 70) want = Math.min(want, s.creep);
    let aim = off / 20;
    u.blocked = false;
    const blocking = (at, reach) => this.cars.any(at, reach, u, (o) => !o.yieldTicks && Math.abs(o.y - u.y) < 2);
    if (blocking(ahead(u, u.yaw, 9), 3.5)) want = Math.min(want, s.close);
    const nearTarget = hunting && u.target && distance(u.target.location, u) <= 8;
    if (!nearTarget && blocking(ahead(u, u.yaw, 5), 2.6)) {
      // A car in the way: round it on whichever side has room, up a kerb if need be.
      want = Math.min(want, s.near);
      const room = (side, along) => this.room(u, ahead(ahead(u, u.yaw, along), u.yaw + 90, side));
      if (room(-2.8, 4)) aim = -0.7;
      else if (room(2.8, 4)) aim = 0.7;
      else if (room(-4, 3)) aim = -1;
      else if (room(4, 3)) aim = 1;
      else {
        want = Math.min(want, s.creep);
        u.blocked = true;
        if (blocking(ahead(u, u.yaw, 4), 2)) want = 0;
      }
    }
    const v = u.dv ?? 0;
    const band = this.r.speed_band ?? 0.025;
    if (v < want - band) keys.f = true;
    if (v > want + band || (want === 0 && v > 0)) keys.b = true;
    if (turn >= 45 && v > want + band + s.bend) keys.hand = true;
    return aim;
  }

  /** Room for a car at a spot: ground about level with it, within a kerb, and nobody on it. */
  room(u, at) {
    if (this.cars.any(at, 2.5, u)) return false;
    const g = this.wheel.ground(at, u.y);
    return g !== undefined && Math.abs(g - u.y) <= 1.1;
  }

  /** Along the lanes, towards a point further ahead the faster it goes. */
  route(u, target, keys, top) {
    if (u.s === undefined || u.s < 0) {
      u.astray = true;
      if (target) return this.hunt(u, target, distance(target.location, u), keys);
      keys.b = (u.dv ?? 0) > 0;
      return 0;
    }
    let look = this.r.look[0] + Math.max(0, u.dv ?? 0) * this.r.look[1];
    // The lane at the junction ahead is chosen in time to slow for it; up to it the car looks
    // no further than a little past it, so it does not cut the corner.
    if (u.pj) {
      const d = Math.hypot(u.pj.x - u.x, u.pj.z - u.z);
      if (d <= 3 || behind(u, u.pj)) {
        u.pj = undefined;
        u.pa = 0;
      } else {
        look = Math.min(look, d + 4);
      }
    }
    if (u.ns === undefined && !u.pj) this.commitAhead(u, target);
    for (let hops = 0; hops < 6; hops++) {
      const lane = this.cars.lane(u.s);
      if (u.i >= lane.n) {
        if (!this.next(u, target)) {
          u.s = -1;
          return this.route(u, target, keys, top);
        }
        continue;
      }
      const at = { x: lane.x[u.i], y: lane.y[u.i], z: lane.z[u.i] };
      if (distance(at, u) <= look && hops < 5) {
        u.i++;
        continue;
      }
      // Far from the lane, as after chasing someone off it: straight at them, or back to it.
      u.astray = distance(at, u) > 48;
      if (u.astray && target) return this.hunt(u, target, distance(target.location, u), keys);
      return this.pedals(u, this.face(u, at), this.cornerCap(u, top), keys, false);
    }
    return 0;
  }

  /** At a lane's end: on to the lane chosen for it on the way, else one chosen now. */
  next(u, target) {
    if (u.ns !== undefined) {
      const s = u.ns;
      const i = u.ni;
      u.ns = undefined;
      u.ni = undefined;
      if (s < 0) return false;
      u.s = s;
      u.i = i;
      return true;
    }
    const pick = this.choose(u.s, target);
    if (!pick) return false;
    this.junctionAt(u, u.s, pick);
    u.s = pick[0];
    u.i = pick[1];
    return true;
  }

  /** Back onto a lane near where it is. */
  relane(u) {
    const size = this.cars.rules.spot_cell;
    const spots = this.cars.spotsIn(Math.floor(u.x / size), Math.floor(u.z / size));
    if (spots.length < 2) return;
    const k = randInt(0, spots.length / 2 - 1);
    const lane = this.cars.lane(spots[2 * k]);
    const i = spots[2 * k + 1];
    if (distance({ x: lane.x[i], y: lane.y[i], z: lane.z[i] }, u) > 40) return;
    this.forgetJunction(u);
    u.s = spots[2 * k];
    u.i = i;
    u.astray = false;
  }

  // The traffic ahead of a police car pulls over to the side for a few seconds.

  clearWay(u) {
    const at = ahead(u, u.yaw, 10);
    this.cars.any(at, 7, u, (o) => {
      if (o.driven || o.parked || o.police || o.fallen || o.yieldTicks > 0) return false;
      this.pullOver(o);
      return false;
    });
  }

  pullOver(car) {
    const P = this.r.pull_over;
    this.wheel.glide?.pending.delete(car.id);
    const front = ahead(car, car.yaw, P.ahead);
    const room = (side) => {
      for (const d of [side / 2, side]) {
        const at = ahead(front, car.yaw + 90, d);
        if (this.cars.any(at, 2.5, car) || !this.level(at, car.y)) return false;
      }
      return true;
    };
    // To the right if there is room there, else to the left.
    let side;
    if (room(P.far)) side = 1;
    else if (room(-P.far)) side = -1;
    else return;
    car.yieldTicks = P.ticks;
    car.yieldSide = side;
    car.yieldAngle = 0;
    car.yieldLat = 0;
    car.yieldStop = false;
  }

  /** Drivable ground about level with `y` at `at`. */
  level(at, y) {
    const g = this.wheel.ground(at, y);
    return g !== undefined && Math.abs(g - y) <= 0.5;
  }

  /** Each tick: steering out to the side till half way over and back straight, never slower
   * than a creep till straight again, so one that stood creeps aside; then braking, waiting,
   * and back into the traffic. Anything in its way and it stops where it is. */
  yielding(car) {
    const P = this.r.pull_over;
    car.yieldTicks--;
    if (car.yieldTicks <= 0) {
      this.rejoin(car);
      return;
    }
    if (car.yieldStop) return;
    const half = P.far / 2;
    let c = (car.c ?? 0) - P.brake * 2000;
    if (car.yieldLat < half || car.yieldAngle > 0) c = Math.max(c, P.min * 2000);
    if (c <= 0) {
      car.c = 0;
      car.yieldStop = true;
      return;
    }
    car.c = c;
    const angle = clamp(car.yieldAngle + (car.yieldLat < half ? P.rate : -P.rate), 0, P.angle);
    const turn = angle - car.yieldAngle;
    car.yieldAngle = angle;
    const f = c / 2000;
    car.yieldLat += f * Math.sin(angle / DEG);
    const probe = ahead(ahead(car, car.yaw, P.ahead), car.yaw + 90, 0.8 * car.yieldSide);
    if (this.cars.any(probe, 2.5, car) || !this.level(probe, car.y)) {
      car.c = 0;
      car.yieldStop = true;
      return;
    }
    car.yaw += turn * car.yieldSide;
    const to = ahead(car, car.yaw, f);
    car.x = to.x;
    car.z = to.z;
    car.e.teleport(raised(car), { rotation: { x: 0, y: car.yaw } });
    this.cars.reindex(car);
  }

  /** Back into the traffic from where it stands; the points it drew level with or passed are
   * behind it. */
  rejoin(car) {
    car.yieldTicks = 0;
    car.yieldStop = false;
    for (let k = 0; k < 8 && car.tx !== undefined; k++) {
      const at = { x: car.tx, z: car.tz };
      if (Math.hypot(at.x - car.x, at.z - car.z) > 6 && !behind(car, at)) break;
      if (!this.cars.arrive(car)) break;
    }
  }

  // Once a second: every player's standing with the police, and every police car's.

  second(players, units) {
    const R = this.r;
    for (const p of players) {
      const st = this.stateOf(p.entity);
      if (st.grace > 0) st.grace--;
      if (p.spectator && st.heat > 0) this.clear(p.entity);
      if (st.heat <= 0) {
        st.stars = 0;
        st.lost = 0;
        st.bust = 0;
        this.ways.delete(p.entity.id);
        continue;
      }
      const nearest = this.visibleDistance(p, units);
      st.lost = nearest < Infinity ? 0 : st.lost + 1;
      if (st.lost >= R.heat.lost_after) st.heat = Math.max(0, st.heat - R.heat.cool_down);
      const was = st.stars;
      st.stars = this.starsFor(st.heat);
      // Allow time to respond once at the start of a chase. Reinforcements that cannot
      // see the player should not keep them wanted indefinitely.
      if (was === 0 && st.stars > 0) st.lost = 0;
      p.entity.setDynamicProperty("arnis:heat", st.heat);
      if (st.stars > was) this.sound(p.entity, "note.bell", 0.7);
      if (st.stars === 0 && was > 0) {
        st.lost = 0;
        st.bust = 0;
        this.ways.delete(p.entity.id);
        this.wheel.say(p.entity, "§aYou lost the police");
        this.sound(p.entity, "note.chime", 1.2);
        continue;
      }
      if (st.stars === 0) continue;
      if (this.caught(p, st, nearest)) continue;
      this.keepWay(p);
      this.reinforce(p, st, units, players);
      if (!p.driving && !p.riding) this.wheel.say(p.entity, this.starsText(p.entity));
    }
    for (const u of units) this.unit(u, players);
  }

  sound(player, id, pitch) {
    try {
      player.playSound(id, { volume: 0.8, pitch });
    } catch {
      // A sound is a nicety.
    }
  }

  /** One check a second for both losing the police and getting caught. A hidden car
   * cannot arrest the player, even if another car can see them from further away. */
  visibleDistance(p, units) {
    let best = Infinity;
    for (const u of units) {
      const d = distance(u, p.location);
      if (d > this.r.seen || d >= best || !this.sight(u, p.location)) continue;
      best = d;
      if (best <= this.r.bust[0]) break;
    }
    return best;
  }

  /** Standing still by a police car, on foot or in a car; twice as quick close up. */
  caught(p, st, d) {
    const [close, far, points] = this.r.bust;
    const car = p.driving ? p.car : undefined;
    // On foot, how far they went this second: someone running away is not standing still.
    const last = st.at;
    st.at = { x: p.location.x, z: p.location.z };
    const ran = last ? Math.hypot(p.location.x - last.x, p.location.z - last.z) : 0;
    const moving = car ? Math.abs(car.dv ?? 0) > this.r.bust_speed : ran > this.r.bust_speed * 20;
    if (d > far || moving) {
      st.bust = 0;
      return false;
    }
    st.bust += d <= close ? 2 : 1;
    if (st.bust < points) {
      this.sound(p.entity, "note.bass", 0.6);
      return false;
    }
    this.busted(p, car);
    return true;
  }

  /** Caught: the car is taken, and the player brought to the nearest refuge. */
  busted(p, car) {
    const player = p.entity;
    try {
      if (car) {
        car.e.getComponent("minecraft:rideable")?.ejectRider(player);
        // A race car has no replacement. Without its driver it parks normally.
        if (!car.race) this.cars.despawn(car);
      }
    } catch (e) {
      warn("taking a car", e);
    }
    this.clear(player);
    this.wheel.say(player, "");
    this.stateOf(player).grace = this.r.heat.grace;
    let refuge;
    let best = Infinity;
    for (const r of this.r.refuges) {
      const d = Math.hypot(r[0] - p.location.x, r[2] - p.location.z);
      if (d < best) {
        best = d;
        refuge = r;
      }
    }
    try {
      player.onScreenDisplay.setTitle("§c§lBUSTED", {
        subtitle: `§7${refuge ? refuge[3] : "Pursuit ended"}`,
        fadeInDuration: 5,
        stayDuration: 50,
        fadeOutDuration: 15,
      });
      this.sound(player, "random.door_close", 0.8);
      if (refuge) player.teleport({ x: refuge[0], y: refuge[1], z: refuge[2] });
    } catch (e) {
      warn("bringing a player in", e);
    }
  }

  /** A police car for each star, up to a few, from the roads around; one a second at most. */
  reinforce(p, st, units, players) {
    const R = this.r;
    const near = units.filter((u) => distance(u, p.location) <= R.give_up).length;
    if (near >= Math.min(st.stars + 1, R.units) || units.length >= R.units_all) return;
    const [spawnNear, spawnFar, hidden] = R.spawn;
    const size = this.cars.rules.spot_cell;
    for (let tries = 0; tries < 32; tries++) {
      const cx = Math.floor(p.location.x / size) + randInt(-1, 1);
      const cz = Math.floor(p.location.z / size) + randInt(-1, 1);
      const spots = this.cars.spotsIn(cx, cz);
      if (spots.length < 2) continue;
      const k = randInt(0, spots.length / 2 - 1);
      const s = spots[2 * k];
      const i = spots[2 * k + 1];
      const lane = this.cars.lane(s);
      if (i + 1 >= lane.n) continue;
      const spot = { x: lane.x[i], y: lane.y[i], z: lane.z[i] };
      const d = distance(spot, p.location);
      if (d < spawnNear || d > spawnFar || !this.cars.loaded(spot)) continue;
      // Where the way by road to the player is known, a lane that leads there soon will do;
      // else only one that runs towards them, so the car comes their way.
      const cost = this.wayTo(p);
      const soon =
        cost !== undefined &&
        cost[s] - Math.hypot(spot.x - lane.x[0], spot.z - lane.z[0]) <= R.way.spawn_road;
      const toward =
        (lane.x[i + 1] - spot.x) * (p.location.x - spot.x) + (lane.z[i + 1] - spot.z) * (p.location.z - spot.z);
      if (!soon && toward <= 0) continue;
      if (players.some((o) => distance(o.location, spot) <= hidden)) continue;
      if (this.cars.any(spot, 12)) continue;
      try {
        const u = this.cars.spawn(POLICE_CAR, spot, s, i + 1, 1000);
        u.police = true;
        u.driven = true;
        u.e.setDynamicProperty("arnis:police", true);
        u.dv = this.speeds.start;
        u.steer = 0;
        u.siren = false;
        // The next player in this same second must see the new unit in both limits.
        units.push(u);
      } catch (e) {
        warn("bringing in a police car", e);
      }
      return;
    }
  }

  /** A police car leaves where nobody sees it go: nobody wanted near, patrolled long enough,
   * or stuck again and again. */
  unit(u, players) {
    const R = this.r;
    let nearest = Infinity;
    let target;
    for (const p of players) {
      if (this.stateOf(p.entity).stars <= 0) continue;
      const d = distance(p.location, u);
      if (d < nearest) {
        nearest = d;
        target = p;
      }
    }
    const wanted = nearest <= R.give_up;
    u.idle = wanted ? 0 : (u.idle ?? 0) + 1;
    if (u.turnT > 0) u.turnT--;
    // Getting no nearer the player for a while, as the crow flies or by road: another comes
    // from a road that leads there. Turning round counts as neither.
    if (wanted) {
      if (u.best === undefined || nearest < u.best * 0.95 || nearest <= R.hunt) {
        u.best = nearest;
        u.noProgress = 0;
      } else {
        u.noProgress = (u.noProgress ?? 0) + 1;
      }
      const cost = this.wayTo(target);
      if (cost && u.s !== undefined && u.s >= 0 && cost[u.s] < Infinity) {
        const lane = this.cars.lane(u.s);
        const road = Math.max(0, cost[u.s] - Math.hypot(lane.x[0] - u.x, lane.z[0] - u.z));
        if (u.bestRoad === undefined || road < u.bestRoad - 8) u.noProgress = 0;
        u.bestRoad = Math.min(u.bestRoad ?? Infinity, road);
      } else {
        u.bestRoad = undefined;
      }
      if (u.turnT > 0) u.noProgress = 0;
    }
    const near = (d) => players.some((p) => distance(p.location, u) <= d);
    const [, far, hidden] = R.spawn;
    if (
      (u.idle >= R.patrol_seconds && !near(hidden)) ||
      (u.idle >= 3 && !near(far)) ||
      ((u.times ?? 0) >= R.stuck[2] && !near(hidden)) ||
      ((u.noProgress ?? 0) >= R.no_progress && !near(hidden))
    ) {
      this.cars.despawn(u);
      return;
    }
    if (u.astray) this.relane(u);
    this.turnCheck(u, players);
  }
}
