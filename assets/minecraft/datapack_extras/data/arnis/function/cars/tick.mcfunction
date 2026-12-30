# A spectator rides the camera of what they clicked, here a car's box: before the cars
# move, so they are still where the box is.
execute as @a[gamemode=spectator] at @s if entity @e[type=interaction,tag=arnis.car.part,distance=..0.1] run function arnis:cars/watch
# Cars someone drives go every tick, the rest every other.
function arnis:cars/wheel/tick
execute if score #wheel_t arnis matches 0 run function arnis:cars/wheel/parking
execute if score #wheel_t arnis matches 5 run function arnis:cars/wheel/parking
execute if score #wheel_t arnis matches 10 run function arnis:cars/wheel/parking
execute if score #wheel_t arnis matches 15 run function arnis:cars/wheel/parking
scoreboard players add #car_t arnis 1
execute if score #car_t arnis matches 2.. run function arnis:cars/drive
