# As the unlit display, before it is replaced by the driveable model.
function arnis:cars/wheel/lookup
execute unless data storage arnis:cars spawn.kind run return 0
function arnis:cars/respawn_colour with storage arnis:cars spawn
data modify storage arnis:cars spawn.kind set from storage arnis:cars spawn.body
data modify storage arnis:cars spawn.x set from entity @s Pos[0]
data modify storage arnis:cars spawn.y set from entity @s Pos[1]
data modify storage arnis:cars spawn.z set from entity @s Pos[2]
function arnis:cars/respawn_body with storage arnis:cars spawn
execute unless entity @e[type=interaction,tag=arnis.car.part,distance=..0.02] run return 0
summon marker ~ ~ ~ {Tags:["arnis.car","arnis.car.home","arnis.car.parked","arnis.car.still"],data:{c:0,q:0,b:0b}}
execute as @e[type=marker,tag=arnis.car.home,distance=..0.02,limit=1,sort=nearest] run function arnis:cars/claim
# Keep the stall's heading, including the small offset within the bay.
execute as @e[tag=arnis.car.part,distance=..1.02] if score @s arnis.car = #next arnis.car run data modify entity @s Rotation set from entity @e[type=item_display,tag=arnis.parked,distance=..0.02,limit=1,sort=nearest] Rotation
execute as @e[type=marker,tag=arnis.car.home,distance=..0.02] if score @s arnis.car = #next arnis.car run tp @s ~ ~ ~ ~ ~
execute if entity @s[tag=arnis.car.full] run tag @e[type=marker,tag=arnis.car.home,distance=..0.02] add arnis.car.full
execute if data storage arnis:cars spawn{race:1b} run tag @e[type=marker,tag=arnis.car.home,distance=..0.02] add arnis.car.race
execute as @e[type=interaction,tag=arnis.car.part,distance=..0.02] if score @s arnis.car = #next arnis.car run function arnis:cars/board_car
kill @s
