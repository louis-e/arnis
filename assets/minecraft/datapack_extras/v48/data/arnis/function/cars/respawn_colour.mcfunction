$data modify storage arnis:cars spawn.colour set from storage arnis:cars colours.$(kind)[$(k)]
# 1.21.1 draws each colour by its number.
$data modify storage arnis:cars spawn.cmd set from storage arnis:cars numbers.$(kind)[$(k)]
