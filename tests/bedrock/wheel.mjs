// Run with node tests/bedrock/wheel.mjs. Use the actual driving loop on a flat road.
import assert from "node:assert/strict";
import { importScript } from "./scripts.mjs";

const { Wheel } = await importScript("wheel.js", {
  ButtonState: { Pressed: 1 }, InputButton: { Jump: "jump" }, world: {}, system: {},
});

// 1:1, in blocks and ticks, as in driving::bedrock_rules and bedrock_kind.
const rules = {
  top: 1.35, reverse: 0.3, gas: 0.01, brake: 0.02, rgas: 0.00625, hand: 0.0225,
  race: { top: 2.1, gas: 0.0225, brake: 0.0375, hand: 0.0375, car_grip: 0.045 },
  roll: 0.00075, air: 0.00175, grip: 0.02, car_grip: 0.025, slide: 0.2, knock: 0.1,
  steer_rate: 0.16, steer_back: 0.24, climb: 0.25, gravity: 0.08, hint: 5, kmh: 72,
  sweep_from: 0.4, sweep_step: 0.70,
  body: [-1.8, 0, 1.8], body_r: 1, long_body: [-3.6, 0, 3.6], long_body_r: 1.3, person: 0.8,
  full_body: [-1.8, 0, 1.8], full_body_r: 1,
};
const kinds = {
  sedan: [2.07, 0.6825, 1.38, 4.83], bus: [4.5, 0.9375, 3, 12],
  formula: [2.3625, 0.75, 1.575, 5.51], gt: [2.1375, 0.75, 1.425, 4.99],
};
let samples = 0;
const dim = {
  isChunkLoaded() { samples++; return true; },
  getBlock({ y }) { return y >= 0 ? { isAir: true, typeId: "minecraft:air" } : { typeId: "minecraft:stone" }; },
};
const cars = { cars: new Map(), wheels() {}, reindex() {}, any() {} };
const wheel = new Wheel(dim, cars, { rules, kinds });
const makeCar = (dv, long = false) => ({
  x: 0, y: 0, z: 0, yaw: 0, dv, long, id: "car",
  e: { typeId: long ? "arnis:car_bus_red" : "arnis:car_sedan_red", teleport() {}, setProperty() {}, setDynamicProperty() {} },
});
const angles = [];
const driver = { id: "driver", setRotation(angle) { angles.push(angle); }, onScreenDisplay: { setActionBar() {} } };
const drive = (car, keys = {}) => wheel.driveCar(car, keys, driver, []);
const near = (a, b) => assert.ok(Math.abs(a - b) < 1e-8, `${a} vs ${b}`);

// The first input takes the wheel and starts steering on that same sample.
const car = makeCar(0);
cars.cars.set(car.id, car);
let reads = 0;
driver.inputInfo = {
  getMovementVector() { reads++; return { x: 0.71, y: 0.71 }; }, getButtonState() { return 0; },
};
wheel.tick([{ entity: driver, mount: { id: car.id, isValid: true } }]);
assert.equal(reads, 1);
assert.deepEqual(angles, [{ x: 5, y: 0 }], "face the road when boarding moving traffic");
near(car.steer, -0.16);
assert.ok(car.yaw < 0 && car.z > 0);
assert.equal(samples, 5); // two axles and three bumper probes

// A tap releases immediately. Countersteering crosses centre on tick three, with the
// same response either way. Both keys held are neutral.
drive(car);
near(car.steer, 0);
for (const direction of [1, -1]) {
  const c = makeCar(0.5);
  const stick = (d) => drive(c, { r: d > 0, l: d < 0 });
  for (let i = 1; i <= 7; i++) {
    stick(direction);
    near(c.steer, direction * Math.min(i * 0.16, 1));
  }
  for (const expected of [0.6, 0.2, -0.16, -0.32, -0.48, -0.64, -0.8, -0.96, -1]) {
    stick(-direction);
    near(c.steer, direction * expected);
  }
  for (let i = 1; i <= 5; i++) {
    drive(c, { l: true, r: true });
    near(c.steer, -direction * Math.max(0, 1 - i * 0.24));
  }
}

