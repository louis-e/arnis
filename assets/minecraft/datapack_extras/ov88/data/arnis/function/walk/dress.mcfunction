# The same nine faces occur in both arm widths. Step to a different face each
# time, so two people walking together never have the same one.
execute store result score #offset arnis.walk run random value 1..8
scoreboard players operation #skin arnis.walk += #offset arnis.walk
scoreboard players operation #skin arnis.walk %= #faces arnis.walk
execute store result score #r arnis.walk run random value 0..1
execute if score #r arnis.walk matches 1 run scoreboard players operation #skin arnis.walk += #faces arnis.walk
execute store result storage arnis:walk spawn.l int 1 run scoreboard players get #skin arnis.walk
function arnis:walk/look with storage arnis:walk spawn
# Each piece by its own chance: a top, trousers, shoes, a cap, a bag in hand.
data modify storage arnis:walk spawn.eq set value {}
execute store result score #r arnis.walk run random value 0..99
execute if score #r arnis.walk matches ..54 run function arnis:walk/wear {slot:"chest",item:"leather_chestplate",list:"tops"}
execute store result score #r arnis.walk run random value 0..99
execute if score #r arnis.walk matches ..64 run function arnis:walk/wear {slot:"legs",item:"leather_leggings",list:"bottoms"}
execute store result score #r arnis.walk run random value 0..99
execute if score #r arnis.walk matches ..44 run function arnis:walk/wear {slot:"feet",item:"leather_boots",list:"shoes"}
execute store result score #r arnis.walk run random value 0..99
execute if score #r arnis.walk matches ..9 run function arnis:walk/wear {slot:"head",item:"leather_helmet",list:"caps"}
execute store result score #r arnis.walk run random value 0..99
execute if score #r arnis.walk matches ..14 run function arnis:walk/carry
