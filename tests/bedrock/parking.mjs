// Run with node tests/bedrock/parking.mjs. A car park can exist without any traffic lanes.
import assert from "node:assert/strict";
import { importScript } from "./scripts.mjs";

const props = new Map();
const server = {
  system: { currentTick: -1200 },
  world: {
    getDynamicProperty: (key) => props.get(key),
    setDynamicProperty: (key, value) => props.set(key, value),
  },
  ButtonState: { Pressed: 1 }, InputButton: { Jump: "jump" },
};
const { Cars } = await importScript("cars.js", server);
const { Wheel } = await importScript("wheel.js", server);

let loaded = false;
let fail = true;
const entities = [];
const dim = {
  isChunkLoaded: () => loaded,
  getEntities: () => entities.filter((e) => e.isValid),
  spawnEntity(typeId, location, { initialRotation }) {
    if (fail) {
      fail = false;
      throw new Error("unloading chunk");
    }
    const data = new Map();
    const e = {
      id: String(entities.length), typeId, location, isValid: true,
      getRotation: () => ({ y: initialRotation }),
      getProperty: () => 0,
      setDynamicProperty: (key, value) => data.set(key, value),
      getDynamicProperty: (key) => data.get(key),
      remove() { this.isValid = false; },
    };
    entities.push(e);
    return e;
  },
};

const load = () => new Cars(dim, {
  size: 0.5, lanes: [], start: [],
  rules: { look: [[1, 2]], long_extra: 2, long_kinds: [] },
  parking: {
    "-1_0": [[-1.5, 65, 1, 37, "car_park_sedan_red"], [-1.5, 69, 1, -143, "car_park_sedan_blue"]],
    "0_0": [[5, 65, 4, 45, "car_formula_red"]],
    "5_0": Array.from({ length: 20 }, (_, i) => [320 + (i % 5) * 4, 65, 4 + Math.floor(i / 5) * 6, 90, "car_gt_blue"]),
  },
});
const p = { location: { x: 1, y: 65, z: 2 } };
const cars = load();
cars.step([p]);
assert.equal(entities.length, 0);
loaded = true;
cars.parkedBays([p]);
assert.equal(entities.length, 2, "one failed spawn can be retried");
cars.parkedBays([p, p]);
assert.equal(entities.length, 3, "two players, two decks, no duplicates");

const reloaded = load();
reloaded.step([p]);
assert.equal(entities.length, 3);
assert.equal(reloaded.cars.size, 3);
const wheel = new Wheel(dim, reloaded, {
  rules: { body: [1], long_body: [2], full_body: [1.8], long_body_r: 1, full_body_r: 1, tow_after: 1 },
  kinds: { park_sedan: [2, 0.7, 1.4, 4], formula: [1, 0.4, 0.8, 2.5] },
});
wheel.police = { stolen() { assert.fail("entering a parked car is not a carjacking"); } };
wheel.second([]);
assert.equal(dim.getEntities().length, 3, "the tow timer skips original bays");
for (const car of reloaded.cars.values()) {
  assert.ok(car.home && car.parked && !car.driven);
  assert.equal(car.full, car.x < 0);
  assert.equal(car.yaw, car.x > 0 ? 45 : car.y === 65 ? 37 : -143);
  const angles = [];
  const driver = { id: "p", inputInfo: { getMovementVector: () => ({ x: 0, y: 0 }), getButtonState: () => 0 },
    setRotation(angle) { angles.push(angle); } };
  const rider = { entity: driver, mount: car.e };
  wheel.tick([rider]);
  wheel.tick([rider]);
  wheel.tick([]);
  assert.deepEqual(angles, [{ x: 5, y: car.yaw }], "face forward only once per boarding");
  wheel.take(car, p);
  assert.equal(car.dv, 0);
  assert.equal(car.race, car.x > 0);
  const driven = load().adopt(car.e);
  assert.ok(driven.driven && !driven.parked && !driven.home);
  wheel.park(driven);
  const parked = load().adopt(car.e);
  assert.ok(parked.parked && !parked.driven && !parked.home);
  assert.equal(parked.race, car.race);
  reloaded.cars.set(car.id, parked);
}
const towed = [];
reloaded.despawn = (car) => towed.push(car);
wheel.second([]);
assert.equal(towed.length, 2);
assert.ok(towed.every((car) => !car.race), "the only race cars are the ones made with the world");
const far = { location: { x: 320, y: 65, z: 4 } };
cars.parkedBays([far]);
assert.equal(entities.length, 15, "dense lots spread spawns over multiple steps");
load().parkedBays([far]);
assert.equal(entities.length, 23);
load().parkedBays([far]);
assert.equal(entities.length, 23);
console.log("Parked cars: bays, decks, reloads, boarding and batching passed");
