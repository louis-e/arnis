execute on vehicle if entity @s[type=block_display,tag=arnis.ride] run return 0
tag @s remove arnis.ride_passenger
title @s actionbar ""
execute on vehicle run return 0
execute if entity @s[gamemode=!creative,gamemode=!spectator] if block ~ ~-1 ~ #minecraft:replaceable if block ~ ~-2 ~ #minecraft:replaceable if block ~ ~-3 ~ #minecraft:replaceable run tag @s add arnis.ride_fall
scoreboard players reset @s arnis.rh
