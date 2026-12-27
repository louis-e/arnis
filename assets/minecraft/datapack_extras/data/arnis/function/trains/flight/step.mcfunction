execute unless predicate arnis:flight/inside run return run scoreboard players set #hit arnis.train 2
execute unless loaded ~ ~ ~ run return run scoreboard players set #hit arnis.train 3
execute unless block ~ ~1 ~ #arnis:airspace run return run scoreboard players set #hit arnis.train 1
# Settle on the top face on touchdown or when the runway steps up or down.
# Do not snap an aircraft that has just begun to rotate back onto the runway.
execute unless block ~ ~ ~ #arnis:airspace run return run execute align y positioned ~ ~1 ~ rotated ~ 0 run function arnis:trains/flight/touch
execute if score @s arnis.ap matches 0.. unless block ~ ~-0.12 ~ #arnis:airspace run return run execute align y rotated ~ 0 run function arnis:trains/flight/touch
execute if score @s arnis.ap matches 0 if score #ground arnis.train matches 1 unless block ~ ~-1.12 ~ #arnis:airspace run return run execute align y positioned ~ ~-1 ~ rotated ~ 0 run function arnis:trains/flight/touch
function arnis:trains/flight/check with storage arnis:trains c
