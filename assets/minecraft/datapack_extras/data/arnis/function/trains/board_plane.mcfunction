# The exact seat the player clicked, including on small planes with overlapping boxes.
$execute at @s run ride @p[tag=arnis.boarding] mount @e[type=block_display,tag=arnis.ts$(c),tag=arnis.td$(seat),distance=..32,sort=nearest,limit=1]
