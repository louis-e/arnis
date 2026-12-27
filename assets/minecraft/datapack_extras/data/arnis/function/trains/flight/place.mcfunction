# Move model and seats together. Bank only in flight, automatically lowering
# the wheels and levelling the wings again for landing.
scoreboard players set #gear arnis.train 1
$execute if score #ground arnis.train matches 0 if score @s arnis.ap matches ..29 if block ~ ~-$(clearance) ~ #arnis:airspace run scoreboard players set #gear arnis.train 0
execute if score #gear arnis.train matches 0 unless score @s arnis.tg matches 0 run function arnis:trains/air_gear0 with storage arnis:trains c
execute if score #gear arnis.train matches 1 unless score @s arnis.tg matches 1 run function arnis:trains/air_gear1 with storage arnis:trains c
scoreboard players set #roll arnis.train 5
execute if score #gear arnis.train matches 0 run scoreboard players operation #roll arnis.train += @s arnis.ab
execute unless score @s arnis.tw = #roll arnis.train run function arnis:trains/flight/bank
execute positioned ^ ^1 ^ run tp @s ~ ~ ~ ~ ~
$function arnis:trains/door/$(d) with storage arnis:trains c
