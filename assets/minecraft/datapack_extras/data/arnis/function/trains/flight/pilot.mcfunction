execute store success score #forward arnis.train if predicate arnis:wheel/forward
execute store success score #back arnis.train if predicate arnis:wheel/backward
execute store success score #climb arnis.train if predicate arnis:wheel/jump
execute unless entity @s[tag=arnis.pilot] if score #forward arnis.train matches 0 if score #back arnis.train matches 0 if score #climb arnis.train matches 0 run return 0
tag @s add arnis.pilot
execute store success score #left arnis.train if predicate arnis:wheel/left
execute store success score #right arnis.train if predicate arnis:wheel/right
# An eight degree level band leaves room to look around without drifting.
execute store result score #pitch arnis.train run data get entity @s Rotation[1] 10
execute if score #pitch arnis.train matches -80..80 run scoreboard players set #pitch arnis.train 0
execute if score #pitch arnis.train matches 81.. run scoreboard players remove #pitch arnis.train 80
execute if score #pitch arnis.train matches ..-81 run scoreboard players add #pitch arnis.train 80
execute if score #pitch arnis.train matches 201.. run scoreboard players set #pitch arnis.train 200
execute if score #pitch arnis.train matches ..-201 run scoreboard players set #pitch arnis.train -200
execute if score #climb arnis.train matches 1 run scoreboard players set #pitch arnis.train -150
scoreboard players set #status arnis.train 0
function arnis:trains/flight/find with storage arnis:flight a
execute if score #status arnis.train matches 7 run tag @s remove arnis.pilot
function arnis:trains/flight/hud
