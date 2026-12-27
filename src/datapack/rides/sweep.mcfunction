# A returned chunk may contain an old copy, or only part of a moving assembly.
# Give each entity a full interval to be reclaimed by its path before retiring it.
scoreboard players set #sweep arnis.ride 0
scoreboard players operation #fresh arnis.ride = #now arnis.ride
scoreboard players remove #fresh arnis.ride 21
execute as @e[tag=arnis.ride] unless score @s arnis.rh >= #fresh arnis.ride run kill @s
# Show the control once, when a seat first comes within reach.
execute as @a[tag=!arnis.ride_hint,tag=!arnis.ride_passenger,gamemode=!spectator] at @s if entity @e[type=interaction,tag=arnis.ride,distance=..3.5,limit=1] run function arnis:rides/hint
