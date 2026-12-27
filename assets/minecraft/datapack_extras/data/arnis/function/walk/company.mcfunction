# A step behind on the same way, at the same pace and with the same chances, so the two
# keep together through every turn and stop.
execute store result storage arnis:walk spawn.h int 1 run random value 0..7
execute if score #company arnis.walk matches 2 store result storage arnis:walk spawn.h int 1 run random value 8..9
function arnis:walk/dress with storage arnis:walk spawn
function arnis:walk/body with storage arnis:walk spawn
execute as @e[tag=arnis.walk_new,distance=..0.1,limit=1] at @s run function arnis:walk/along
scoreboard players add #near arnis.walk 1
