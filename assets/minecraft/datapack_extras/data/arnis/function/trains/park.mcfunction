# Keep the otherwise idle plane and seats out of the regular timetable sweep.
scoreboard players operation @s arnis.te = #now arnis.train
$scoreboard players operation @e[tag=arnis.ts$(c),distance=..100] arnis.te = #now arnis.train
scoreboard players set @s arnis.av 0
scoreboard players set @s arnis.ab 0
scoreboard players set @s arnis.ap 0
scoreboard players set @s arnis.ar 0
