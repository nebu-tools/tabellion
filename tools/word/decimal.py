"""Reads where each table cell's characters stand from the XPS file Word
exported, and prints decimal.ps1's report with the positions added.

    python3 -I tools/word/decimal.py report.json out.xps

Each cell gets `marks`, the "." and "," in its text with the position in
points from the page's left edge of the left side of each, and `last`,
where its last character begins. Cells are matched to the characters of
the pages in reading order, by text.
"""

import json
import re
import sys
import zipfile
import xml.etree.ElementTree as ET


def characters(xps):
    """Every character of the pages with its left position in points, in
    reading order: by line from the top, and by position within a line.
    Word writes runs of glyphs whose advances are listed except the last
    one's, and some characters as runs of their own."""
    chars = []
    with zipfile.ZipFile(xps) as z:
        pages = sorted(
            (n for n in z.namelist() if n.endswith(".fpage")),
            key=lambda n: [int(x) if x.isdigit() else x for x in re.split(r"(\d+)", n)],
        )
        for number, page in enumerate(pages):
            root = ET.fromstring(z.read(page))
            for g in root.iter():
                if not g.tag.endswith("Glyphs"):
                    continue
                text = g.get("UnicodeString") or ""
                x = float(g.get("OriginX", "0"))
                y = float(g.get("OriginY", "0"))
                size = float(g.get("FontRenderingEmSize", "0"))
                advances = []
                for item in (g.get("Indices") or "").split(";"):
                    parts = item.split(",")
                    advances.append(float(parts[1]) * size / 100 if len(parts) > 1 and parts[1] else 0.0)
                for i, c in enumerate(text):
                    # 1/96 inch to points.
                    chars.append((number, round(y, 1), x * 0.75, c))
                    x += advances[i] if i < len(advances) else 0.0
    chars.sort(key=lambda t: (t[0], t[1], t[2]))
    return [(x, c) for _, _, x, c in chars]


def main(report, xps):
    r = json.load(open(report, encoding="utf-8-sig"))
    chars = characters(xps)
    at = 0
    for table in r.get("tables", []):
        for cell in table:
            text = cell["text"]
            if not text:
                continue
            n = len(text)
            for k in range(at, len(chars) - n + 1):
                if "".join(c for _, c in chars[k:k + n]) == text:
                    xs = [x for x, _ in chars[k:k + n]]
                    at = k + n
                    cell["marks"] = [
                        {"at": i, "char": c, "x": round(xs[i], 2)}
                        for i, c in enumerate(text) if c in ".,"
                    ]
                    cell["last"] = round(xs[-1], 2)
                    break
    json.dump(r, sys.stdout, indent=1, ensure_ascii=False)
    print()


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
