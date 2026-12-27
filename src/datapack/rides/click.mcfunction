# An interaction's target is the player who right-clicked this box. The player
# nearest the box need not be that player, especially in a crowded station.
execute store result storage arnis:ride click.id int 1 run scoreboard players get @s arnis.ride
execute at @s on target if entity @s[type=player,gamemode=!spectator,distance=..16] run function arnis:rides/mount with storage arnis:ride click
data remove entity @s interaction
