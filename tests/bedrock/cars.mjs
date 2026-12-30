// Run with node tests/bedrock/cars.mjs. Exercise the shipped traffic loop.
import assert from "node:assert/strict";
import { importScript } from "./scripts.mjs";

const { Cars } = await importScript("cars.js", {
  world: { getDynamicProperty() {}, setDynamicProperty() {} }, system: {}, InputButton: {}, ButtonState: {},
});

const air = { typeId: "minecraft:air", isAir: true };
const stone = { typeId: "minecraft:stone" };
const slab = { typeId: "minecraft:stone_block_slab", permutation: { getState: () => "bottom" } };
const rules = {
  look: [[3, 1.7, 3], [6, 1.7, 3], [10, 2, 2], [14.5, 2.5, 1]],
  same_way: 67.5, long_extra: 2.7, stacked: 1.2, long_kinds: ["bus"],
  close_ahead: [0.7, 0.65], long_close_ahead: [2.7, 1.4], traffic_lengths: [4.6, 10],
  crossing: [3, 1.7], player: [3, 6, 2], give_way: 30,
};

function network(lanes, getBlock, size = 1, start = []) {
  return new Cars({ isChunkLoaded: () => true, getBlock }, {
    size, accel: 25, start, lanes, rules,
  }, { move(e, from, to) { e.location = { x: to.x, y: to.y + 1, z: to.z }; } });
}

// Two parallel approaches end four metres before a common exit.
function approach(merge, first) {
  const cars = network([
    { p: "-18,0,0", n: "2,0,0", v: 1000 },
    { p: "18,0,0", n: "2,0,0", v: 1000 },
    { p: "0,0,40,0,0,800", n: "", v: 1000, merge },
  ], ({ y }) => y < 0 ? stone : air);
  const enter = (s) => {
    const saved = new Map([["arnis:s", s], ["arnis:i", 0], ["arnis:p", 1000]]);
    const car = cars.adopt({
      id: String(s), location: { x: s ? 1.8 : -1.8, y: 1, z: 0 },
      getRotation: () => ({ y: 0 }), getProperty() {}, setProperty() {},
      getDynamicProperty: (key) => saved.get(key),
      setDynamicProperty: (key, value) => saved.set(key, value),
    });
    cars.index(car);
    car.c = 1000;
    assert.ok(cars.turn(car));
    return car;
  };
  const a = enter(first);
  const b = enter(1 - first);
  // Player cars may still remember this lane even when well away from it.
  cars.index({ s: 2, x: -6, y: 0, z: 4, parked: true });
  cars.index({ s: 2, x: 6, y: 0, z: 4, driven: true });
  const step = () => {
    cars.drive(a, []);
    cars.drive(b, []);
  };
  step();
  assert.ok(a.z > 0);
  assert.equal(cars.adopt(a.e).j, false);
  if (!merge) {
    assert.ok(b.z > 0);
    return;
  }
  assert.equal(b.z, 0);
  assert.equal(cars.adopt(b.e).j, true);
  b.q = 400; // Even after a long hold only the first car may enter.
  for (let i = 0; i < 50 && b.z === 0; i++) {
    step();
    if (a.z <= 4 + merge) assert.equal(b.z, 0);
  }
  assert.ok(b.z > 0);
  assert.equal(cars.adopt(b.e).j, false);
}

approach(8, 0);
approach(8, 1);
approach(undefined, 0);

function driver(getBlock, { size = 1, bus = false, speed = 1000, route = "5,0,805", z = 0.5 } = {}) {
  const cars = network([{ p: route, n: "", v: speed }], getBlock, size);
  const saved = new Map([["arnis:s", 0], ["arnis:i", 0], ["arnis:p", 1000]]);
  const car = cars.adopt({
    id: "probe", typeId: bus ? "arnis:car_bus_red" : "arnis:car_sedan_red",
    location: { x: 0.5, y: 1, z }, isValid: true, remove() { this.isValid = false; },
    getRotation: () => ({ y: 0 }), getProperty() {}, setProperty() {},
    getDynamicProperty: (key) => saved.get(key),
    setDynamicProperty: (key, value) => saved.set(key, value),
  });
  cars.index(car);
  car.c = speed;
  const advance = (n) => {
    for (let i = 0; i < n; i++) cars.drive(car, []);
  };
  return { cars, car, advance };
}

