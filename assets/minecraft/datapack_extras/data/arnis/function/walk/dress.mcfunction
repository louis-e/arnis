# Villagers show their trade and region. Only mannequins need skins and clothing.
$data modify storage arnis:walk spawn.size set from storage arnis:walk sizes[$(h)]
function arnis:walk/pick {list:"types"}
data modify storage arnis:walk spawn.vt set from storage arnis:walk pick.v
function arnis:walk/pick {list:"jobs"}
data modify storage arnis:walk spawn.vp set from storage arnis:walk pick.v
