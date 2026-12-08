// The police chase, as the Java pack's: offences make a player wanted, police cars come with
// lights and sirens and chase them by the lanes and straight at them once close, the traffic
// pulls over for them, and standing still beside one for a few seconds is getting caught.
// The police drive with the same physics as players (wheel.js); this decides what they press.
import { world } from "@minecraft/server";
import { ahead, distance, randInt, raised, warn, yawOf } from "./util.js";

const SIREN = "arnis:siren";
const SOUND = "arnis.police.siren";
const DEG = 180 / Math.PI;
/** The police car's entity, `arnis:` and this. */
const POLICE_CAR = "car_police";

function clamp(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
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
    player.setDynamicProperty("arnis:heat", 0);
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
      if (u.backOut > 0) {
        u.backOut--;
        aim = -this.face(u, target.location) / 20;
        keys.b = true;
      } else {
        // Up against something with its foot down and getting nowhere: it backs out.
        u.stuck = u.hitGas && Math.abs(u.dv ?? 0) <= 0.03 ? (u.stuck ?? 0) + 1 : 0;
        // Waiting behind cars with no way round, as in a jam, counts too, if longer.
        u.waited = u.blocked ? (u.waited ?? 0) + 1 : 0;
        if (u.stuck >= R.stuck[0] || u.waited >= R.stuck[3]) {
          u.stuck = 0;
          u.waited = 0;
          u.backOut = R.stuck[1];
          u.times = (u.times ?? 0) + 1;
        }
        if (best <= R.hunt && this.sight(u, target.location)) aim = this.hunt(u, target, best, keys);
        else aim = this.route(u, target, keys, this.speeds.top);
      }
    }
    this.wheel.driveCar(u, keys, undefined, players, clamp(aim, -1, 1));
    u.hitGas = keys.f && u.hit > 0;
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
    const band = 0.025;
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
    const look = this.r.look[0] + Math.max(0, u.dv ?? 0) * this.r.look[1];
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
      return this.pedals(u, this.face(u, at), top, keys, false);
    }
    return 0;
  }

  /** At a lane's end: of the lanes it leads to, the one ending nearest the player, or any. */
  next(u, target) {
    const next = this.cars.lane(u.s).next;
    if (next.length === 0) return false;
    let pick = next[randInt(0, next.length - 1)];
    if (target) {
      let best = Infinity;
      for (const n of next) {
        const lane = this.cars.lane(n[0]);
        const end = { x: lane.x[lane.n - 1], y: lane.y[lane.n - 1], z: lane.z[lane.n - 1] };
        const d = Math.hypot(end.x - target.location.x, end.z - target.location.z);
        if (d < best) {
          best = d;
          pick = n;
        }
      }
    }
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
    u.s = spots[2 * k];
    u.i = i;
    u.astray = false;
  }

  // The traffic ahead of a police car pulls over to the side for a few seconds.

  clearWay(u) {
    const at = ahead(u, u.yaw, 10);
    this.cars.any(at, 7, u, (o) => {
      if (o.driven || o.parked || o.police || o.yieldTicks > 0) return false;
      this.pullOver(o);
      return false;
    });
  }

  pullOver(car) {
    const [far, steps, ticks] = this.r.pull_over;
    this.wheel.glide?.pending.delete(car.id);
    const level = (side) => {
      for (const d of [side / 2, side]) {
        const at = ahead(ahead(car, car.yaw, 0), car.yaw + 90, d);
        if (this.cars.any(at, 2.5, car)) return false;
        const g = this.wheel.ground(at, car.y);
        if (g === undefined || Math.abs(g - car.y) > 0.5) return false;
      }
      return true;
    };
    // To the right if there is room there, else to the left.
    let side;
    if (level(far)) side = far;
    else if (level(-far)) side = -far;
    else return;
    car.yieldTicks = ticks;
    car.yieldSteps = steps;
    car.yieldSide = side / steps;
  }

  /** Each tick: slowing down and over to the side, then waiting, then back to its lane. */
  yielding(car) {
    car.yieldTicks--;
    if (car.yieldTicks <= 0) {
      // A point it already drew level with is passed.
      if (car.tx !== undefined && distance({ x: car.tx, y: car.ty, z: car.tz }, car) <= 6) this.cars.arrive(car);
      return;
    }
    if (car.yieldSteps <= 0) return;
    car.yieldSteps--;
    car.c = Math.floor((car.c ?? 0) * 0.75);
    const forward = ahead(car, car.yaw, car.c / 2000);
    const to = ahead(forward, car.yaw + 90, car.yieldSide);
    car.x = to.x;
    car.z = to.z;
    car.e.teleport(raised(car), { rotation: { x: 0, y: car.yaw } });
    this.cars.reindex(car);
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
        continue;
      }
      const seen = units.some((u) => distance(u, p.location) <= R.seen);
      st.lost = seen ? 0 : st.lost + 1;
      if (st.lost >= R.heat.lost_after) st.heat = Math.max(0, st.heat - R.heat.cool_down);
      const was = st.stars;
      st.stars = this.starsFor(st.heat);
      p.entity.setDynamicProperty("arnis:heat", st.heat);
      if (st.stars > was) this.sound(p.entity, "note.bell", 0.7);
      if (st.stars === 0 && was > 0) {
        st.bust = 0;
        this.wheel.say(p.entity, "§aYou lost the police");
        this.sound(p.entity, "note.chime", 1.2);
        continue;
      }
      if (st.stars === 0) continue;
      if (this.caught(p, st, units)) continue;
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

  /** Standing still by a police car, on foot or in a car; twice as quick close up. */
  caught(p, st, units) {
    const [close, far, points] = this.r.bust;
    const d = Math.min(...units.map((u) => distance(u, p.location)), Infinity);
    const car = p.driving ? this.wheel.seatOf(p.entity) : undefined;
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
        this.cars.despawn(car);
      }
    } catch (e) {
      warn("taking a car", e);
    }
    this.clear(player);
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
        subtitle: `§7${refuge ? refuge[3] : "The police took the car"}`,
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
      // Only where the lane runs towards the player, so the car comes their way.
      const toward =
        (lane.x[i + 1] - spot.x) * (p.location.x - spot.x) + (lane.z[i + 1] - spot.z) * (p.location.z - spot.z);
      if (toward <= 0) continue;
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
        // It has a while to find the player before they count as out of sight.
        st.lost = 0;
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
    for (const p of players) {
      if (this.stateOf(p.entity).stars > 0) nearest = Math.min(nearest, distance(p.location, u));
    }
    const wanted = nearest <= R.give_up;
    u.idle = wanted ? 0 : (u.idle ?? 0) + 1;
    // Getting no nearer the player for a while, as one sent round the houses: another comes
    // from a road that leads there.
    if (wanted) {
      if (u.best === undefined || nearest < u.best * 0.95 || nearest <= R.hunt) {
        u.best = nearest;
        u.noProgress = 0;
      } else {
        u.noProgress = (u.noProgress ?? 0) + 1;
      }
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
  }
}
