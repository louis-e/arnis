# W accelerates. Release for steady speed. Hold S at rest to reverse, with
# a short pause at zero so braking to a stop is forgiving.
execute if score #back arnis.train matches 0 run scoreboard players set @s arnis.ar 0
$execute if score #back arnis.train matches 0 if score #forward arnis.train matches 1 run scoreboard players add @s arnis.av $(gas)
$execute if score #back arnis.train matches 1 if score @s arnis.av matches 1.. run scoreboard players remove @s arnis.av $(brake)
execute if score #back arnis.train matches 1 if score @s arnis.av matches ..0 run scoreboard players add @s arnis.ar 1
execute if score @s arnis.av matches ..0 if score @s arnis.ar matches ..8 run scoreboard players set @s arnis.av 0
execute if score @s arnis.ar matches 9.. run scoreboard players remove @s arnis.av 15
execute if score @s arnis.av matches ..-300 run scoreboard players set @s arnis.av -300
$execute if score @s arnis.av matches $(max).. run scoreboard players set @s arnis.av $(max)

# In the air the nose drops below stall speed, even at full back stick.
# Keep gliding until the pilot recovers airspeed or touches down.
scoreboard players set #status arnis.train 1
$execute if score @s arnis.av matches $(takeoff).. run scoreboard players set #status arnis.train 2
execute if score #ground arnis.train matches 1 if score #status arnis.train matches 1 run scoreboard players set #pitch arnis.train 0
execute if score #ground arnis.train matches 1 if score #pitch arnis.train matches 1.. run scoreboard players set #pitch arnis.train 0
execute if score #ground arnis.train matches 1 run return 0
scoreboard players set #status arnis.train 3
$execute unless score @s arnis.av matches $(stall).. run scoreboard players set #status arnis.train 4
$execute unless score @s arnis.av matches $(glide).. run scoreboard players set @s arnis.av $(glide)
execute if score #status arnis.train matches 4 run scoreboard players set #pitch arnis.train 120
# Ease the approach near the ground, keeping the nose clear ahead of the wheels.
$execute if score #pitch arnis.train matches 66.. unless block ~ ~-$(flare) ~ #arnis:airspace run scoreboard players set #pitch arnis.train 65
