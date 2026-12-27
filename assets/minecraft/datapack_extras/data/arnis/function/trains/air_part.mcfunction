tp @s ~ ~ ~ ~ ~
scoreboard players operation @s arnis.te = #now arnis.train
scoreboard players add #found arnis.train 1
# Keep the last step along the timetable for a smooth handover. On the body
# (never a seat or a box) tw and tseat are free until a pilot takes over.
execute if score @s arnis.tseat matches 0.. run scoreboard players operation @s arnis.tw = #sk arnis.train
execute if score @s arnis.tseat matches 0.. run scoreboard players operation @s arnis.tw -= @s arnis.tseat
scoreboard players operation @s arnis.tseat = #sk arnis.train
# Wheels up or down, when the point says otherwise than the model shows.
$execute unless score @s arnis.tg matches $(g) run function arnis:trains/air_gear$(g) with storage arnis:trains c
