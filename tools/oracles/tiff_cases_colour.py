"""TIFF corpus, part 2: colour, alpha, the horizontal predictor, separate planes, tiles, and files that
hold every sample value."""
import tiffw as T
from tiff_cases_basic import COMPRESSIONS, colour_map, order_of

RGB = dict(spp=3, photometric=2)
BYTE_CODERS = ("raw", "packbits", "lzw", "deflate")


def register(c):
    colour(c)
    alpha(c)
    predictors(c)
    planes(c)
    tiles(c)
    every_value(c)
    same_picture(c)


def le(order):
    return "le" if order == "<" else "be"


# ---- colour -----------------------------------------------------------------------------------------------

def colour(c):
    """16-bit colour, in both byte orders and every byte-oriented compression."""
    i = 0
    for cname in BYTE_CODERS:
        for order in "<>":
            c.img(f"rgb16-{cname}-{le(order)}", 29, 13, compression=COMPRESSIONS[cname], rps=5, order=order,
                  bits=16, **RGB)
            i += 1
    c.img("rgb8-noise-lzw", 33, 17, scene="noise", compression=5, rps=6, **RGB)
    c.img("rgb8-noise-packbits-be", 33, 17, scene="noise", compression=32773, rps=6, order=">", **RGB)


# ---- alpha --------------------------------------------------------------------------------------------------

def alpha(c):
    """Alpha as a straight (2), associated (1) or unspecified (0) extra sample, and extra samples
    that are not alpha."""
    kinds = [
        ("la", dict(spp=2, photometric=1, extras=[2])),
        ("la-premultiplied", dict(spp=2, photometric=1, extras=[1])),
        ("la-white-is-zero", dict(spp=2, photometric=0, extras=[2])),
        ("rgba", dict(spp=4, photometric=2, extras=[2])),
        ("rgba-premultiplied", dict(spp=4, photometric=2, extras=[1])),
        ("rgba-unspecified", dict(spp=4, photometric=2, extras=[0])),
        ("rgba-no-extrasamples-tag", dict(spp=4, photometric=2)),
    ]
    i = 0
    for label, kw in kinds:
        for bits in (8, 16):
            for cname in ("raw", "lzw"):
                order = order_of(i)
                i += 1
                c.img(f"alpha-{label}-{bits}-{cname}-{le(order)}", 23, 11, compression=COMPRESSIONS[cname],
                      rps=4, order=order, bits=bits, **kw)
    # More than one extra sample: the first alpha counts, the others are ignored.
    c.img("alpha-two-extras-straight-first", 23, 11, spp=5, photometric=2, extras=[2, 0])
    c.img("alpha-two-extras-straight-second", 23, 11, spp=5, photometric=2, extras=[0, 2])
    c.img("alpha-two-extras-both-alpha", 23, 11, spp=5, photometric=2, extras=[1, 2], compression=5, rps=4)
    c.img("alpha-grey-two-extras", 23, 11, spp=3, photometric=1, extras=[0, 2], compression=32773, rps=4)
    c.img("alpha-opaque-and-clear", 23, 11, scene="stripes", spp=4, photometric=2, extras=[2])
    c.img("extra-samples-five-unspecified", 23, 11, spp=8, photometric=2, extras=[0, 0, 0, 0, 0],
          compression=8, rps=5)


# ---- the predictor ----------------------------------------------------------------------------------------------

