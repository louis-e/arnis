scoreboard players add #now arnis.ride 1
scoreboard players add #sweep arnis.ride 1
execute if score #sweep arnis.ride matches 20.. run function arnis:rides/sweep
execute as @a[tag=arnis.ride_passenger] at @s run function arnis:rides/rider
execute as @a[tag=arnis.ride_fall] at @s run function arnis:rides/fall
