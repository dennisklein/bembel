#!/usr/bin/env python3
"""Writes kubeconform schemas from CustomResourceDefinitions.

Usage: crd2schema.py <out-dir> <crd.yaml>...

Each served version of each CRD gives <out-dir>/<kind>_<version>.json
(lower case). Objects with properties get `additionalProperties: false`,
so kubeconform -strict finds unknown keys.
"""

import json
import pathlib
import sys

import yaml


def strict(node):
    if isinstance(node, dict):
        if node.get("x-kubernetes-int-or-string"):
            node.pop("type", None)
            node["oneOf"] = [{"type": "string"}, {"type": "integer"}]
        if (
            node.get("type") == "object"
            and "properties" in node
            and "additionalProperties" not in node
            and not node.get("x-kubernetes-preserve-unknown-fields")
        ):
            node["additionalProperties"] = False
        for value in node.values():
            strict(value)
    elif isinstance(node, list):
        for value in node:
            strict(value)
    return node


def main(out, paths):
    out = pathlib.Path(out)
    out.mkdir(parents=True, exist_ok=True)
    for path in paths:
        with open(path, encoding="utf-8") as f:
            for doc in yaml.safe_load_all(f):
                if not doc or doc.get("kind") != "CustomResourceDefinition":
                    continue
                kind = doc["spec"]["names"]["kind"].lower()
                for version in doc["spec"]["versions"]:
                    schema = version.get("schema", {}).get("openAPIV3Schema")
                    if not schema or not version.get("served", True):
                        continue
                    schema = strict(schema)
                    name = out / f"{kind}_{version['name']}.json"
                    name.write_text(json.dumps(schema, indent=1) + "\n", encoding="utf-8")
                    print(name)


if __name__ == "__main__":
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    main(sys.argv[1], sys.argv[2:])
