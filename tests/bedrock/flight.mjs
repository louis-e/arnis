// Run with node tests/bedrock/flight.mjs. Use the actual timetable and pilot loop with
// a flat runway at Y 64, one plane and controllable input, terrain and loading.
import assert from "node:assert/strict";
import { importScript } from "./scripts.mjs";

const { Trains } = await importScript("trains.js", {
  ButtonState: { Pressed: 1 }, InputButton: { Jump: "jump" }, GameMode: { Creative: "creative" }, system: { currentTick: 0 },
  world: { getDynamicProperty() {}, setDynamicProperty() {} },
});
const light = {
  takeoff: 16, top: 32, accel: 4, brake: 8, turn: 24,
  fixedGear: true, seat: 2.36, nose: 2.9, tail: 5.4, wing: 5.5,
};
const wide = {
  takeoff: 36, top: 54, accel: 4, brake: 7, turn: 12,
  fixedGear: false, seat: 8.21, nose: 33.5, tail: 31.5, wing: 31.5,
};

function field(frame = light, size = 1) {
  const name = "train_plane_test";
  const props = {};
  const data = {
    bodies: [name],
    routes: [{ p: "0,64000,0,0", loop: false, air: "0,0,1", box: [0, 0, 0, 0] }],
    services: [{ steps: "0", count: 1, route: 0, middle: 0, visible: 0, period: 0,
      trains: [{ phase: 0, cars: [[0, 0, 0]] }] }],
    flight: {
      frames: { ["arnis:" + name]: { ...frame, seat: frame.seat * size, nose: frame.nose * size,
        tail: frame.tail * size, wing: frame.wing * size } },
      bounds: [-5000, -5000, 5000, 5000], size,
    },
  };
  const entities = [];
  const dim = {
    heightRange: { min: -64, max: 320 }, loaded: true, wall: Infinity, wallTop: Infinity,
    getEntities() { return entities.filter(e => e.isValid); },
    isChunkLoaded() { return this.loaded; },
    spawnEntity(typeId, location) {
      const e = {
        id: "p" + entities.length, typeId, location, isValid: true, yaw: 0,
        getRotation() { return { y: this.yaw }; },
        getProperty(key) { return props[key]; },
        setProperty(key, value) { props[key] = value; },
        getDynamicProperty(key) { return this[key]; },
        setDynamicProperty(key, value) { this[key] = value; },
        teleport(at, { rotation }) { this.location = at; this.yaw = rotation.y; },
        remove() { this.isValid = false; },
      };
      entities.push(e);
      return e;
    },
    getBlockFromRay(at, dir, { maxDistance }) {
      if (at.z < this.wall && at.z + dir.z * maxDistance >= this.wall && at.y < this.wallTop) {
        return { block: {} };
      }
      if (dir.y < 0 && at.y + dir.y * maxDistance <= 64) {
        return { block: { y: 63 }, faceLocation: { y: 1 } };
      }
    },
  };
  const glide = {
    pending: new Map(),
    move(e) { this.pending.set(e.id, e); },
  };
  const trains = new Trains(dim, data, glide);
  const keys = { x: 0, y: 0, jump: 0, look: 0 };
  const player = {
    id: "player", isValid: true, inputInfo: { getMovementVector: () => keys, getButtonState: () => keys.jump },
    getDynamicProperty(key) { return this[key]; }, setDynamicProperty(key, value) { this[key] = value; },
    getGameMode() { return "survival"; },
    getRotation: () => ({ x: keys.look }), onScreenDisplay: { setActionBar(t) { this.text = t; } },
    getEffect() { return this.effect; }, addEffect(name) { this.effect = name; },
  };
  const rider = { entity: player, location: { x: 0, y: 65, z: 0 } };
  const tick = (n = 1, players = [rider]) => {
    for (let i = 0; i < n; i++) {
      if (rider.mount) rider.location = rider.mount.location;
      trains.flight.tick(players);
      if (trains.flight.ticks % 2 === 0) trains.step(players);
    }
  };
  tick(2);
  const plane = rider.mount = entities[0];
  return { trains, tick, rider, player, plane, props, keys, glide, dim, entities, pilot: () => trains.flight.taken.get(0) };
}

