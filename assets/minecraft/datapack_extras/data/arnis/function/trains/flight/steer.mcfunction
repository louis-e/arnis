# Move the stick one notch a tick toward the requested turn, centring on
# release. Limit the turn as the taxi slows. Reverse steers the other way.
scoreboard players operation #stick arnis.train = #right arnis.train
scoreboard players operation #stick arnis.train -= #left arnis.train
execute if score #stick arnis.train matches 1 run scoreboard players set #stick arnis.train 5
execute if score #stick arnis.train matches -1 run scoreboard players set #stick arnis.train -5
execute if score @s arnis.ab < #stick arnis.train run scoreboard players add @s arnis.ab 1
execute if score @s arnis.ab > #stick arnis.train run scoreboard players remove @s arnis.ab 1
$scoreboard players set #yaw arnis.train $(turn)
scoreboard players operation #yaw arnis.train *= @s arnis.ab
execute if score @s arnis.av matches ..299 run scoreboard players operation #yaw arnis.train *= @s arnis.av
execute if score @s arnis.av matches ..299 run scoreboard players operation #yaw arnis.train /= #300 arnis.train

# Ease into pitch changes at up to two degrees per tick.
scoreboard players operation #pitch arnis.train -= @s arnis.ap
execute if score #pitch arnis.train matches ..-21 run scoreboard players set #pitch arnis.train -20
execute if score #pitch arnis.train matches 21.. run scoreboard players set #pitch arnis.train 20
scoreboard players operation @s arnis.ap += #pitch arnis.train
