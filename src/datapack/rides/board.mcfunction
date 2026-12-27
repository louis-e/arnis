advancement revoke @s only arnis:rides/board
execute at @s as @e[type=interaction,tag=arnis.ride,distance=..16] if data entity @s interaction run function arnis:rides/click
