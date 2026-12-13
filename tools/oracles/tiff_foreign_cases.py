"""The cases of make_tiff_foreign.py: what ImageMagick and Pillow are asked to write.

Sizes are small and odd on purpose (61 x 47: not a multiple of 8 or 16 in either direction), so that the
last strip and the last tile are partial and the rows are not byte aligned. 16-bit pictures are smaller still
to keep the files light. The scenes `noise` and `page` are the ones that make compressors work: noise fills
and clears the LZW table several times in a strip, a page is black marks on white as a fax would carry it.
"""

UNSUPPORTED = "WNJ-E2003"

KINDS = [("grey8", 1, 8, 61, 47), ("rgb8", 3, 8, 61, 47), ("grey16", 1, 16, 41, 31), ("rgb16", 3, 16, 41, 31),
         ("rgba8", 4, 8, 61, 47)]
COMPS = [("none", "None"), ("lzw", "LZW"), ("zip", "Zip"), ("rle", "RLE")]  # RLE is PackBits in TIFF


def cases(Case, Frame):
    out = []
    F = Frame

    def add(name, *frames, **kw):
        out.append(Case(name, frames, **kw))

    def im(name, frames, *args, **kw):
        add(name, *frames, args=list(args), **kw)

    # ---- ImageMagick (libtiff 4.5.1) ------------------------------------------------------------------

    # Every compression with every kind of sample. LZW and Zip come with the predictor on.
    for tag, comp in COMPS:
        for kind, spp, bits, w, h in KINDS:
            im(f"im-{tag}-{kind}", [F(w, h, spp, bits)], "-compress", comp)
    for tag, comp in COMPS[:3]:
        im(f"im-{tag}-rgba16", [F(41, 31, 4, 16)], "-compress", comp)
    im("im-zip-rgba8-associated", [F(61, 47, 4, 8)], "-compress", "Zip", "-define", "tiff:alpha=associated",
       truth="stored")

    # Strips of one row and of sixteen.
    for tag, comp in COMPS:
        for rps in (1, 16):
            im(f"im-{tag}-rgb8-rps{rps}", [F(61, 47, 3, 8)], "-compress", comp, "-define", f"tiff:rows-per-strip={rps}")

    # Data that makes the compressors work: the LZW table fills and is cleared inside a strip, PackBits
    # writes long literal runs, Deflate stores blocks.
    for tag, comp in COMPS[1:]:
        im(f"im-{tag}-noise-rgb8", [F(100, 60, 3, 8, "noise")], "-compress", comp)
    im("im-lzw-noise-grey16", [F(60, 50, 1, 16, "noise")], "-compress", "LZW")
    im("im-lzw-noise-rgb8-rps7", [F(100, 60, 3, 8, "noise")], "-compress", "LZW", "-define", "tiff:rows-per-strip=7")
    im("im-lzw-flat-grey8", [F(300, 200, 1, 8, "flat")], "-compress", "LZW")
    im("im-lzw-stripes-rgb8", [F(300, 40, 3, 8, "stripes")], "-compress", "LZW", "-type", "TrueColor")

    # Tiles.
    for tag, comp in COMPS:
        for geo in ("32x32", "16x48"):
            im(f"im-{tag}-tiles-{geo}-rgb8", [F(61, 47, 3, 8)], "-compress", comp, "-define", f"tiff:tile-geometry={geo}")
    for kind, spp, bits, w, h in KINDS:
        im(f"im-lzw-tiles-{kind}", [F(w, h, spp, bits)], "-compress", "LZW", "-define", "tiff:tile-geometry=32x32")

    # Separate planes.
    for tag, comp in COMPS:
        im(f"im-{tag}-planar-rgb8", [F(61, 47, 3, 8)], "-compress", comp, "-interlace", "plane")
    im("im-lzw-planar-rgba8", [F(61, 47, 4, 8)], "-compress", "LZW", "-interlace", "plane")
    im("im-zip-planar-rgb16", [F(41, 31, 3, 16)], "-compress", "Zip", "-interlace", "plane")
    im("im-lzw-planar-tiles-rgb8", [F(61, 47, 3, 8)], "-compress", "LZW", "-interlace", "plane", "-define",
       "tiff:tile-geometry=32x32")
    im("im-none-planar-rps5-rgb8", [F(61, 47, 3, 8)], "-compress", "None", "-interlace", "plane", "-define",
       "tiff:rows-per-strip=5")

    # Big-endian files.
    for tag, comp in COMPS:
        for kind, spp, bits, w, h in (KINDS[1], KINDS[2], KINDS[3]):
            im(f"im-{tag}-{kind}-be", [F(w, h, spp, bits)], "-compress", comp, "-define", "tiff:endian=msb")
    im("im-lzw-rgba8-be", [F(61, 47, 4, 8)], "-compress", "LZW", "-define", "tiff:endian=msb")

    # The less significant bit first (FillOrder 2).
    for tag, comp in COMPS:
        for kind, spp, bits, w, h in KINDS[:2]:
            im(f"im-{tag}-{kind}-fill-lsb", [F(w, h, spp, bits)], "-compress", comp, "-define", "tiff:fill-order=lsb")

    # One bit per pixel: black marks on white, noise, and every compression a bilevel file can have.
    for tag, comp in COMPS + [("fax", "Fax"), ("g4", "Group4")]:
        for scene in ("page", "noise"):
            im(f"im-{tag}-bilevel-{scene}", [F(61, 47, 1, 1, scene, bilevel=True)], "-compress", comp)
    for tag, comp in (("fax", "Fax"), ("g4", "Group4")):
        im(f"im-{tag}-bilevel-1728", [F(1728, 40, 1, 1, "page", bilevel=True)], "-compress", comp)
        im(f"im-{tag}-bilevel-rps7", [F(200, 50, 1, 1, "page", bilevel=True)], "-compress", comp, "-define",
           "tiff:rows-per-strip=7")
        im(f"im-{tag}-bilevel-rps1", [F(200, 20, 1, 1, "page", bilevel=True)], "-compress", comp, "-define",
           "tiff:rows-per-strip=1")
        im(f"im-{tag}-bilevel-tiles", [F(200, 50, 1, 1, "page", bilevel=True)], "-compress", comp, "-define",
           "tiff:tile-geometry=64x32")
        im(f"im-{tag}-bilevel-be", [F(61, 47, 1, 1, "page", bilevel=True)], "-compress", comp, "-define",
           "tiff:endian=msb")
        im(f"im-{tag}-bilevel-fill-lsb", [F(61, 47, 1, 1, "page", bilevel=True)], "-compress", comp, "-define",
           "tiff:fill-order=lsb")
        im(f"im-{tag}-bilevel-white", [F(61, 47, 1, 1, "flat", bilevel=True)], "-compress", comp)
    for pm in ("min-is-white", "min-is-black"):
        for tag, comp in (("none", "None"), ("lzw", "LZW"), ("fax", "Fax"), ("g4", "Group4")):
            im(f"im-{tag}-bilevel-{pm}", [F(61, 47, 1, 1, "page", bilevel=True)], "-compress", comp, "-define",
               f"tiff:photometric={pm}")
        # For 8 and 16 bits ImageMagick keeps the samples and changes the tag: the picture turns negative.
        photo = 0 if pm == "min-is-white" else 1
        im(f"im-none-grey8-{pm}", [F(61, 47, 1, 8, photometric=photo)], "-compress", "None", "-define",
           f"tiff:photometric={pm}")
        im(f"im-lzw-grey16-{pm}", [F(41, 31, 1, 16, photometric=photo)], "-compress", "LZW", "-define",
           f"tiff:photometric={pm}")

    # Two and four bits per sample, as the writer rounds them.
    for d in (2, 4):
        for tag, comp in (("none", "None"), ("lzw", "LZW")):
            im(f"im-{tag}-grey-depth{d}",
               [F(61, 47, 1, 8, read_as=dict(bits=d, spp=1, photometric=1, extras=None))],
               "-compress", comp, "-depth", str(d), truth="readers")

    # Palettes the writer chose, of 1, 2, 4 and 8 bits.
    for n in (2, 4, 16, 200, 256):
        for tag, comp in (("none", "None"), ("lzw", "LZW")):
            im(f"im-{tag}-palette-{n}",
               [F(61, 47, 3, 8, read_as=dict(bits=8, spp=1, photometric=3, extras=None))],
               "-compress", comp, "-type", "palette", "-colors", str(n), truth="readers")

    # JPEG: the pictures are what the readers make of the streams.
    for q in (30, 75, 95):
        im(f"im-jpeg-rgb8-q{q}", [F(61, 47, 3, 8)], "-compress", "JPEG", "-quality", str(q), truth="readers")
        im(f"im-jpeg-grey8-q{q}", [F(61, 47, 1, 8)], "-compress", "JPEG", "-quality", str(q), truth="readers")
    for geo in ("32x32", "64x64", "16x48"):
        im(f"im-jpeg-rgb8-tiles-{geo}", [F(100, 70, 3, 8)], "-compress", "JPEG", "-define",
           f"tiff:tile-geometry={geo}", truth="readers")
    for rps in (8, 16, 32):
        im(f"im-jpeg-rgb8-rps{rps}", [F(100, 70, 3, 8)], "-compress", "JPEG", "-define",
           f"tiff:rows-per-strip={rps}", truth="readers")
    for sf in ("1x1", "2x1", "2x2", "1x2"):
        im(f"im-jpeg-rgb8-sf{sf}", [F(100, 70, 3, 8)], "-compress", "JPEG", "-sampling-factor", sf, truth="readers")
    im("im-jpeg-rgb8-be", [F(61, 47, 3, 8)], "-compress", "JPEG", "-define", "tiff:endian=msb", truth="readers")

    # Orientation, resolution, ICC profile.
    for o in ("TopLeft", "TopRight", "BottomRight", "BottomLeft", "LeftTop", "RightTop", "RightBottom", "LeftBottom"):
        im(f"im-orient-{o.lower()}", [F(31, 17, 3, 8)], "-compress", "LZW", meta={"orientation": o})
    im("im-dpi-inch", [F(31, 17, 3, 8)], "-compress", "LZW", meta={"dpi": (300, 200, "PixelsPerInch")})
    im("im-dpi-cm", [F(31, 17, 3, 8)], "-compress", "LZW", meta={"dpi": (118, 118, "PixelsPerCentimeter")})
    im("im-icc", [F(31, 17, 3, 8)], "-compress", "LZW", meta={"icc": True})
    im("im-everything", [F(31, 17, 1, 8)], "-compress", "Zip",
       meta={"icc": True, "orientation": "BottomRight", "dpi": (72, 72, "PixelsPerInch")})

    # Several pages, of different sizes and kinds.
    im("im-pages-3", [F(61, 47, 3, 8), F(30, 20, 1, 8, "ramp"), F(45, 33, 3, 8, "noise")], "-compress", "LZW")
    im("im-pages-4-mixed", [F(61, 47, 1, 1, "page", bilevel=True), F(40, 40, 3, 16), F(50, 25, 4, 8),
                            F(17, 9, 1, 8, "stripes")], "-compress", "Zip")
    im("im-pages-g4", [F(200, 50, 1, 1, "page", bilevel=True), F(200, 50, 1, 1, "noise", bilevel=True),
                       F(200, 50, 1, 1, "stripes", bilevel=True)], "-compress", "Group4")

    # What this decoder does not read must be refused with its code.
    for comp in ("LZMA", "Zstd", "WebP"):
        im(f"im-refuse-{comp.lower()}", [F(61, 47, 3, 8)], "-compress", comp, refuses=UNSUPPORTED)
    im("im-refuse-cmyk", [F(61, 47, 3, 8)], "-colorspace", "CMYK", "-compress", "LZW", refuses=UNSUPPORTED)
    im("im-refuse-float", [F(61, 47, 1, 8)], "-depth", "32", "-define", "quantum:format=floating-point", "-compress",
       "None", refuses=UNSUPPORTED)
    im("im-refuse-bigtiff", [F(61, 47, 3, 8)], "-compress", "LZW", refuses=UNSUPPORTED, meta={"prefix": "TIFF64:"})
    im("im-refuse-jpeg-planar", [F(61, 47, 3, 8)], "-compress", "JPEG", "-interlace", "plane", refuses=UNSUPPORTED)

    # ---- Pillow (libtiff 4.7.1; `raw` is Pillow's own writer) -----------------------------------------

    def pil(name, frames, **save):
        meta = save.pop("meta", None)
        truth = save.pop("truth", "source")
        refuses = save.pop("refuses", None)
        out.append(Case(name, frames, writer="pil", save=save, meta=meta, truth=truth, refuses=refuses))

    pil_comps = [("raw", "raw"), ("packbits", "packbits"), ("lzw", "tiff_lzw"), ("deflate", "tiff_adobe_deflate"),
                 ("zip", "tiff_deflate")]
    modes = [("L", 1, 8, 61, 47), ("RGB", 3, 8, 61, 47), ("RGBA", 4, 8, 61, 47), ("LA", 2, 8, 61, 47),
             ("I;16", 1, 16, 41, 31)]
    for tag, comp in pil_comps:
        for mode, spp, bits, w, h in modes:
            pil(f"pil-{tag}-{mode.lower().replace(';', '')}", [F(w, h, spp, bits, mode=mode)], compression=comp)
    # Bilevel, with the fax compressions Pillow can write.
    for tag, comp in pil_comps + [("g3", "group3"), ("g4", "group4"), ("ccitt", "tiff_ccitt")]:
        for w, h in ((61, 47), (1728, 40)):
            pil(f"pil-{tag}-bilevel-{w}", [F(w, h, 1, 1, "page", mode="1")], compression=comp)
    # A palette of 256 colours.
    import numpy as np
    rng = np.random.default_rng(20261208)
    palette = rng.integers(0, 256, size=(256, 3))
    palette[:, 0] = np.maximum(palette[:, 0], palette[:, 1] + 1) % 256  # not grey
    for tag, comp in (("raw", "raw"), ("lzw", "tiff_lzw"), ("packbits", "packbits")):
        pil(f"pil-{tag}-palette", [F(61, 47, 1, 8, "smooth", mode="P", palette=palette,
                                      read_as=dict(bits=8, spp=1, photometric=3, extras=None))], compression=comp)
    # JPEG.
    for q in (40, 90):
        pil(f"pil-jpeg-rgb8-q{q}", [F(61, 47, 3, 8, mode="RGB")], compression="jpeg", quality=q, truth="readers")
        pil(f"pil-jpeg-grey8-q{q}", [F(61, 47, 1, 8, mode="L")], compression="jpeg", quality=q, truth="readers")
    # Strips of chosen height.
    for rps in (1, 5, 16):
        pil(f"pil-lzw-rgb8-rps{rps}", [F(61, 47, 3, 8, mode="RGB")], compression="tiff_lzw", tiffinfo={278: rps})
    pil("pil-deflate-rgb8-rps7", [F(61, 47, 3, 8, mode="RGB")], compression="tiff_adobe_deflate", tiffinfo={278: 7})
    # Noise.
    pil("pil-lzw-noise-rgb8", [F(100, 60, 3, 8, "noise", mode="RGB")], compression="tiff_lzw")
    pil("pil-packbits-noise-l", [F(100, 60, 1, 8, "noise", mode="L")], compression="packbits")
    # Pages.
    pil("pil-pages-lzw", [F(61, 47, 3, 8, mode="RGB"), F(30, 20, 1, 8, "ramp", mode="L"), F(45, 33, 3, 8, "noise", mode="RGB")],
        compression="tiff_lzw")
    pil("pil-pages-g4", [F(200, 50, 1, 1, "page", mode="1"), F(200, 50, 1, 1, "noise", mode="1"),
                         F(200, 50, 1, 1, "stripes", mode="1")], compression="group4")
    pil("pil-pages-mixed", [F(40, 30, 1, 8, mode="L"), F(40, 30, 4, 8, mode="RGBA"), F(40, 30, 2, 8, mode="LA")],
        compression="tiff_adobe_deflate")
    # Metadata.
    pil("pil-dpi", [F(31, 17, 3, 8, mode="RGB")], compression="tiff_lzw", meta={"dpi": (200, 100, "PixelsPerInch")})
    pil("pil-dpi-cm", [F(31, 17, 3, 8, mode="RGB")], compression="tiff_lzw",
        meta={"dpi": (100, 100, "PixelsPerCentimeter")})
    pil("pil-orient-6", [F(31, 17, 3, 8, mode="RGB")], compression="tiff_lzw", meta={"orientation": "RightTop"})
    pil("pil-icc", [F(31, 17, 3, 8, mode="RGB")], compression="tiff_lzw", meta={"icc": True})
    pil("pil-everything", [F(31, 17, 1, 8, mode="L")], compression="tiff_adobe_deflate",
        meta={"icc": True, "orientation": "BottomRight", "dpi": (300, 300, "PixelsPerInch")})
    # Refused.
    for comp in ("lzma", "zstd"):
        pil(f"pil-refuse-{comp}", [F(61, 47, 3, 8, mode="RGB")], compression=comp, refuses=UNSUPPORTED)
    return out
