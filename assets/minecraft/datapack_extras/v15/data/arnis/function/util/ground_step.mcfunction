execute at @s if block ~ ~ ~ #minecraft:replaceable if block ~ ~1 ~ #minecraft:replaceable unless block ~ ~-1 ~ #minecraft:replaceable run scoreboard players set #ok arnis 1
# 1.20.1 cannot return with a command: a spot found ends the walk here.
execute if score #ok arnis matches 1 run return 0
scoreboard players remove #steps arnis 1
execute if score #steps arnis matches 1.. at @s run tp @s ~ ~-1 ~
execute if score #steps arnis matches 1.. run function arnis:util/ground_step