// A road edited after generation. Stop at a two-block wall, set off again
// once it is removed, then fall through a missing bridge onto the lower deck.
for (const floor of [stone, slab]) {
  let closed = true;
  const { cars, car, advance } = driver(({ y, z }) => {
    if (closed && z === 16 && (y === 0 || y === 1)) return stone;
    if (y === -1 && (z < 22 || z > 34)) return stone;
    return y === -7 ? floor : air;
  });
  advance(40);
  assert.equal(car.c, 0);
  assert.equal(car.b, 1);
  assert.ok(car.z >= 13 && car.z + 2.3 < 16);
  closed = false;
  advance(50);
  assert.equal(car.fallen, true);
  assert.equal(car.y, floor === slab ? -6.5 : -6);
  assert.equal(car.c, 0);
  assert.ok(car.z > 22 && car.z < 26);
  const wreck = cars.adopt(car.e);
  cars.drive(wreck, []);
  assert.equal(wreck.fallen, true);
  assert.equal(wreck.y, car.y);
  assert.equal(wreck.z, car.z);
  advance(600 - car.q);
  assert.equal(car.e.isValid, false);
}

// Even when a fast car covers several blocks in a step it cannot skip
// a one-block-thick barrier. Buses and scaled vehicles stop further back.
for (const [bus, size, nose] of [[false, 1, 2.3], [true, 1, 5], [true, 2, 10]]) {
  const bars = { typeId: "minecraft:iron_bars" };
  const { car, advance } = driver(({ y, z }) =>
    y === -1 ? stone : y === 0 && z === -4 ? bars : air,
  { speed: 5000, z: -16.5, size, bus });
  advance(100);
  assert.equal(car.c, 0);
  assert.ok(car.z + nose < -4 && car.z + nose > -4.1);
}

// The nose must not be extrapolated beyond a short, steep descent
// into the next road surface, or beyond a corner into a wall.
{
  const { car, advance } = driver(({ y, z }) => {
    if (z >= 4) return stone;
    return y <= (z < 1 ? -1 : -2) ? stone : air;
  }, { bus: true, route: "5,-10,15,0,0,20,600,0,0" });
  advance(10);
  assert.equal(car.y, -1);
  assert.equal(car.z, 3.5);
  assert.ok(car.x > 4);
}

// Just after a turn the new direction may put the nose beyond
// a near wall. Checking only the end of the nose would miss it.
{
  const { car, advance } = driver(({ x, y }) =>
    y < 0 || (x === 1 && y <= 1) ? stone : air,
  { route: "805,0,5" });
  advance(3);
  assert.equal(car.x, 0.5);
  assert.equal(car.c, 0);
}

// Small holes between the axles, a one-block rise, rails, and a slab
// ramp don't strand cars. A solid deck protects them from the void below.
{
  const { car, advance } = driver(({ y, z }) => {
    if (y === -1 && z !== 4) return stone;
    if (z === 7 && y === 0) return { typeId: "minecraft:rail" };
    if (z === 10 && y === 0) return slab;
    if (z >= 11 && y === 0) return stone;
    return air;
  }, { route: "5,0,105,0,10,10,0,0,500" });
  advance(25);
  assert.equal(car.y, 1);
  assert.ok(car.z > 20);
}

// A chunk can disappear at any block query. Unknown ground is not
// evidence of a hole, and the car waits for an unknown road ahead.
for (const throws of [false, true]) {
  let loaded = false;
  const { car, advance } = driver(({ y }) => {
    if (!loaded) {
      if (throws) throw Error("unloaded");
      return undefined;
    }
    return y < 0 ? stone : air;
  });
  advance(3);
  assert.equal(car.fallen, false);
  assert.equal(car.z, 0.5);
  loaded = true;
  advance(4);
  assert.ok(car.z > 0.5);
}

// Keep blocked spawn points out of both the initial placements and
// the replacements brought in later. A road repaired in-game works again.
{
  let closed = true;
  const getBlock = ({ y, z }) => {
    if (closed && z === 0 && y === 1) return stone;
    return y === -1 && z !== 10 ? stone : air;
  };
  const start = [0, 10, 20].map(z => [0, 1, 0, 0, z, 0, 1000]);
  const cars = network([{ p: "0,0,0,0,0,800", n: "", v: 1000 }], getBlock, 1, start);
  const spawned = [];
  cars.bodies = ["car_sedan_red"];
  cars.spawn = (_, at) => { spawned.push(at.z); return { v: 1000, m: -1 }; };
  cars.place([{ location: { x: 0, y: 1, z: 0 } }]);
  assert.deepEqual(spawned, [20]);
  cars.rules = { ...rules, spot_cell: 64, near: 1, kinds: [["sedan", 1]], pace: [880, 1120] };
  cars.colours = { sedan: ["red"] };
  cars.spotsIn = () => new Array(16).fill(0);
  const players = [{ location: { x: 0, y: 1, z: 80 } }];
  cars.respawn(players);
  assert.deepEqual(spawned, [20]);
  closed = false;
  cars.respawn(players);
  assert.deepEqual(spawned, [20, 0]);
}
