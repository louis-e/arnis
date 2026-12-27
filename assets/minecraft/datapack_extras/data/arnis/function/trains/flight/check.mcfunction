execute store result score #hit arnis.train run function arnis:trains/flight/clear with storage arnis:trains c
execute if score #hit arnis.train matches 1.. run return 0
scoreboard players remove #steps arnis.train 1
$execute if score #steps arnis.train matches 1.. positioned ^ ^ ^$(step) run return run function arnis:trains/flight/step
function arnis:trains/flight/place with storage arnis:trains c
