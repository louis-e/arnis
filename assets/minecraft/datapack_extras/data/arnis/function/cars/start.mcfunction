# A facade or a retaining wall can overhang the lane after traffic is planned.
# Claim the car's own parts before discarding an obstructed starting position.
function arnis:cars/claim
execute if block ~ ~ ~ #arnis:car_wall run return run function arnis:cars/despawn
execute unless block ~ ~1.1 ~ #arnis:car_pass unless block ~ ~1.1 ~ #minecraft:slabs[type=bottom] run return run function arnis:cars/despawn
execute if score @s arnis.car matches 1.. run function arnis:cars/step
