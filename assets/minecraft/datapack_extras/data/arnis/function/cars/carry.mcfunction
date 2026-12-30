# Still where the move began, so only this car's parts are searched, not every one. The
# model stands a block up, lit by the air rather than the road it cuts into on a slope.
tp @e[tag=arnis.car.go,distance=..1.1] @s
execute at @s run tp @e[tag=arnis.car.go,tag=arnis.car.lift,distance=..0.1] ~ ~1 ~
execute at @s run tag @e[tag=arnis.car.go,distance=..1.1] remove arnis.car.go
execute if entity @s[tag=arnis.car.ridden] at @s run function arnis:cars/seat_move with entity @s data
