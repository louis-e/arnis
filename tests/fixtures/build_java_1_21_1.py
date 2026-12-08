"""Writes tests/fixtures/java_1_21_1.json from the reports of the 1.21.1 server.

The reports come from the server jar's data generator:

    java -DbundlerMainClass=net.minecraft.data.Main -jar server.jar --reports --output gen
    python3 tests/fixtures/build_java_1_21_1.py gen/reports

It keeps every block with its properties and their values, and every attribute id, which
is what the 1.21.1 target (src/java_version.rs) is tested against.
"""
import json
import os
import sys

reports = sys.argv[1]
blocks = json.load(open(os.path.join(reports, "blocks.json")))
registries = json.load(open(os.path.join(reports, "registries.json")))
out = {
    "version": "1.21.1",
    "blocks": {
        name.removeprefix("minecraft:"): block.get("properties", {})
        for name, block in sorted(blocks.items())
    },
    "attributes": sorted(
        a.removeprefix("minecraft:") for a in registries["minecraft:attribute"]["entries"]
    ),
}
with open(os.path.join(os.path.dirname(__file__), "java_1_21_1.json"), "w") as f:
    json.dump(out, f, separators=(",", ":"), sort_keys=True)
    f.write("\n")
