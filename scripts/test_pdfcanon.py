"""Contract tests for scripts/pdfcanon.py: map-order variants canonicalize equal, content changes do not."""
import importlib.util
import random
import unittest
import zlib
from pathlib import Path

_spec = importlib.util.spec_from_file_location("pdfcanon", Path(__file__).with_name("pdfcanon.py"))
pdfcanon = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(pdfcanon)

IMAGES = {"I1a58": b"png-board-one", "Ie77b": b"png-board-two", "Ice34": b"png-board-three"}
FONTS = {"F2c62": ("utf8source", b"regular-subset"), "F349c": ("utf8sourceB", b"bold-subset")}


def fpdf(image_order, font_order, *, date=b"20261128173145", pages=(b"/I1a58", b"/Ie77b", b"/Ice34"),
         image_bytes=None, break_xref=False):
    """A PDF laid out as go-pdf/fpdf v0.12.0 putpages/putresources/putinfo/putcatalog write it.

    image_order and font_order are the Go map iteration orders that number
    the image and font objects; everything else follows from them.
    """
    images = dict(IMAGES, **(image_bytes or {}))
    objs, num = {}, [2]

    def add(body, stream=None):
        num[0] += 1
        objs[num[0]] = (body, stream)
        return num[0]

    kids = []
    for name in pages:
        content = zlib.compress(b"q 1244 0 0 853 0 0 cm " + name + b" Do Q")
        page = add(None)
        contents = add(b"<</Filter /FlateDecode /Length %d>>\n" % len(content), content)
        objs[page] = (b"<</Type /Page\n/Parent 1 0 R\n/Resources 2 0 R\n/Contents %d 0 R>>\n" % contents, None)
        kids.append(page)
    objs[1] = (b"<</Type /Pages\n/Kids [" + b"".join(b"%d 0 R " % k for k in kids) + b"]\n/Count %d\n>>\n" % len(kids), None)
    font_refs = {}
    for key in font_order:
        base, subset = FONTS[key]
        font = add(None)
        cid = add(None)
        file2 = add(b"<</Length %d>>\n" % len(subset), subset)
        desc = add(b"<</Type /FontDescriptor /FontName /%s /FontFile2 %d 0 R>>\n" % (base.encode(), file2))
        objs[cid] = (b"<</Type /Font\n/Subtype /CIDFontType2\n/BaseFont /%s\n/FontDescriptor %d 0 R\n>>\n" % (base.encode(), desc), None)
        objs[font] = (b"<</Type /Font\n/Subtype /Type0\n/BaseFont /%s\n/DescendantFonts [%d 0 R]\n>>\n" % (base.encode(), cid), None)
        font_refs[key] = font
    image_refs = {}
    for key in image_order:
        data = images[key]
        image = add(None)
        smask = add(b"<</Type /XObject\n/Subtype /Image\n/Length %d>>\n" % len(data[::-1]), data[::-1])
        objs[image] = (b"<</Type /XObject\n/Subtype /Image\n/SMask %d 0 R\n/Length %d>>\n" % (smask, len(data)), data)
        image_refs[key] = image
    objs[2] = (b"<<\n/ProcSet [/PDF /Text /ImageB /ImageC /ImageI]\n/Font <<\n"
               + b"".join(b"/%s %d 0 R\n" % (k.encode(), font_refs[k]) for k in font_order)
               + b">>\n/XObject <<\n" + b"".join(b"/%s %d 0 R\n" % (k.encode(), image_refs[k]) for k in image_order)
               + b">>\n/ColorSpace <<\n>>\n>>\n", None)
    info = add(b"<<\n/Producer (FPDF 1.7)\n/CreationDate (D:%s)\n/ModDate (D:%s)\n>>\n" % (date, date))
    catalog = add(b"<<\n/Type /Catalog\n/Pages 1 0 R\n>>\n")
    # fpdf writes pages first, then the Pages node (1) and the resources (2).
    resources_first = [n for n in sorted(objs) if kids[-1] + 2 <= n < info]
    write_order = [n for n in sorted(objs) if 2 < n <= kids[-1] + 1] + [1] + resources_first + [2, info, catalog]
    out, offsets = [b"%PDF-1.4\n%\xb5\xb6\n"], {}
    for n in write_order:
        offsets[n] = sum(map(len, out))
        body, stream = objs[n]
        out.append(b"%d 0 obj\n" % n + body + (b"stream\n" + stream + b"\nendstream\n" if stream is not None else b"") + b"endobj\n")
    xref = sum(map(len, out))
    size = max(objs) + 1
    if break_xref:
        offsets[catalog] += 1
    out.append(b"xref\n0 %d\n0000000000 65535 f \n" % size + b"".join(b"%010d 00000 n \n" % offsets[n] for n in range(1, size)))
    out.append(b"trailer\n<<\n/Size %d\n/Root %d 0 R\n/Info %d 0 R\n>>\nstartxref\n%d\n%%%%EOF\n" % (size, catalog, info, xref))
    return b"".join(out)


