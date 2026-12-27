# Run as the pilot, never an arbitrary nearby passenger.
execute if score #status arnis.train matches 1 run title @s actionbar [{"color":"white","score":{"name":"#kmh","objective":"arnis.train"}},{"color":"gray","text":" km/h  •  W speed  •  S brake/reverse  •  A/D steer"}]
execute if score #status arnis.train matches 2 run title @s actionbar [{"color":"white","score":{"name":"#kmh","objective":"arnis.train"}},{"color":"green","text":" km/h  •  Space or look up to lift off"}]
execute if score #status arnis.train matches 3 run title @s actionbar [{"color":"white","score":{"name":"#kmh","objective":"arnis.train"}},{"color":"aqua","text":" km/h  •  A/D bank  •  Look down to descend"}]
execute if score #status arnis.train matches 4 run title @s actionbar {"text":"Low airspeed  •  Hold W to recover","color":"gold"}
execute if score #status arnis.train matches 5 run title @s actionbar {"text":"Obstacle  •  Steer clear or reverse on the ground","color":"gold"}
execute if score #status arnis.train matches 6 run title @s actionbar {"text":"Flying limit  •  Turn back or level out","color":"gold"}
execute if score #status arnis.train matches 7 run title @s actionbar {"text":"Wait for the plane to return to the map","color":"gold"}
execute if score #status arnis.train matches 8 run title @s actionbar {"text":"Waiting for terrain","color":"gray"}
