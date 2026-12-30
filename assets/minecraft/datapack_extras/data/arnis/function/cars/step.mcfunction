execute unless score @s arnis.car matches 1.. run return run function arnis:cars/start
scoreboard players operation #id arnis.car = @s arnis.car
# One block read on an intact lane. A missing surface may still be a step or a
# narrow hole between the wheels. Only detach after both axles lose the road.
execute if block ~ ~-0.1 ~ #arnis:car_pass if block ~ ~-1.1 ~ #arnis:car_pass if block ~ ~-2.1 ~ #arnis:car_pass unless entity @s[tag=arnis.car.fallen] run function arnis:cars/look/support
execute if entity @s[tag=arnis.car.fallen] run return run function arnis:cars/fall
scoreboard players set #red arnis.car 0
# The speed to aim for: the lane's at this driver's pace, held to the bend or junction ahead.
execute store result score #v arnis.car run data get entity @s data.v
scoreboard players operation #t arnis.car = #v arnis.car
scoreboard players operation #q50 arnis.car = #v arnis.car
scoreboard players operation #q50 arnis.car /= #2 arnis
scoreboard players operation #q25 arnis.car = #v arnis.car
scoreboard players operation #q25 arnis.car /= #4 arnis
execute if data entity @s data.m run function arnis:cars/cap
execute if data entity @s data.g run function arnis:cars/light
execute store result score #w arnis.car run data get entity @s data.w
scoreboard players operation #was_w arnis.car = #w arnis.car
scoreboard players set #ahead arnis.car 0
scoreboard players set #jam arnis.car 0
function arnis:cars/look
execute if score #ahead arnis.car matches 2 run scoreboard players operation #t arnis.car < #q25 arnis.car
execute if score #ahead arnis.car matches 1 run scoreboard players operation #t arnis.car < #q50 arnis.car
# Crossing a junction, a car close ahead is a conflict to give way to for a while; on a
# lane it is a queue to wait in, and so is one waiting at a red line past the junction.
execute if score #ahead arnis.car matches 3 unless data entity @s data.j run scoreboard players set #t arnis.car 0
execute if score #ahead arnis.car matches 3 if data entity @s data.j run function arnis:cars/conflict
function arnis:cars/clear
execute if entity @s[tag=arnis.car.gate] if score #t arnis.car matches 1.. run function arnis:cars/gate
# Gentle on the throttle, firm on the brake.
execute store result score #c arnis.car run data get entity @s data.c
scoreboard players operation #was arnis.car = #c arnis.car
scoreboard players operation #c arnis.car += #accel arnis
scoreboard players operation #c arnis.car < #t arnis.car
execute if score #c arnis.car matches 1.. run function arnis:cars/look/road
# A cruising car usually changes none of these. Skip reloading the marker's
# NBT for unchanged speed, give-way and queue counters.
execute unless score #c arnis.car = #was arnis.car store result entity @s data.c int 1 run scoreboard players get #c arnis.car
execute unless score #w arnis.car = #was_w arnis.car store result entity @s data.w int 1 run scoreboard players get #w arnis.car
# Off across the junction: the room past it was checked.
execute if score #c arnis.car matches 1.. run tag @s remove arnis.car.gate
# Standing for a minute with no red light to blame is stuck: it leaves and another car comes.
execute store result score #q arnis.car run data get entity @s data.q
scoreboard players operation #was_q arnis.car = #q arnis.car
execute if score #c arnis.car matches 1.. run scoreboard players set #q arnis.car 0
execute if score #c arnis.car matches ..0 unless score #red arnis.car matches 1 run scoreboard players add #q arnis.car 1
execute if score #q arnis.car matches 600.. run return run function arnis:cars/despawn
execute unless score #q arnis.car = #was_q arnis.car store result entity @s data.q int 1 run scoreboard players get #q arnis.car
function arnis:cars/brake_lights
execute if score #red arnis.car matches 1 if score #c arnis.car matches ..0 run tag @s add arnis.car.held
execute unless score #red arnis.car matches 1 run tag @s remove arnis.car.held
execute if score #c arnis.car matches 1.. run tag @s remove arnis.car.held
# Walkers at a kerb wait only for cars that are moving.
execute if score #c arnis.car matches ..0 run tag @s add arnis.car.still
execute if score #c arnis.car matches 1.. run tag @s remove arnis.car.still
execute if score #c arnis.car matches ..0 if entity @s[tag=arnis.car.ridden] run function arnis:cars/seat_check
execute if score #c arnis.car matches ..0 run return 0
execute store result entity @s data.d double 0.001 run scoreboard players get #c arnis.car
# The seat is moved on its own after, from where the car stands then.
execute as @e[tag=arnis.car.part,tag=!arnis.car.seat,distance=..1.1] if score @s arnis.car = #id arnis.car run tag @s add arnis.car.go
function arnis:cars/move with entity @s data
function arnis:cars/carry