def predictors(c):
    """Horizontal differencing for LZW and Deflate, at 8 and 16 bits, with one, three and four
    samples to a pixel (the difference is taken between samples of the same kind)."""
    i = 0
    kinds = [("grey", dict(spp=1, photometric=1)),
             ("rgb", dict(spp=3, photometric=2)),
             ("rgba", dict(spp=4, photometric=2, extras=[2]))]
    for cname in ("lzw", "deflate"):
        for label, kw in kinds:
            for bits in (8, 16):
                order = order_of(i)
                i += 1
                scene = "noise" if i % 2 else "smooth"
                c.img(f"pred-{cname}-{label}-{bits}-{le(order)}", 31, 12, scene=scene, compression=COMPRESSIONS[cname],
                      predictor=2, rps=5, bits=bits, order=order, **kw)
    # Differences that wrap: full swings between neighbours.
    for bits in (8, 16):
        c.img(f"pred-lzw-stripes-{bits}", 40, 6, scene="stripes", compression=5, predictor=2, bits=bits)
        c.img(f"pred-deflate-flat-{bits}", 40, 6, scene="flat", compression=8, predictor=2, bits=bits,
              order=">")
    c.img("pred-lzw-white-is-zero", 31, 12, compression=5, predictor=2, rps=5, photometric=0)
    c.img("pred-lzw-one-column", 1, 12, compression=5, predictor=2, scene="noise")
    c.img("pred-lzw-rgb-one-column", 1, 12, compression=5, predictor=2, scene="noise", **RGB)
    # The tag is there and the compression does not use it: the data is not differenced.
    for cname in ("raw", "packbits"):
        c.img(f"pred-ignored-{cname}", 31, 12, compression=COMPRESSIONS[cname], rps=5,
              extra={T.PREDICTOR: (T.SHORT, [2])}, warn=["tiff.predictor-ignored"])


# ---- separate planes ------------------------------------------------------------------------------------------------

def planes(c):
    i = 0
    for cname in BYTE_CODERS:
        for bits in (8, 16):
            order = order_of(i)
            i += 1
            c.img(f"plane-rgb{bits}-{cname}-{le(order)}", 27, 17, compression=COMPRESSIONS[cname], rps=5,
                  planar=True, bits=bits, order=order, **RGB)
    for cname in ("lzw", "deflate"):
        for bits in (8, 16):
            c.img(f"plane-pred-rgb{bits}-{cname}", 27, 17, compression=COMPRESSIONS[cname], rps=5, planar=True,
                  predictor=2, bits=bits, scene="noise", **RGB)
    c.img("plane-rgba8-raw", 27, 17, planar=True, spp=4, photometric=2, extras=[2], rps=5)
    c.img("plane-rgba8-lzw-premultiplied", 27, 17, planar=True, spp=4, photometric=2, extras=[1], rps=5,
          compression=5)
    c.img("plane-rgb8-one-strip", 27, 17, planar=True, **RGB)
    c.img("plane-grey-is-chunky", 27, 17, planar=True)  # one sample: the tag changes nothing
    c.img("plane-rgb8-one-row-strips", 9, 6, planar=True, rps=1, compression=32773, **RGB)


# ---- tiles --------------------------------------------------------------------------------------------------------------

def tiles(c):
    i = 0
    for cname in BYTE_CODERS:
        for label, kw in [("grey", dict()), ("rgb", RGB)]:
            for tile in [(16, 16), (32, 48)]:
                order = order_of(i)
                i += 1
                c.img(f"tile-{cname}-{label}-{tile[0]}x{tile[1]}-{le(order)}", 50, 37,
                      compression=COMPRESSIONS[cname], tile=tile, order=order, **kw)
    # The image is smaller than a tile, equal to one, or two by two of them.
    c.img("tile-bigger-than-image", 50, 37, tile=(64, 64))
    c.img("tile-equals-image", 64, 48, tile=(64, 48), compression=5)
    c.img("tile-two-by-two", 64, 48, tile=(32, 24), compression=8)
    c.img("tile-zero-padding", 50, 37, tile=(32, 32), compression=5, junk_tiles=False)
    c.img("tile-one-row-of-tiles", 80, 5, tile=(16, 16), compression=32773)
    c.img("tile-one-column-of-tiles", 5, 80, tile=(16, 16), compression=32773)
    c.img("tile-width-not-a-multiple-of-16", 50, 37, tile=(24, 20), compression=5)
    # Tiles with the other layouts and sample sizes.
    for bits in (1, 2, 4):
        c.img(f"tile-bit{bits}", 50, 37, tile=(32, 16), bits=bits, scene="noise", compression=5, order=">")
    c.img("tile-bit1-raw-white-is-zero", 50, 37, tile=(16, 32), bits=1, photometric=0, scene="noise")
    c.img("tile-bit16", 50, 37, tile=(16, 16), bits=16, compression=8)
    c.img("tile-pred-lzw-rgb", 50, 37, tile=(32, 32), compression=5, predictor=2, **RGB)
    c.img("tile-pred-deflate-16", 50, 37, tile=(16, 32), compression=8, predictor=2, bits=16, order=">")
    c.img("tile-planar-rgb", 50, 37, tile=(32, 32), planar=True, compression=5, **RGB)
    c.img("tile-planar-rgb-pred", 50, 37, tile=(16, 16), planar=True, compression=8, predictor=2, **RGB)
    c.img("tile-rgba", 50, 37, tile=(32, 16), compression=5, spp=4, photometric=2, extras=[2])
    c.img("tile-palette8", 50, 37, tile=(32, 32), bits=8, photometric=3, scene="noise", compression=32773,
          colormap=colour_map("tile-palette8", 8, "colour16"))