// Tight at low speed, limited by grip at speed, mirrored in reverse and across ±180°.
for (const long of [false, true]) {
  for (const speed of [0.1, -0.1, 0.5, 1.35]) {
    const c = makeCar(speed, long);
    c.yaw = 179.99 * Math.sign(speed);
    c.steer = 1;
    samples = 0;
    drive(c, { r: true });
    // At 1:1 only the bus needs another pair of block probes per row.
    const rows = Math.abs(speed) > 0.4 ? 2 : 1;
    assert.equal(samples, 1 + rows * (long ? 6 : 4));
    assert.ok(c.yaw * speed < 0);
    const yaw = c.yaw + Math.sign(speed) * (360 - 179.99);
    const radius = c.dv / (yaw * Math.PI / 180);
    near(radius, Math.max(long ? 12 : 4.83, c.dv ** 2 / (long ? 0.02 : 0.025)));
  }
}

// If the sweep hits a wall, neither the proposed turn nor its axle heights may leak
// into the car's pose. This includes a wall only found at the half step.
const stopped = makeCar(0.6);
const originalGround = wheel.ground;
wheel.ground = (at) => at.z > 2.3 && at.z < 2.45 ? undefined : at.z > 1.8 ? 1 : 0;
drive(stopped, { l: true });
assert.deepEqual([stopped.hit, stopped.dv, stopped.x, stopped.y, stopped.z, stopped.yaw, stopped.pitch],
  [1, 0, 0, 0, 0, 0, 0]);
wheel.ground = originalGround;

// A 3:1 car moves over four blocks per tick. Its bumper starts at z=6.21 and used
// to skip z=7 on its way to the midpoint. Check several wall and start positions.
wheel.rules = { ...rules, top: 4.05 };
for (let i = 0; i < 20; i++) {
  const c = makeCar(4.05);
  c.kind = kinds.sedan.map((v) => v * 3);
  c.z = i * 0.05;
  const wall = 7 + Math.floor(i / 5);
  wheel.ground = (at) => Math.floor(at.z) === wall ? undefined : 0;
  drive(c, { f: true });
  assert.equal(c.hit, 1);
  near(c.z, i * 0.05);
}
wheel.ground = originalGround;
wheel.rules = rules;

// A narrow post can fall between a wide bumper's centre and corners, even
// though its z-column is sampled. Check both ends, including negative x.
for (const direction of [1, -1]) {
  for (const x of [-2, -1, 0, 1, 2, 3]) {
    const c = makeCar(direction * 0.5);
    c.kind = kinds.sedan.map(v => v * 3);
    c.x = 0.5;
    const z = direction > 0 ? 6 : -7;
    wheel.ground = at => Math.floor(at.x) === x && Math.floor(at.z) === z ? undefined : 0;
    drive(c);
    assert.equal(c.hit, x === 3 ? 0 : 1);
  }
}
// A diagonal pass at the usual scale, centred over a post between corner
// and middle, halfway along the first half-tick.
const diagonal = makeCar(1.35, true);
diagonal.yaw = 45;
const [length, width] = kinds.bus;
diagonal.x = 0.5 + (length + diagonal.dv / 4 + width / 2) * Math.SQRT1_2;
diagonal.z = 0.5 - (length + diagonal.dv / 4 - width / 2) * Math.SQRT1_2;
wheel.ground = at => Math.floor(at.x) === 0 && Math.floor(at.z) === 0 ? undefined : 0;
drive(diagonal, { f: true });
assert.equal(diagonal.hit, 1);
// A faster 3:1 car can pass a diagonal post between two successive rows
// even when neither the lateral nor longitudinal spacing exceeds a block.
const fast = makeCar(1.8);
fast.kind = kinds.sedan.map(v => v * 3);
fast.yaw = 45;
fast.x = 6.464445699308529;
fast.z = -4.2270088322320705;
wheel.rules = { ...rules, top: fast.dv };
drive(fast, { f: true });
assert.equal(fast.hit, 1);
wheel.rules = rules;
wheel.ground = originalGround;

