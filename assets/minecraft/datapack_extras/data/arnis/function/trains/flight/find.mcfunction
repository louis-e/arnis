# Put this flight's description in the same slot that the gear and door
# functions use on a scheduled flight. Return to the main wheels from the
# display's origin one block above them along its own up.
$data modify storage arnis:trains c set from storage arnis:flight p$(c)
$execute as @e[type=item_display,tag=arnis.tc$(c),distance=..100,sort=nearest,limit=1] at @s positioned ^ ^-1 ^ run function arnis:trains/flight/fly with storage arnis:trains c
