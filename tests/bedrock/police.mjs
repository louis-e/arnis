// Run with node tests/bedrock/police.mjs. Use the actual chase and driver on a flat road.
import assert from "node:assert/strict";
import { importScript } from "./scripts.mjs";

const server = {
  world: { afterEvents: { entityDie: { subscribe() {} } } }, system: {},
  ButtonState: { Pressed: 1 }, InputButton: { Jump: "jump" },
};
const { Police } = await importScript("police.js", server);
const { Wheel } = await importScript("wheel.js", server);

function player(id = 0) {
  const entity = {
    id, heat: 150, titles: [],
    getDynamicProperty() { return this.heat; },
    setDynamicProperty(key, value) { this.heat = value; },
    playSound() {},
    onScreenDisplay: { setActionBar(text) { entity.bar = text; }, setTitle(text) { entity.titles.push(text); } },
  };
  return { entity, location: { x: 256 * id, y: 0, z: 0 } };
}

function setup(scale = 1) {
  // A wall separates the player at the origin from all units to the east.
  const dim = {
    getBlockFromRay(from) { return from.x > 0 ? {} : undefined; },
    getBlock({ y }) { return y >= 0 ? { isAir: true, typeId: "minecraft:air" } : { typeId: "minecraft:stone" }; },
    isChunkLoaded() { return true; },
  };
  const cars = {
    cars: new Map(), rules: { spot_cell: 64 }, spotsIn: () => [],
    loaded: () => true, any: () => false, reindex() {}, wheels() {},
    despawn(car) { this.cars.delete(car.id); },
  };
  const wheel = new Wheel(dim, cars, {
    kinds: { formula: [2.36, 0.75, 1.575, 5.51] },
    rules: {
      body: [1.8], long_body: [3.6], full_body: [1.8], long_body_r: 1.3, full_body_r: 1,
      top: 1.35, race: { top: 2.1, hand: 0.0375 }, air: 0.00175, roll: 0.00075,
      climb: 0.25, steer_back: 0.24, steer_rate: 0.16,
    },
  });
  const police = new Police(dim, cars, wheel, {
    heat: { max: 2000, stars: [100, 300, 600, 1000, 1500], lost_after: 10, cool_down: 20, grace: 20 },
    seen: 64, units: 5, units_all: 10, spawn: [32, 96, 24], give_up: 220, hunt: 24,
    bust: [8, 16, 6], bust_speed: 0.075 * scale, speed_band: 0.025 * scale,
    speeds: { top: 1.55 * scale, bend: 0.85 * scale, corner: 0.45 * scale, creep: 0.175 * scale, start: 0.5 * scale },
    way: { len: "", rev: "", pre: "", reach: 480, moved: 32, seconds: 2, spawn_road: 160 },
    patrol_seconds: 60, no_progress: 8, stuck: [12, 20, 2, 40], refuges: [],
  });
  return { police, cars, wheel };
}

// Hiding interrupts an arrest. No new line of sight means losing the star after
// ten seconds and three cooling steps, even with an officer only five blocks away.
{
  const { police } = setup();
  const p = player();
  const officer = { x: -5, y: 0, z: 0 };
  police.second([p], [officer]);
  assert.equal(police.stateOf(p.entity).bust, 2);
  officer.x = 5;
  for (let i = 0; i < 12; i++) police.second([p], [officer]);
  assert.equal(police.stateOf(p.entity).stars, 0);
  assert.equal(p.entity.heat, 90);
  assert.deepEqual(p.entity.titles, []);
}

// A hidden close unit cannot speed up an arrest by a visible unit further away.
// Only the irreplaceable circuit car stays parked after a driver is caught.
for (const race of [false, true]) {
  const { police, cars, wheel } = setup();
  const p = player();
  let ejected;
  const car = {
    id: "car", ...p.location, yaw: 0, driven: true, race, dv: 0,
    e: {
      typeId: race ? "arnis:car_formula_red" : "arnis:car_sedan_red",
      getComponent: () => ({ ejectRider(who) { ejected = who; } }),
      setProperty() {}, setDynamicProperty() {},
    },
  };
  cars.cars.set(car.id, car);
  Object.assign(p, { car, driving: true, riding: true });
  const units = [{ x: 5, y: 0, z: 0 }, { x: -14, y: 0, z: 0 }];
  for (let i = 0; i < 5; i++) police.second([p], units);
  assert.equal(ejected, undefined);
  police.second([p], units);
  assert.equal(ejected, p.entity);
  assert.equal(p.entity.bar, "");
  assert.equal(p.entity.heat, 0);
  assert.equal(police.stateOf(p.entity).grace, 20);
  assert.equal(cars.cars.has(car.id), race);
  if (race) {
    wheel.tick([]);
    assert.ok(car.parked && !car.driven);
  }
}

// On tiny worlds even the creep speed used to fall inside the coasting band.
for (const scale of [0.05, 0.1, 1, 3]) {
  const { police } = setup(scale);
  const keys = {};
  police.pedals({ x: 0, y: 0, z: 0, yaw: 0, dv: 0 }, 90, police.speeds.top, keys, false);
  assert.equal(keys.f, true);
}

// A world generated before the per-scale band still uses its old tolerance.
{
  const { police } = setup();
  delete police.r.speed_band;
  const keys = {};
  police.pedals({ x: 0, y: 0, z: 0, yaw: 0, dv: 0 }, 90, police.speeds.top, keys, false);
  assert.equal(keys.f, true);
}

// Eleven concurrent searches on separate roads share one global unit budget.
// A replacement unit spawning behind a wall cannot restart the search clock.
{
  const { police, cars } = setup();
  cars.spotsIn = (x, z) => x % 4 === 0 && z === 0 ? [x / 4, 0] : [];
  cars.lane = (s) => ({ n: 2, x: [256 * s + 50, 256 * s + 40], y: [0, 0], z: [0, 0], next: [] });
  cars.spawn = (name, at, s) => {
    const u = { ...at, id: s, s, yaw: 90, e: { setDynamicProperty() {} } };
    cars.cars.set(s, u);
    return u;
  };
  const players = Array.from({ length: 11 }, (_, i) => player(i));
  const random = Math.random;
  try {
    Math.random = () => 0.5; // Each search picks the lane in the player's own cell.
    police.second(players, []);
    assert.equal(police.units().length, 10);
    assert.equal(police.stateOf(players[0].entity).lost, 1);
  } finally {
    Math.random = random;
  }
}
console.log("Police: visibility, arrests, parking, pursuit speeds and unit limits passed");
