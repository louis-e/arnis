// Drives the world's cars and trains. The vehicles step every second tick, as in the Java
// pack, and glide the rest of the way on the tick between. Vehicles a player steers and
// the police chasing them move every tick.
import { GameMode, system, world } from "@minecraft/server";
import { Cars } from "./cars.js";
import { DATA } from "./data.js";
import { Police } from "./police.js";
import { Trains } from "./trains.js";
import { Glide, warn } from "./util.js";
import { Wheel } from "./wheel.js";

let started = false;

function start() {
  if (started) return;
  let dimension;
  try {
    dimension = world.getDimension("overworld");
  } catch {
    // Not loaded yet; the world load event comes next.
    return;
  }
  started = true;
  const glide = new Glide();
  const cars = DATA.cars ? new Cars(dimension, DATA.cars, glide) : undefined;
  const trains = DATA.trains ? new Trains(dimension, DATA.trains, glide) : undefined;
  const drive = DATA.cars?.drive;
  const wheel = cars && drive ? new Wheel(dimension, cars, drive, glide) : undefined;
  const police = wheel && drive.police ? new Police(dimension, cars, wheel, drive.police) : undefined;
  let tick = 0;
  system.runInterval(() => {
    tick++;
    if (tick % 2 === 1) glide.finish();
    let players = [];
    try {
      players = dimension.getPlayers().map((p) => {
        const spectator = p.getGameMode() === GameMode.Spectator;
        // A rider in a car or plane is out of the way of cars. On a horse they are not.
        const mount = p.getComponent("minecraft:riding")?.entityRidingOn;
        const type = mount?.isValid ? mount.typeId : "";
        const riding = type.startsWith("arnis:car_");
        const walks = !spectator && !riding && !trains?.flight?.frames[type];
        return { entity: p, location: p.location, mount, walks, riding, spectator, driving: false };
      });
      // Only release aircraft after a successful rider census.
      trains?.flight?.tick(players);
    } catch (e) {
      // The trains' clock runs on all the same.
      warn("checking riders", e);
    }
    if (wheel && players.length > 0) {
      try {
        wheel.tick(players);
        police?.tick(players);
      } catch (e) {
        warn("driving", e);
      }
    }
    if (tick % 2 === 1) return;
    if (cars && players.length > 0) {
      try {
        cars.step(players);
      } catch (e) {
        warn("cars", e);
      }
    }
    if (trains) {
      try {
        trains.step(players);
      } catch (e) {
        warn("trains", e);
      }
    }
  }, 1);
}

world.afterEvents.worldLoad.subscribe(start);
system.run(start);
