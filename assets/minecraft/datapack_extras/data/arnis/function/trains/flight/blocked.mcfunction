# Keep the last clear position. Stop on the ground, or hold in flight with
# steering still live. Check the cockpit's entire new pose before turning.
scoreboard players operation #ground arnis.train = #was_ground arnis.train
execute if score #ground arnis.train matches 1 run scoreboard players set @s arnis.av 0
scoreboard players set #clear arnis.train 1
$execute if score #ground arnis.train matches 0 rotated ~$(yaw) $(pitch) store result score #clear arnis.train run function arnis:trains/flight/clear with storage arnis:trains c
$execute if score #clear arnis.train matches 0 rotated ~$(yaw) $(pitch) run function arnis:trains/flight/place with storage arnis:trains c
execute unless score #clear arnis.train matches 0 run function arnis:trains/flight/place with storage arnis:trains c
scoreboard players set #status arnis.train 5
execute if score #hit arnis.train matches 2 run scoreboard players set #status arnis.train 6
execute if score #hit arnis.train matches 3 run scoreboard players set #status arnis.train 8
