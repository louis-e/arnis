# The existing model, positioned at the main wheels. Renew its claim before
# the timetable runs. All subsequent commands run synchronously for this pilot.
# A scheduled circuit can extend beyond the generated map. Let it return first.
execute unless entity @s[tag=arnis.piloted] unless predicate arnis:flight/inside run return run scoreboard players set #status arnis.train 7
$execute unless entity @s[tag=arnis.piloted] positioned ^ ^$(eye) ^$(seat) unless predicate arnis:flight/inside run return run scoreboard players set #status arnis.train 7
$scoreboard players set #f$(c) arnis.train 1
scoreboard players operation @s arnis.te = #now arnis.train
execute store success score #ground arnis.train unless block ~ ~-0.12 ~ #arnis:airspace
scoreboard players operation #was_ground arnis.train = #ground arnis.train
execute unless entity @s[tag=arnis.piloted] run function arnis:trains/flight/start with storage arnis:trains c
function arnis:trains/flight/power with storage arnis:trains c
function arnis:trains/flight/steer with storage arnis:trains c

# Fly the arc in short pieces, committing the move only at the end.
scoreboard players set #hit arnis.train 0
$scoreboard players set #steps arnis.train $(steps)
$execute store result storage arnis:trains c.step double $(distance) run scoreboard players get @s arnis.av
execute store result storage arnis:trains c.yaw double 0.01 run scoreboard players get #yaw arnis.train
execute store result storage arnis:trains c.pitch double 0.1 run scoreboard players get @s arnis.ap
function arnis:trains/flight/move with storage arnis:trains c
execute if score #hit arnis.train matches 1.. run function arnis:trains/flight/blocked with storage arnis:trains c
scoreboard players operation #kmh arnis.train = @s arnis.av
scoreboard players operation #kmh arnis.train *= #36 arnis.train
scoreboard players operation #kmh arnis.train /= #k1000 arnis.train
