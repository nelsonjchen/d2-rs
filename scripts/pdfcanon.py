#!/usr/bin/env python3
"""Order-free canonical form of an fpdf PDF, for Go-vs-Rust PDF comparison.

usage: pdfcanon.py FILE...            print a short canonical hash per file
       pdfcanon.py --dump FILE        write the canonical bytes to stdout

The pinned D2 lib/pdf never enables go-pdf/fpdf v0.12.0 catalogSort, so
putimages (fpdf.go:4742), putxobjectdict (fpdf.go:4842) and the font output
range over Go maps. Image and font object numbers, the /XObject and /Font
resource dict order, and therefore every later object number, the xref
offsets and startxref vary between identical Go runs. The CLI also stamps
/CreationDate and /ModDate with the wall clock.

canonical() removes exactly that freedom and nothing else:
  * objects are parsed sequentially (stream lengths from /Length), and the
    xref table, trailer /Size and startxref are checked against the parsed
    layout; an inconsistent file keeps its raw xref tail, so a bad xref never
    canonicalizes equal to a good one;
  * every dict whose entries are all `/Name N 0 R` lines (the resource
    dicts: /Font, /XObject, /ColorSpace, ...) is sorted by entry line;
  * objects are renumbered in breadth-first order of their first reference
    from the trailer (/Root, /Info), following references in dict text order
    after that sort; objects no reference reaches are appended in content
    order, with references masked;
  * date digits in /CreationDate and /ModDate are zeroed, keeping lengths.
Object bodies, stream bytes, page order and every other dict entry are kept
byte for byte. Input that does not parse as an fpdf object sequence falls
back to the date-masked raw bytes, which is never looser than before.
"""
import hashlib
import re
import sys

OBJ = re.compile(rb"(\d+) 0 obj\n")
REF = re.compile(rb"(\d+) 0 R\b")
LENGTH = re.compile(rb"/Length (\d+)(?! \d+ R)")
REF_DICT = re.compile(rb"<<\n((?:/[^\s/<>\[\]()]+ \d+ 0 R\n)+)>>")
DATE = re.compile(rb"(/(?:CreationDate|ModDate) \(D:)([^)]*)(\))")
TAIL = re.compile(rb"xref\n0 (\d+)\n((?:\d{10} \d{5} [fn] \n)*)trailer\n(<<.*?>>)\nstartxref\n(\d+)\n%%EOF\n?\Z", re.S)


def mask_dates(data):
    return DATE.sub(lambda m: m[1] + re.sub(rb"[0-9]", b"0", m[2]) + m[3], data)


def parse(data):
    """(header, {num: (offset, dict_bytes, stream_bytes_or_None)}, tail_offset), or None."""
    first = OBJ.search(data)
    if not first or not data.startswith(b"%PDF-"):
        return None
    header, pos, objs = data[:first.start()], first.start(), {}
    while True:
        m = OBJ.match(data, pos)
        if not m:
            break
        num, start = int(m[1]), m.end()
        end, stream_at = data.find(b"endobj\n", start), data.find(b"stream\n", start)
        if end < 0:
            return None
        stream = None
        if 0 <= stream_at < end:
            head = data[start:stream_at]
            length = LENGTH.search(head)
            if not length:
                return None
            body_start = stream_at + len(b"stream\n")
            body_end = body_start + int(length[1])
            if data[body_end:body_end + len(b"\nendstream\nendobj\n")] != b"\nendstream\nendobj\n":
                return None
            stream = data[body_start:body_end]
            end = body_end + len(b"\nendstream\n")
        else:
            head = data[start:end]
        if num in objs:
            return None
        objs[num] = (m.start(), head, stream)
        pos = end + len(b"endobj\n")
    return header, objs, pos


def xref_ok(data, objs, tail_offset):
    """The xref, /Size and startxref agree with the parsed object layout."""
    m = TAIL.match(data, tail_offset)
    if not m:
        return None
    size, entries, trailer, startxref = int(m[1]), m[2].split(b" \n")[:-1], m[3], int(m[4])
    if startxref != tail_offset or size != len(entries) or not re.search(rb"/Size %d\b" % size, trailer):
        return None
    if set(objs) != set(range(1, size)) or not entries[0].endswith(b"65535 f"):
        return None
    for n in range(1, size):
        if entries[n] != b"%010d 00000 n" % objs[n][0]:
            return None
    return trailer


def canonical(data):
    """Canonical bytes; equal for two fpdf files that differ only in map order and clock."""
    parsed = parse(data)
    if parsed is None:
        return mask_dates(data)
    header, objs, tail_offset = parsed
    trailer = xref_ok(data, objs, tail_offset)
    raw_tail = b"" if trailer is not None else b"%pdfcanon: inconsistent xref\n" + data[tail_offset:]
    if trailer is None:
        m = re.search(rb"trailer\n(<<.*?>>)", data[tail_offset:], re.S)
        trailer = m[1] if m else b""
    heads = {n: REF_DICT.sub(lambda m: b"<<\n" + b"".join(sorted(m[1].splitlines(True))) + b">>", head)
             for n, (_, head, _) in objs.items()}
    order, seen, queue = [], set(), [int(r) for r in REF.findall(trailer)]
    while queue:
        n = queue.pop(0)
        if n in seen or n not in objs:
            continue
        seen.add(n)
        order.append(n)
        queue.extend(int(r) for r in REF.findall(heads[n]))
    def content_key(n):
        stream = objs[n][2] or b""
        return hashlib.sha256(REF.sub(b"R", heads[n]) + b"\0" + stream).digest()
    order += sorted((n for n in objs if n not in seen), key=content_key)
    new = {old: i + 1 for i, old in enumerate(order)}
    renumber = lambda m: (b"%d" % new[int(m[1])] if int(m[1]) in new else b"?" + m[1]) + b" 0 R"  # noqa: E731
    out = [header]
    for old in order:
        stream = objs[old][2]
        out.append(b"%d 0 obj\n" % new[old] + mask_dates(REF.sub(renumber, heads[old])))
        if stream is not None:
            out.append(b"stream\n" + stream + b"\nendstream\n")
        out.append(b"endobj\n")
    trailer = re.sub(rb"/Size \d+", b"/Size <n>", trailer) if not raw_tail else trailer
    out.append(b"trailer\n" + REF.sub(renumber, trailer) + b"\n" + raw_tail)
    return b"".join(out)


def digest(data):
    return hashlib.sha256(canonical(data)).hexdigest()


def main(argv):
    if argv[:1] == ["--dump"]:
        sys.stdout.buffer.write(canonical(open(argv[1], "rb").read()))
        return
    for path in argv:
        print(digest(open(path, "rb").read())[:16], path)


if __name__ == "__main__":
    main(sys.argv[1:])
