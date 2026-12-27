# Look up seats through their riders. No aircraft scans, including at a busy airport.
tag @a[tag=arnis.inplane] remove arnis.inplane
execute as @a[gamemode=!spectator] at @s on vehicle if entity @s[type=block_display,tag=arnis.cabin] run function arnis:trains/flight/seat
execute as @a[tag=arnis.air_rider,tag=!arnis.inplane] at @s run function arnis:trains/flight/leave
execute as @a[tag=arnis.parachute] at @s run function arnis:trains/flight/parachute
