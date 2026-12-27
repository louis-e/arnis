# A dismount high over a valley can take much longer than a wheel's. Renew
# the short effect only while airborne, without clearing any other effects.
execute unless block ~ ~-0.7 ~ #minecraft:replaceable run return run tag @s remove arnis.ride_fall
execute if score @s arnis.rh matches 1.. run return run scoreboard players remove @s arnis.rh 1
effect give @s minecraft:slow_falling 2 0 true
scoreboard players set @s arnis.rh 19
