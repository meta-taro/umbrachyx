"""Per-thread breakdown of an xctrace time-profile export.

usage: python3 -I parse.py tp.xml [top] [thread-substring]
"""
import re
import sys
import xml.etree.ElementTree as ET
from collections import Counter, defaultdict


def short(name):
    if not name.startswith("_R"):
        return name[:90]
    # crude v0 demangle: pick up length-prefixed identifiers
    out, i = [], 2
    s = name
    while i < len(s):
        m = re.match(r"(\d+)(_?)", s[i:])
        if m and int(m.group(1)) > 0:
            n = int(m.group(1))
            start = i + len(m.group(0))
            ident = s[start:start + n]
            if re.match(r"^[A-Za-z_][A-Za-z0-9_]*$", ident):
                out.append(ident)
            i = start + n
        else:
            i += 1
    drop = {"core", "alloc", "std", "umbrachyx"}
    parts = [p for p in out if p not in drop and not re.match(r"^Cs", p)]
    return "::".join(parts[-4:])[:90]


def main():
    path = sys.argv[1]
    top = int(sys.argv[2]) if len(sys.argv) > 2 else 12
    only = sys.argv[3] if len(sys.argv) > 3 else None
    ids = {}
    thread_samples = Counter()
    self_by = defaultdict(Counter)
    incl_by = defaultdict(Counter)
    for _, el in ET.iterparse(path, events=("end",)):
        if el.tag != "row":
            continue
        thread = None
        frames = []
        for child in el:
            if child.tag == "thread":
                if "id" in child.attrib:
                    ids[child.attrib["id"]] = child.attrib.get("fmt")
                    thread = child.attrib.get("fmt")
                else:
                    thread = ids[child.attrib["ref"]]
            if child.tag == "tagged-backtrace" or child.tag == "backtrace":
                bt = child if child.tag == "backtrace" else child.find("backtrace")
                if bt is None:
                    ref = child.attrib.get("ref")
                    frames = ids.get(("bt", ref), [])
                    continue
                if "ref" in bt.attrib:
                    frames = ids.get(("bt", bt.attrib["ref"]), [])
                    continue
                fl = []
                for f in bt:
                    if f.tag != "frame":
                        continue
                    if "id" in f.attrib:
                        ids[("f", f.attrib["id"])] = f.attrib.get("name", "?")
                        fl.append(f.attrib.get("name", "?"))
                    else:
                        fl.append(ids.get(("f", f.attrib["ref"]), "?"))
                ids[("bt", bt.attrib.get("id"))] = fl
                if "id" in child.attrib:
                    ids[("bt", child.attrib["id"])] = fl
                frames = fl
        el.clear()
        if thread is None:
            continue
        tname = re.sub(r" \(0x[0-9a-f]+\).*", "", thread)
        thread_samples[tname] += 1
        if frames:
            self_by[tname][short(frames[0])] += 1
            for name in set(short(f) for f in frames):
                incl_by[tname][name] += 1
    total = sum(thread_samples.values())
    print(f"total samples {total} (1 ms each)")
    for t, n in thread_samples.most_common():
        print(f"{n:7d}  {100*n/total:5.1f}%  {t}")
    for t, n in thread_samples.most_common(8):
        if only and only not in t:
            continue
        print(f"\n== {t}: {n} samples ==  self top")
        for name, c in self_by[t].most_common(top):
            print(f"  {100*c/n:5.1f}%  {name}")
        print("   inclusive top")
        for name, c in incl_by[t].most_common(top + 8):
            print(f"  {100*c/n:5.1f}%  {name}")


if __name__ == "__main__":
    main()
