tag @s add arnis.piloted
# A thousandth of a block in two ticks is one cm/s at 1:1. Ignore the jump
# to another leg of a timetable, which can never be a normal step (<8 blocks).
scoreboard players set @s arnis.av 0
execute if score @s arnis.tw matches 1..7999 run scoreboard players operation @s arnis.av = @s arnis.tw
scoreboard players operation @s arnis.av *= #k1000 arnis.train
$scoreboard players set #scale arnis.train $(scale)
scoreboard players operation @s arnis.av /= #scale arnis.train
scoreboard players reset @s arnis.tw
scoreboard players set @s arnis.ab 0
scoreboard players set @s arnis.ap 0
scoreboard players set @s arnis.ar 0
$execute if score #ground arnis.train matches 0 unless score @s arnis.av matches $(takeoff).. run scoreboard players set @s arnis.av $(takeoff)
execute if score #ground arnis.train matches 0 store result score @s arnis.ap run data get entity @s Rotation[1] 10
data merge entity @s {teleport_duration:1,interpolation_duration:2}
$execute as @e[type=block_display,tag=arnis.ts$(c),distance=..100] run data merge entity @s {teleport_duration:1}
