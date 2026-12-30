# Once below a destroyed road, never steer back up to a waypoint in mid-air.
# Players can still take the wheel. The usual one-minute stuck timeout clears wrecks.
execute store result score #q arnis.car run data get entity @s data.q
scoreboard players add #q arnis.car 1
execute if score #q arnis.car matches 600.. run return run function arnis:cars/despawn
execute store result entity @s data.q int 1 run scoreboard players get #q arnis.car
execute if entity @s[tag=arnis.car.ridden] run function arnis:cars/seat_check
execute unless block ~ ~-0.01 ~ #arnis:car_pass run return 0
execute as @e[tag=arnis.car.part,tag=!arnis.car.seat,distance=..1.1] if score @s arnis.car = #id arnis.car run tag @s add arnis.car.go
# Accelerate to two blocks per step. Check each half block so thin floors catch the car.
function arnis:cars/down
execute if score #q arnis.car matches 2.. at @s run function arnis:cars/down
execute if score #q arnis.car matches 4.. at @s run function arnis:cars/down
execute if score #q arnis.car matches 6.. at @s run function arnis:cars/down
function arnis:cars/carry
