# A seat other than the first is passenger-only. Leave the schedule alone until
# the pilot actually uses the controls.
execute on passengers run tag @s add arnis.inplane
execute if entity @s[tag=arnis.td0] on passengers unless entity @s[tag=arnis.air_rider] run title @s actionbar {"text":"W/S speed  •  A/D turn  •  Look up or down  •  Space climb  •  Shift exit","color":"aqua"}
execute unless entity @s[tag=arnis.td0] on passengers unless entity @s[tag=arnis.air_rider] run title @s actionbar {"text":"Passenger  •  Click the front seat to fly","color":"gray"}
execute on passengers run tag @s add arnis.air_rider
execute unless entity @s[tag=arnis.td0] run return 0
execute store result storage arnis:flight a.c int 1 run scoreboard players get @s arnis.tw
execute on passengers if entity @s[type=player,gamemode=!spectator] run function arnis:trains/flight/pilot
