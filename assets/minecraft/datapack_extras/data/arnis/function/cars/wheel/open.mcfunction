# Only the player who clicked this box may enter. A second player nearby
# cannot take over a previous click. The car stays still until W or S.
execute on target if entity @s[tag=arnis.boarding] as @e[type=item_display,tag=arnis.parked,distance=..0.02,limit=1,sort=nearest] at @s run function arnis:cars/wheel/unpark
kill @s
