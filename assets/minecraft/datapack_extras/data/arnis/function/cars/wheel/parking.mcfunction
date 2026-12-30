# Only a bay within reach needs a hitbox. Remove it when everyone walks away.
execute as @e[type=interaction,tag=arnis.bay] at @s unless entity @a[distance=..12] run kill @s
execute as @a[gamemode=!spectator] at @s as @e[type=item_display,tag=arnis.parked,distance=..9] at @s unless entity @e[type=interaction,tag=arnis.bay,distance=..0.02] run function arnis:cars/wheel/near
