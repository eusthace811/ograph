#!/usr/bin/env python3
"""Write the Train Ticket catalog from the Train Ticket source.

A service depends on every other deployed component whose host name its own sources or config
name: `http://ts-x-service:port` in Java and Python clients, `ts-x-mongo` in Spring config, the
nginx upstreams of ts-ui-dashboard. Tests are skipped. Only components that RCAEval deployed (the
service prefixes of an RE2-TT metrics header) become catalog entries.

Usage: derive.py --checkout train-ticket@v0.2.1 --names names.txt > catalog-info.yaml
"""
import argparse, pathlib, re

NAME = re.compile(r"\bts-[a-z0-9]+(?:-[a-z0-9]+)*-(?:service|mongo|mysql)\b|\bts-ui-dashboard\b")
SUFFIXES = {".java", ".yml", ".yaml", ".properties", ".js", ".go", ".py", ".conf", ".json"}

def mentions(d):
    found = set()
    for f in d.rglob("*"):
        if f.is_file() and f.suffix in SUFFIXES and "test" not in f.parts and "Test" not in f.name:
            found |= set(NAME.findall(f.read_text(errors="ignore")))
    return found - {d.name}

def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--checkout", required=True)
    ap.add_argument("--names", required=True, help="one deployed component name per line")
    a = ap.parse_args()
    deployed = sorted({l.strip() for l in open(a.names) if l.strip()})
    root = pathlib.Path(a.checkout)
    docs = []
    for name in deployed:
        d = root / name
        deps = sorted(mentions(d) & set(deployed)) if d.is_dir() else []
        doc = ["apiVersion: backstage.io/v1alpha1", "kind: Component", "metadata:", f"  name: {name}",
               "spec:", "  type: service", "  owner: train-ticket", "  system: train-ticket"]
        if deps:
            doc += ["  dependsOn:"] + [f"    - component:{x}" for x in deps]
        docs.append("\n".join(doc))
    print("\n---\n".join(docs))

if __name__ == "__main__":
    main()
