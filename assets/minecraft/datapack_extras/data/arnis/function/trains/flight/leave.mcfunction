# Bail out safely, including passengers if a pilot quit in flight. Leave riders'
# other effects alone and avoid a parachute on the apron.
tag @s remove arnis.air_rider
tag @s remove arnis.pilot
title @s actionbar ""
execute if entity @s[gamemode=!creative,gamemode=!spectator] if block ~ ~-1 ~ #arnis:airspace if block ~ ~-2 ~ #arnis:airspace if block ~ ~-3 ~ #arnis:airspace run tag @s add arnis.parachute
scoreboard players reset @s arnis.ar
