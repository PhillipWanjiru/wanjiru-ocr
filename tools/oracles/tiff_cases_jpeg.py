"""TIFF corpus, part 4: JPEG-compressed strips and tiles (Compression 7, TIFF Technical Note 2).

Every strip or tile is a JPEG stream written by jpegw.py. With shared tables the pieces are abbreviated
streams (no DQT, no DHT) and the tables are in the JPEGTables tag, a stream of its own that has only
the tables. The pixels a decoder must return come from jpegw's model of libjpeg-turbo, piece by piece:
each strip or tile is a JPEG image of its own, so chroma is subsampled and upsampled within it.
"""
import numpy as np

import jpegw as J
import tiff_model as M
import tiffw as T
from make_jpeg_corpus import scene_planes

SAMPLING = {"444": (1, 1), "422": (2, 1), "420": (2, 2), "440": (1, 2), "411": (4, 1)}


def quant_tables(quality):
    """The T.81 Annex K tables scaled as libjpeg does for a quality from 1 to 100."""
    scale = 5000 // quality if quality < 50 else 200 - 2 * quality
    return {tq: [max(1, min(255, (v * scale + 50) // 100)) for v in base]
            for tq, base in ((0, J.STD_LUMA), (1, J.STD_CHROMA))}


def universe():
    """Huffman tables that can code every symbol of 8-bit baseline data, so that any strip or tile can
    use them: luminance tables with codes from 2 to 16 bits, chrominance tables that stop at 9."""
    dc = list(range(12))
    ac = [0x00, 0xF0] + [(r << 4) | s for r in range(16) for s in range(1, 11)]
    ac.sort(key=lambda sym: (sym != 0, (sym >> 4) + (sym & 15), sym >> 4))  # EOB, then small and short first
    f_dc = {sym: 1000 - 10 * sym for sym in dc}
    f_ac = {sym: 100000 // (1 + rank) for rank, sym in enumerate(ac)}
    return {(0, 0): J.make_table(f_dc, "skewed"), (1, 0): J.make_table(f_ac, "skewed"),
            (0, 1): J.make_table(f_dc, "short"), (1, 1): J.make_table(f_ac, "short")}


UNIVERSE = universe()


def split_stream(stream):
    """The DQT and DHT segments of a JPEG stream, and the stream without them."""
    assert stream[:2] == b"\xff\xd8"
    i, dqt, dht, rest = 2, b"", b"", bytearray(b"\xff\xd8")
    while True:
        assert stream[i] == 0xFF
        marker = stream[i + 1]
        if marker == 0xDA:
            rest += stream[i:]
            return dqt, dht, bytes(rest)
        n = int.from_bytes(stream[i + 2:i + 4], "big")
        segment = stream[i:i + 2 + n]
        if marker == 0xDB:
            dqt += segment
        elif marker == 0xC4:
            dht += segment
        else:
            rest += segment
        i += 2 + n


def components(space, sampling):
    h, v = SAMPLING[sampling]
    if space == "grey":
        return [(1, 1, 1, 0)], [0], [0]
    if space == "rgb":
        return [(1, 1, 1, 0), (2, 1, 1, 0), (3, 1, 1, 0)], [0, 0, 0], [0, 0, 0]
    return [(1, h, v, 0), (2, 1, 1, 1), (3, 1, 1, 1)], [0, 1, 1], [0, 1, 1]


def piece(planes, comps, dc, ac, quants, restart, space):
    """One strip or tile: its JPEG stream (with every table) and the pixels it decodes to."""
    h, w = planes[0].shape
    geom = J.Geometry(w, h, comps)
    cp = J.component_planes(geom, planes)
    latched = [quants[c[3]] for c in comps]
    coefs = [J.forward_blocks(cp[i], latched[i], geom.pbw[i], geom.pbh[i]) for i in range(len(comps))]
    scan = dict(comps=list(range(len(comps))), ss=0, se=63, ah=0, al=0, dc=dc, ac=ac)
    data = J.encode(geom, coefs, quants, [scan], sof_kind=0, restart=restart, tables=UNIVERSE)
    return data, J.model_pixels(geom, coefs, [np.array(t) for t in latched], space)


def jpeg_file(c, name, w, h, space="ycc", sampling="420", layout=("strips", 16), tables="shared", quality=75,
              restart=0, pad_last=False, order="<", edge="replicate", warn=(), orientation=1,
              witnesses=None, why="", extra=None, drop=(), tail=b""):
    comps, dc, ac = components(space, sampling)
    quants = quant_tables(quality)
    full = scene_planes(w, h, len(comps), name)
    photometric = {"grey": 1, "rgb": 2, "ycc": 6}[space]
    spp = len(comps)
    pieces, pixels = [], np.zeros((h, w) if spp == 1 else (h, w, spp), np.uint8)
    rng = M.rng_for(f"jpeg-pad/{name}")
    if layout[0] == "strips":
        rps = layout[1]
        spec = M.Spec(w, h, spp=spp, photometric=photometric, compression=7, rps=rps)
        for y0 in range(0, h, rps):
            rows = min(rps, h - y0)
            planes = [p[y0:y0 + rows] for p in full]
            if pad_last and rows < rps:
                planes = [np.pad(p, ((0, rps - rows), (0, 0)), mode="edge") for p in planes]
            data, px = piece(planes, comps, dc, ac, quants, restart, space)
            pieces.append(data)
            pixels[y0:y0 + rows] = px[:rows]
    else:
        tw, th = layout[1], layout[2]
        spec = M.Spec(w, h, spp=spp, photometric=photometric, compression=7, tile=(tw, th))
        for y0 in range(0, h, th):
            for x0 in range(0, w, tw):
                planes = []
                for p in full:
                    block = p[y0:y0 + th, x0:x0 + tw]
                    ph, pw = block.shape
                    if edge == "replicate":
                        block = np.pad(block, ((0, th - ph), (0, tw - pw)), mode="edge")
                    else:  # junk below and to the right of the picture
                        junk = rng.integers(0, 256, size=(th, tw)).astype(np.uint8)
                        junk[:ph, :pw] = block
                        block = junk
                    planes.append(block)
                data, px = piece(planes, comps, dc, ac, quants, restart, space)
                pieces.append(data)
                ph, pw = min(th, h - y0), min(tw, w - x0)
                pixels[y0:y0 + ph, x0:x0 + pw] = px[:ph, :pw]
    tags = M.tags_of(spec)
    if photometric == 6:
        tags[T.YCBCR_SUBSAMPLING] = (T.SHORT, list(SAMPLING[sampling]))
        tags[T.YCBCR_POSITIONING] = (T.SHORT, [1])
    if extra:
        tags.update(extra)
    for tag in drop:
        tags.pop(tag, None)
    # Split the tables off.
    split = [split_stream(p) for p in pieces]
    dqt, dht = split[0][0], split[0][1]
    if tables == "shared":
        tag, out = b"\xff\xd8" + dqt + dht + b"\xff\xd9", [s[2] for s in split]
    elif tables == "quant-shared":
        tag = b"\xff\xd8" + dqt + b"\xff\xd9"
        out = [b"\xff\xd8" + s[1] + s[2][2:] for s in split]
    elif tables == "huffman-shared":
        tag = b"\xff\xd8" + dht + b"\xff\xd9"
        out = [b"\xff\xd8" + s[0] + s[2][2:] for s in split]
    elif tables == "none":
        tag, out = None, pieces
    else:
        raise ValueError(tables)
    out = [piece_bytes + tail for piece_bytes in out]  # after the end-of-image marker of every piece
    if tag is not None:
        tags[T.JPEG_TABLES] = (T.UNDEFINED, tag)
    frame = T.Frame(tags, out, tiled=layout[0] == "tiles")
    expect = M.Expect(pixels, orientation, None, None, list(warn), stored=None, spec=spec, tags=tags)
    c.add(name, T.build([frame], order=order), [expect], witnesses, why)


def register(c):
    for sampling in SAMPLING:
        jpeg_file(c, f"jpeg-ycc-{sampling}-strips", 70, 45, sampling=sampling, layout=("strips", 32 if sampling == "411" else 16))
        jpeg_file(c, f"jpeg-ycc-{sampling}-tiles", 70, 45, sampling=sampling, layout=("tiles", 32, 32))
        jpeg_file(c, f"jpeg-ycc-{sampling}-self-contained", 70, 45, sampling=sampling, tables="none",
                  layout=("strips", 32 if sampling == "411" else 16), order=">")
    for space in ("grey", "rgb"):
        jpeg_file(c, f"jpeg-{space}-strips", 70, 45, space=space, layout=("strips", 8))
        jpeg_file(c, f"jpeg-{space}-tiles", 70, 45, space=space, layout=("tiles", 16, 16))
        jpeg_file(c, f"jpeg-{space}-self-contained", 70, 45, space=space, tables="none", layout=("strips", 16))
        jpeg_file(c, f"jpeg-{space}-one-strip", 31, 17, space=space, layout=("strips", 17))
    for tables in ("quant-shared", "huffman-shared"):
        jpeg_file(c, f"jpeg-ycc-420-{tables}", 70, 45, tables=tables)
        jpeg_file(c, f"jpeg-grey-{tables}", 70, 45, space="grey", tables=tables, layout=("strips", 8))
    for restart in (1, 3, 7):
        jpeg_file(c, f"jpeg-ycc-420-restart-{restart}", 70, 45, restart=restart)
    for quality in (10, 50, 95):
        jpeg_file(c, f"jpeg-ycc-420-quality-{quality}", 70, 45, quality=quality)
    jpeg_file(c, "jpeg-ycc-420-padded-last-strip", 70, 45, pad_last=True)
    # The Predictor tag means nothing to JPEG: the pixels are the JPEG's own, and the tag is reported.
    jpeg_file(c, "jpeg-grey-predictor-ignored", 70, 45, space="grey", layout=("strips", 8),
              extra={T.PREDICTOR: (T.SHORT, [2])}, warn=["tiff.predictor-ignored"])
    jpeg_file(c, "jpeg-ycc-420-predictor-ignored", 70, 45, extra={T.PREDICTOR: (T.SHORT, [2])},
              warn=["tiff.predictor-ignored"])
    jpeg_file(c, "jpeg-ycc-420-tiles-junk-edge", 70, 45, layout=("tiles", 32, 32), edge="junk")
    # Bytes after the end-of-image marker of a piece are the JPEG decoder's one warning, given once for the frame
    # however many pieces carry it (six strips here, six tiles there).
    jpeg_file(c, "jpeg-grey-strips-trailing-data", 70, 45, space="grey", layout=("strips", 8), tail=b"\x00",
              warn=["jpeg.trailing-data"])
    jpeg_file(c, "jpeg-ycc-420-tiles-trailing-data", 70, 45, layout=("tiles", 32, 32), tail=b"junk",
              warn=["jpeg.trailing-data"])
    jpeg_file(c, "jpeg-ycc-420-tiles-48x16", 70, 45, layout=("tiles", 48, 16), order=">")
    jpeg_file(c, "jpeg-ycc-444-tiles-16x16", 33, 21, sampling="444", layout=("tiles", 16, 16))
    jpeg_file(c, "jpeg-ycc-420-tile-bigger-than-image", 40, 30, layout=("tiles", 64, 64))
    jpeg_file(c, "jpeg-ycc-420-one-pixel", 1, 1, layout=("strips", 16))
    jpeg_file(c, "jpeg-grey-one-pixel", 1, 1, space="grey", layout=("strips", 8))
    jpeg_file(c, "jpeg-ycc-420-big", 160, 120, layout=("strips", 32), quality=85)
    jpeg_file(c, "jpeg-ycc-420-no-subsampling-tag", 70, 45, drop=[T.YCBCR_SUBSAMPLING, T.YCBCR_POSITIONING])