# ---- every value ------------------------------------------------------------------------------------------------------------

def every_value(c):
    """Pictures in which each sample value of the depth turns up, so that the scaling of every value
    is checked."""
    c.img("every-value-8", 256, 4, scene="ramp")
    c.img("every-value-8-white-is-zero", 256, 4, scene="ramp", photometric=0, compression=32773, rps=2)
    c.img("every-value-16-le", 256, 256, scene="ramp", bits=16, compression=8, predictor=2, rps=64)
    c.img("every-value-16-be", 256, 256, scene="ramp", bits=16, compression=8, predictor=2, rps=64, order=">")
    c.img("every-value-16-white-is-zero", 256, 256, scene="ramp", bits=16, photometric=0, compression=8,
          predictor=2, rps=64)
    c.img("every-value-rgb16", 256, 256, scene="ramp", bits=16, compression=8, predictor=2, rps=64, **RGB)
    c.img("every-value-16-alpha", 256, 256, scene="ramp", bits=16, spp=2, photometric=1, extras=[2],
          compression=8, predictor=2, rps=64)


# ---- one picture, every way of storing it ---------------------------------------------------------------------------------

def same_picture(c):
    """The same samples stored in every way a writer might: strips and tiles, planes, compressions,
    predictors, byte orders. The tests check that all the files of a picture decode to one picture,
    which needs no model."""
    pictures = [
        ("grey8", dict(bits=8), 41, 33),
        ("grey16", dict(bits=16), 41, 33),
        ("rgb8", dict(bits=8, **RGB), 41, 33),
        ("rgb16", dict(bits=16, **RGB), 41, 33),
        ("rgba8", dict(bits=8, spp=4, photometric=2, extras=[2]), 41, 33),
        ("bilevel", dict(bits=1), 41, 33),
    ]
    for label, base, w, h in pictures:
        seed = f"same-{label}"
        chunky = base.get("spp", 1) > 1
        variants = [
            ("raw", dict()),
            ("raw-be", dict(order=">")),
            ("raw-rows", dict(rps=1)),
            ("raw-strips", dict(rps=8)),
            ("packbits", dict(compression=32773, rps=8)),
            ("lzw", dict(compression=5, rps=16)),
            ("lzw-be", dict(compression=5, rps=16, order=">")),
            ("deflate", dict(compression=8, rps=11)),
            ("zip", dict(compression=32946)),
            ("raw-tiles", dict(tile=(16, 16))),
            ("lzw-tiles", dict(tile=(32, 16), compression=5)),
            ("deflate-tiles-be", dict(tile=(16, 48), compression=8, order=">")),
        ]
        if base["bits"] >= 8:
            variants += [
                ("lzw-predictor", dict(compression=5, predictor=2, rps=9)),
                ("deflate-predictor-be", dict(compression=8, predictor=2, order=">")),
                ("lzw-predictor-tiles", dict(compression=5, predictor=2, tile=(16, 16))),
            ]
        if chunky:
            variants += [
                ("raw-planar", dict(planar=True)),
                ("lzw-planar", dict(planar=True, compression=5, rps=7)),
                ("deflate-planar-predictor-be", dict(planar=True, compression=8, predictor=2, order=">")),
                ("raw-planar-tiles", dict(planar=True, tile=(16, 16))),
            ]
        for name, kw in variants:
            c.img(f"same-{label}-{name}", w, h, seed=seed, scene="smooth", **base, **kw)
