scoreboard players operation @s arnis.tw = #roll arnis.train
execute store result storage arnis:trains c.roll int 1 run scoreboard players get #roll arnis.train
function arnis:trains/flight/roll with storage arnis:trains c
