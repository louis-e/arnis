"""Writes tests/fixtures/java_<version>.json from the reports of that version's server.

The reports come from the server jar's data generator:

    java -DbundlerMainClass=net.minecraft.data.Main -jar server.jar --reports --output gen
    python3 tests/fixtures/build_java_fixture.py gen/reports 1.20.1

It keeps every block with its properties and their values, every attribute id and, where
the version has them built in, the banner patterns, which is what the older targets
(src/java_version.rs) are tested against.
"""
import json
import os
import sys

reports, version = sys.argv[1], sys.argv[2]
blocks = json.load(open(os.path.join(reports, "blocks.json")))
registries = json.load(open(os.path.join(reports, "registries.json")))
out = {
    "version": version,
    "blocks": {
        name.removeprefix("minecraft:"): block.get("properties", {})
        for name, block in sorted(blocks.items())
    },
    "attributes": sorted(
        a.removeprefix("minecraft:") for a in registries["minecraft:attribute"]["entries"]
    ),
}
if "minecraft:banner_pattern" in registries:
    out["banner_patterns"] = sorted(
        p.removeprefix("minecraft:") for p in registries["minecraft:banner_pattern"]["entries"]
    )
name = "java_" + version.replace(".", "_") + ".json"
with open(os.path.join(os.path.dirname(__file__), name), "w") as f:
    json.dump(out, f, separators=(",", ":"), sort_keys=True)
    f.write("\n")
