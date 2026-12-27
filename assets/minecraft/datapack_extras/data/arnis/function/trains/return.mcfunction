# A plane left on the ground stays available to reboard while someone is there.
$execute as @e[type=item_display,tag=arnis.tc$(c),tag=arnis.piloted] at @s if entity @a[distance=..96] positioned ^ ^-1 ^ unless block ~ ~-0.12 ~ #arnis:airspace run return run function arnis:trains/park {c:$(c)}
# Drop the abandoned copy before redrawing it on its scheduled route. Parts that
# unloaded with the pilot are removed by the ordinary train sweep on chunk load.
$scoreboard players reset #f$(c) arnis.train
$kill @e[tag=arnis.ts$(c)]
$kill @e[type=item_display,tag=arnis.tc$(c)]
