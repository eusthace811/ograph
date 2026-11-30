#!/usr/bin/env python3
"""Check extracted OpenRCA files against the per-file hashes of the Hugging Face mirror
cdreetz/OpenRCA: an LFS file's sha256 against its LFS oid, a small file's git blob sha1 against
its oid. The official Google Drive folder publishes no checksums.

Usage: openrca_verify.py --root data/openrca/raw --system Bank   (or Telecom, Market)
"""
import argparse, hashlib, json, pathlib, re, urllib.request

ap = argparse.ArgumentParser()
ap.add_argument("--root", required=True); ap.add_argument("--system", required=True)
ap.add_argument("--repo", default="cdreetz/OpenRCA")
a = ap.parse_args()
url = f"https://huggingface.co/api/datasets/{a.repo}/tree/main/{a.system}?recursive=true&expand=true"
tree = []
while url:
    r = urllib.request.urlopen(url)
    tree += [x for x in json.load(r) if x["type"] == "file"]
    m = re.search(r'<([^>]+)>;\s*rel="next"', r.headers.get("Link") or "")
    url = m.group(1) if m else None
ok = blob = bad = missing = 0
for x in tree:
    p = pathlib.Path(a.root) / x["path"]
    if p.name == ".DS_Store":
        continue
    if not p.exists():
        missing += 1; print("missing", x["path"]); continue
    lfs = (x.get("lfs") or {}).get("oid")
    if lfs:
        h = hashlib.sha256()
        with open(p, "rb") as f:
            for b in iter(lambda: f.read(1 << 22), b""):
                h.update(b)
        good = h.hexdigest() == lfs
        ok += good
    else:
        b = p.read_bytes()
        good = hashlib.sha1(b"blob %d\0" % len(b) + b).hexdigest() == x["oid"]
        blob += good
    if not good:
        bad += 1; print("MISMATCH", x["path"])
print(f"{a.system}: {ok} LFS files match their sha256, {blob} small files match their git blob sha1, {bad} mismatch, {missing} missing")
