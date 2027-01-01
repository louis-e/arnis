# Minecraft world templates and packs

Arnis embeds these files when you build it. To try a change, rebuild Arnis and
generate a new world. The [original template notes](https://github.com/louis-e/arnis/issues/384#issuecomment-2822487795)
describe how the Java save files were prepared.

## Java Edition

[World creation](../../src/world_utils.rs) uses three files to start a save.

- `level.dat` is a gzip-compressed NBT file from a Minecraft 1.21.4 flat world.
  Arnis sets the world name, seed, last played time, and initial player position
  and rotation before writing the new file.
- `icon.png` is the 64 × 64 thumbnail in the singleplayer world list.
- `region.template` is an Anvil region from a flat world. Its 32 × 32 placeholder
  chunks each contain one layer of cobblestone. [The build script](../../src/build.rs)
  compresses the file with Zstandard. Arnis unpacks it as `region/r.0.0.mca`
  for a regular new world. One World skips this step so that ungenerated chunks
  stay empty. To inspect the template in a region viewer, open a copy named
  `r.0.0.mca`.

[`datapack_tall/`](datapack_tall/) defines the extended Overworld build height.
[`datapack_extras/`](datapack_extras/) contains functions for features such as
traffic lights, pedestrians and trains. The [pack builder](../../src/datapack/mod.rs)
selects files for the enabled features and target game version.
When the in-game menu includes a banner, [the resource pack](../../src/datapack/resources.rs)
bundles `menu_banner.png` in the world's `resources.zip`.

## Bedrock Edition

[The Bedrock exporter](../../src/world_editor/bedrock.rs) builds a `.mcworld`
archive with `world_icon.jpeg` as its world preview. For extended height it
includes the behavior pack in [`bp_tall/`](bp_tall/).
[The add-on builder](../../src/bedrock_addon/mod.rs) packages the scripts in
[`bedrock_addon/`](bedrock_addon/) for features such as vehicles and police.

## Block names and sounds

- [Schematic validation](../../src/structures/schematic.rs) checks Java block
  names against `blocks_1_21_4.txt`, one name per line. For Bedrock, the
  [block mapper](../../src/bedrock_block_map.rs) also checks which additional
  names a detailed building can use in `bedrock_drawing_blocks.txt`. A matching
  name alone does not guarantee that the states translate correctly.
- Both editions use `sounds/police_siren.ogg` for the police siren.
