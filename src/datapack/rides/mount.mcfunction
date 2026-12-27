# The box and invisible seat have exactly the same origin. Never grab a
# neighbouring chair if this one is occupied or not present.
$execute as @e[type=block_display,tag=arnis.ri$(id),distance=..0.1,limit=1] on passengers run return 0
$execute store success score #mounted arnis.ride run ride @s mount @e[type=block_display,tag=arnis.ri$(id),distance=..0.1,limit=1]
execute unless score #mounted arnis.ride matches 1 run return 0
tag @s add arnis.ride_passenger
tag @s add arnis.ride_hint
tag @s remove arnis.ride_fall
title @s actionbar {"translate":"mount.onboard","with":[{"keybind":"key.sneak"}],"color":"gray"}