class PdfCanonTest(unittest.TestCase):
    def test_builder_is_a_consistent_fpdf_layout(self):
        data = fpdf(list(IMAGES), list(FONTS))
        parsed = pdfcanon.parse(data)
        self.assertIsNotNone(parsed)
        self.assertIsNotNone(pdfcanon.xref_ok(data, parsed[1], parsed[2]))
        self.assertNotIn(b"inconsistent xref", pdfcanon.canonical(data))

    def test_every_map_order_and_clock_canonicalizes_equal(self):
        rng = random.Random(7)
        base = pdfcanon.canonical(fpdf(list(IMAGES), list(FONTS)))
        raw = set()
        for _ in range(24):
            images, fonts = list(IMAGES), list(FONTS)
            rng.shuffle(images)
            rng.shuffle(fonts)
            data = fpdf(images, fonts, date=b"2026112%d%06d" % (rng.randrange(10), rng.randrange(10**6)))
            raw.add(data)
            self.assertEqual(pdfcanon.canonical(data), base)
        self.assertGreater(len(raw), 6)

    def test_content_changes_do_not_canonicalize_equal(self):
        base = pdfcanon.canonical(fpdf(list(IMAGES), list(FONTS)))
        changed = {
            "image bytes": fpdf(list(IMAGES), list(FONTS), image_bytes={"Ie77b": b"png-board-2wo"}),
            "page order": fpdf(list(IMAGES), list(FONTS), pages=(b"/Ie77b", b"/I1a58", b"/Ice34")),
            "image swapped between pages": fpdf(list(IMAGES), list(FONTS),
                                                image_bytes={"I1a58": IMAGES["Ie77b"], "Ie77b": IMAGES["I1a58"]}),
            "xref offset": fpdf(list(IMAGES), list(FONTS), break_xref=True),
            "date length": fpdf(list(IMAGES), list(FONTS), date=b"202611281731450"),
        }
        for name, data in changed.items():
            with self.subTest(name):
                self.assertNotEqual(pdfcanon.canonical(data), base)

    def test_dates_are_the_only_masked_text(self):
        data = fpdf(list(IMAGES), list(FONTS), date=b"20261128173145")
        canon = pdfcanon.canonical(data)
        self.assertIn(b"/CreationDate (D:00000000000000)", canon)
        self.assertIn(b"png-board-two", canon)
        self.assertIn(b"/FontName /utf8sourceB", canon)

    def test_unparsed_input_falls_back_to_date_masked_bytes(self):
        data = b"%PDF-1.4\n/CreationDate (D:20261115000000)\nimage\n%%EOF"
        self.assertEqual(pdfcanon.canonical(data), data.replace(b"20261115000000", b"00000000000000"))
        truncated = fpdf(list(IMAGES), list(FONTS))[:-40]
        self.assertIn(b"inconsistent xref", pdfcanon.canonical(truncated))


if __name__ == "__main__":
    unittest.main()
