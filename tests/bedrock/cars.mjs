// Run with node tests/bedrock/cars.mjs. Exercise the shipped traffic loop.
import assert from "node:assert/strict";
import { importScript } from "./scripts.mjs";

const { Cars } = await importScript("cars.js", {
  world: { getDynamicProperty() {} }, system: {},
});

// Two parallel approaches end four metres before a common exit.
function approach(merge, first) {
  const cars = new Cars({ isChunkLoaded: () => true }, {
    size: 1, accel: 25, start: [],
    lanes: [
      { p: "-18,0,0", n: "2,0,0", v: 1000 },
      { p: "18,0,0", n: "2,0,0", v: 1000 },
      { p: "0,0,40,0,0,800", n: "", v: 1000, merge },
    ],
    rules: {
      look: [[3, 1.7, 3], [6, 1.7, 3], [10, 2, 2], [14.5, 2.5, 1]],
      same_way: 67.5, long_extra: 2.7, stacked: 1.2, long_kinds: [],
      close_ahead: [0.7, 0.65], long_close_ahead: [2.7, 1.4],
      crossing: [3, 1.7], player: [3, 6, 2], give_way: 30,
    },
  }, { move() {} });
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
