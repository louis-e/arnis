// Drives the world's cars and trains. The vehicles step every second tick, as in the Java
// pack, and glide the rest of the way on the tick between. Cars a player drives, and the
// police chasing them, move every tick.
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
        // Someone in one of the cars is not in the way of cars; on a horse or in a boat they
        // are. The driving says who drives.
        const riding = !!p.getComponent("minecraft:riding")?.entityRidingOn?.typeId?.startsWith("arnis:car_");
        return { entity: p, location: p.location, walks: !spectator && !riding, riding, spectator, driving: false };
      });
    } catch (e) {
      // The trains' clock runs on all the same.
      warn("finding players", e);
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
