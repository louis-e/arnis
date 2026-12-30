# Stop at the next waypoint. Projecting its pitch past a crest or the end of
# a descent would mistake the intact road for a wall, especially for buses.
$execute if entity @s[x=$(x),y=$(y),z=$(z),distance=..$(probe)] facing $(x) $(y) $(z) positioned $(x) $(y) $(z) run return run function arnis:cars/sweep
$execute facing $(x) $(y) $(z) positioned ^ ^ ^$(probe) run function arnis:cars/sweep