for (const frame of [light, wide]) {
  const { trains, tick, rider, player, plane, props, keys, glide, dim, entities, pilot } = field(frame);
  tick(10);
  assert.equal(pilot(), undefined);
  assert.match(player.onScreenDisplay.text, /to pilot/);
  assert.ok(glide.pending.has(plane.id));
  keys.y = -1;
  tick(5);
  assert.equal(pilot().speed, 0);
  tick(25);
  assert.equal(pilot().speed, -3);
  assert.ok(plane.location.z < 0);
  assert.equal(glide.pending.size, 0);
  keys.y = 1;
  keys.jump = 1;
  tick(40);
  assert.equal(plane.location.y, 65); // Jump alone never bypasses the takeoff speed.
  tick(250);
  assert.equal(entities.length, 1); // No duplicate spawning, even over many sweeps.
  assert.ok(plane.isValid && plane.location.y > 80);
  assert.equal(props["arnis:gear"], frame.fixedGear);
  assert.equal(props["arnis:pitch"], 150);
  keys.y = keys.jump = 0;
  keys.look = -7;
  keys.x = -1;
  tick(5);
  assert.ok(plane.yaw > 0 && props["arnis:bank"] > 0);
  keys.x = 0;
  tick(15);
  assert.equal(props["arnis:bank"], 0);
  assert.equal(props["arnis:pitch"], 0);
  const level = plane.location.y;
  tick(10);
  assert.equal(plane.location.y, level);
  assert.equal(pilot().speed, frame.top);
  keys.look = 30;
  tick(12);
  assert.ok(plane.location.y < level);
  assert.equal(props["arnis:gear"], true);
  keys.y = -1;
  tick(600);
  assert.equal(plane.location.y, 65);
  assert.ok(props["arnis:pitch"] === 0);
  assert.ok(pilot().ground);
  player.isOnGround = false;
  player.location = { ...plane.location, y: 65 };
  rider.mount = undefined;
  tick(30);
  assert.ok(plane.isValid && pilot().parked);
  assert.equal(player["arnis:plane_rider"], undefined);
  assert.equal(player.effect, undefined);
  rider.mount = plane;
  keys.y = 1;
  tick();
  assert.ok(pilot().speed > 0);
  assert.equal(player["arnis:plane_rider"], plane.id);
  tick(2, []);
  assert.ok(!plane.isValid && !pilot());
  assert.equal(dim.getEntities().length, 0);
  rider.mount = undefined;
  rider.location = { x: 0, y: 65, z: 0 };
  tick(2);
  assert.equal(dim.getEntities().length, 1);
}

// A raised apron on the far side of the step, optionally under a hangar.
// The surface ray must see the higher floor as well as the horizontal probes.
function apron(dim, edge, roof = Infinity) {
  dim.getBlockFromRay = (at, dir, { maxDistance }) => {
    const floor = at.z >= edge ? 65 : 64;
    if (dir.y === -1 && at.y - maxDistance <= floor) {
      return { block: { y: floor - 1 }, faceLocation: { y: 1 } };
    }
    const endY = at.y + dir.y * maxDistance;
    if (at.y < floor || endY < 64 || Math.max(at.y, endY) >= roof) return { block: {} };
    // At the step the higher side is solid up to Y 65, in either direction.
    const t = (edge - at.z) / dir.z;
    if (t >= 0 && t <= maxDistance && at.y + t * dir.y < 65) return { block: {} };
  };
}

