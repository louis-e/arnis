# Sample both wings, the cockpit and the direction of travel. Always leave
# a blocked plane a way to back out. Never put the rider in an unloaded chunk.
$execute positioned ^ ^$(eye) ^$(seat) unless predicate arnis:flight/inside run return 2
$execute positioned ^ ^$(eye) ^$(seat) unless loaded ~ ~ ~ run return 3
$execute positioned ^ ^$(eye) ^$(seat) unless block ~ ~ ~ #arnis:airspace run return 1
$execute positioned ^ ^$(foot) ^$(seat) unless block ~ ~ ~ #arnis:airspace run return 1
$execute if score @s arnis.av matches ..-1 positioned ^ ^$(eye) ^$(tail) unless block ~ ~ ~ #arnis:airspace run return 1
$execute if score @s arnis.av matches 0.. positioned ^$(wing) ^$(eye) ^ unless block ~ ~ ~ #arnis:airspace run return 1
$execute if score @s arnis.av matches 0.. positioned ^-$(wing) ^$(eye) ^ unless block ~ ~ ~ #arnis:airspace run return 1
return 0
