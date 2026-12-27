# A fixed duration would run out at altitude. Keep the effect short and
# renew it once a second until the player reaches ground or boards again.
execute if entity @s[tag=arnis.inplane] run return run tag @s remove arnis.parachute
execute unless block ~ ~-0.7 ~ #arnis:airspace run return run tag @s remove arnis.parachute
execute if score @s arnis.ar matches 1.. run return run scoreboard players remove @s arnis.ar 1
effect give @s minecraft:slow_falling 2 0 true
scoreboard players set @s arnis.ar 19