for (const size of [0.4, 1]) {
  const { tick, pilot, keys, plane, dim } = field(light, size);
  keys.y = 1;
  tick(20);
  const edge = plane.location.z + 0.002;
  // One block up, just enough room above the pilot. At small scale the
  // seat itself is less than a block high and reaches the lip first.
  apron(dim, edge, 69);
  tick();
  assert.ok(plane.location.z > edge && pilot().ground, "taxi onto the apron");
  assert.equal(plane.location.y, 66);
  assert.ok(pilot().speed > 4, "keep accelerating over the step");
  keys.y = -1;
  tick(80);
  assert.ok(plane.location.z < edge && pilot().ground, "reverse back down");
  assert.equal(plane.location.y, 65);
}

{
  const { tick, pilot, keys, plane, dim } = field();
  keys.y = 1;
  tick(20);
  const z = plane.location.z;
  apron(dim, z + 0.05, 68);
  tick();
  assert.equal(plane.location.z, z, "too little clearance above the pilot");
  assert.equal(pilot().speed, 0);
}

// A two-block obstacle between ticks catches the landing gear, even under a
// widebody's belly at 3:1. One-block pavement changes still pass.
{
  const { tick, pilot, keys, plane, dim } = field(wide, 3);
  keys.y = 1;
  tick(280);
  assert.ok(pilot().ground && pilot().speed === wide.top);
  const z = plane.location.z;
  dim.wall = z + 4;
  dim.wallTop = 66;
  tick();
  assert.equal(plane.location.z, z);
  assert.equal(pilot().speed, 0);
  dim.wallTop = 65;
  tick(30);
  assert.ok(plane.location.z > dim.wall);
}

// The timetable can take a passenger beyond the map on an approach. Taking over
// there can still fly the aircraft back into the area.
{
  const { tick, pilot, keys, plane } = field();
  plane.location = { x: 0, y: 120, z: -5010 };
  keys.y = 1;
  tick(20);
  assert.ok(pilot() && plane.location.z > -5000);
}

// A stall ignores a held climb input and recovers when enough airspeed returns.
{
  const { tick, pilot, keys, player, plane, rider } = field();
  keys.jump = keys.y = 1;
  tick(270);
  keys.y = -1;
  tick(65);
  const y = plane.location.y;
  tick(10);
  assert.ok(pilot().stall && plane.location.y < y);
  keys.y = 1;
  tick(60);
  assert.ok(!pilot().stall && pilot().pitch > 0);
  player.location = plane.location;
  rider.mount = undefined;
  tick();
  assert.ok(!plane.isValid && !pilot());
  assert.equal(player.effect, "slow_falling");
}

// Disconnecting while a passenger retains the parachute even if the player is
// momentarily reported as grounded upon reconnect. Clear it after touchdown.
{
  const { tick, player, rider } = field();
  tick();
  tick(2, []);
  rider.mount = undefined;
  player.isOnGround = true;
  player.location = { x: 0, y: 120, z: 0 };
  tick();
  assert.equal(player.effect, "slow_falling");
  player.location.y = 64;
  tick();
  assert.equal(player["arnis:plane_rider"], undefined);
}

// Even at the largest scale, a one-block wall blocks the fastest jet. Bounding the
// altitude leaves room for the pilot's head. At an edge the pilot can still turn back.
{
  const { tick, pilot, plane, keys, dim, player } = field(wide, 3);
  keys.y = keys.jump = 1;
  tick(400);
  assert.ok(plane.location.y > 280 && plane.location.y + wide.seat * 3 + 1 <= 320);
  keys.jump = 0;
  tick(20);
  const at = plane.location;
  dim.wall = at.z + 4;
  tick(4);
  assert.equal(plane.location.z, at.z);
  assert.match(player.onScreenDisplay.text, /Obstacle/);
  dim.wall = Infinity;
  dim.loaded = false;
  tick(4);
  assert.equal(plane.location.z, at.z);
  dim.loaded = true;
  plane.location = { ...at, z: 4999 };
  keys.x = 1;
  tick(4);
  assert.match(player.onScreenDisplay.text, /Turn back/);
  tick(200);
  assert.ok(pilot().yaw < -90 && plane.location.z < 4999);
}