// Pitch can change after the centre has stopped moving. Finish the tilt
// without reindexing at a standstill or sending updates indefinitely.
const slope = makeCar(0);
const sent = [];
let reindexed = 0;
slope.e.teleport = (_, { rotation }) => sent.push(rotation.x);
const settling = new Wheel(dim, { ...cars, reindex() { reindexed++; } }, { rules, kinds });
settling.ground = at => at.z > 0 ? 0.5 : 0;
for (let i = 0; i < 30; i++) settling.driveCar(slope, {}, driver, []);
assert.equal(reindexed, 1);
assert.ok(sent.length > 1 && sent.length < 25);
near(sent.at(-1), -Math.atan2(0.5, 2 * kinds.sedan[2]) * 180 / Math.PI);
settling.ground = () => 0;
for (let i = 0; i < 30; i++) settling.driveCar(slope, {}, driver, []);
near(sent.at(-1), 0);

// Changing cars on the same tick cannot carry the racing tune into traffic.
for (const name of ["formula", "gt"]) {
  const racer = makeCar(0);
  racer.e.typeId = `arnis:car_${name}_red`;
  const road = makeCar(0);
  drive(racer, { f: true });
  drive(road, { f: true });
  near(racer.dv, rules.race.gas);
  near(road.dv, rules.gas);
  for (let i = 1; i < 100; i++) drive(racer, { f: true });
  assert.ok(racer.dv * rules.kmh > 98 && racer.dv * rules.kmh < 101);
  for (let i = 0; i < 300; i++) drive(racer, { f: true });
  near(racer.dv, rules.race.top);
  racer.steer = 1;
  drive(racer, { b: true, r: true });
  near(racer.dv, rules.race.top - rules.race.brake);
  near(racer.yaw, rules.race.car_grip / racer.dv * 180 / Math.PI);
  drive(racer, { hand: true });
  assert.ok(racer.dv < rules.race.top - rules.race.brake - rules.race.hand);
}

// At 3:1 the Formula bumper can travel 6.3 blocks in one tick. Every
// one-block obstacle between its starting and final positions must stop it.
wheel.rules = { ...rules, race: { ...rules.race, top: 6.3 } };
wheel.kinds = { ...kinds, formula: kinds.formula.map(v => v * 3) };
for (let wall = 8; wall <= 13; wall++) {
  const racer = makeCar(6.3);
  racer.e.typeId = "arnis:car_formula_red";
  wheel.ground = (at) => Math.floor(at.z) === wall ? undefined : 0;
  drive(racer, { f: true });
  assert.equal(racer.hit, 1);
  near(racer.z, 0);
}
wheel.ground = originalGround;
wheel.rules = rules;
wheel.kinds = kinds;

// A 1:1 bay model keeps its real bumpers when parked and when driven away,
// while racing and traffic models change size with the map.
for (const size of [0.4, 3]) {
  const other = makeCar(0);
  const traffic = {
    any(at, reach, self, test) {
      if (Math.hypot(at.x, at.z) <= reach) test(other);
    },
  };
  const scaled = {
    ...rules,
    body: rules.body.map((v) => v * size), body_r: rules.body_r * size,
    long_body: rules.long_body.map((v) => v * size), long_body_r: rules.long_body_r * size,
  };
  const w = new Wheel(dim, traffic, { rules: scaled, kinds });
  const hits = (x, z) => w.carAt({ x, z, y: 0 }, car) === other;
  for (const parked of [true, false]) {
    other.parked = parked;
    other.full = true;
    assert.ok(hits(0, 2.6) && hits(0.95, 0));
    assert.ok(!hits(0, 3) && !hits(1.1, 0));
    other.full = false;
    assert.equal(hits(0, 2.6), size > 1);
    assert.equal(hits(1.1, 0), size > 1);
  }
}

// Patrol cars use their own turn rate and grip.
const patrol = { ...makeCar(0.5), police: true };
wheel.police = { wheelRate: 0.12, speeds: { top: 1.35 } };
wheel.driveCar(patrol, {}, undefined, [], 1);
near(patrol.steer, 0.12);
near(patrol.yaw, 0.12 * (0.02 / patrol.dv) * 180 / Math.PI);
