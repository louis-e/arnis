# Back from the next bumper position to the marker. A wall can already be
# inside the nose after a turn. Allow a normal road step and slab ramps.
execute unless loaded ~ ~ ~ run return run scoreboard players set #c arnis.car 0
execute if block ~ ~ ~ #arnis:car_wall run return run scoreboard players set #c arnis.car 0
execute unless block ~ ~1.1 ~ #arnis:car_pass unless block ~ ~1.1 ~ #minecraft:slabs[type=bottom] run return run scoreboard players set #c arnis.car 0
scoreboard players remove #scan arnis.car 800
execute if score #scan arnis.car matches 1.. unless entity @s[distance=..0.8] positioned ^ ^ ^-0.8 run function arnis:cars/sweep
