#!/usr/bin/env python3
"""The DEFLATE/zlib differential corpus for crates/wanjiru-codecs/src/inflate.rs.

Python's zlib (the C library) is the oracle. Three kinds of input are written to
crates/wanjiru-codecs/tests/corpora/deflate/:

  streams.bin / streams.tsv   streams to decode, each with zlib's verdict: the SHA-256 of the output
                              and the number of input bytes the stream occupied, or `err`
    base-*     real zlib output at several levels, strategies, window sizes and memory levels
    rand-*     structured random raw streams from the generator below: random block types, random
               dynamic headers (valid, incomplete, over-subscribed, empty, single-code, with and
               without an end-of-block code), random symbol sequences with valid and invalid
               distances. zlib decides what is valid.
  mutations.tsv               for each base stream, the verdicts of 256 damaged copies. The damage is a
                              function of the seed alone (`mutate`), re-implemented in the Rust test, so
                              no damaged stream is stored.

Usage: make_deflate_corpus.py [--check]   (--check regenerates in memory and compares with the files)
"""
import hashlib
import os
import sys
import zlib

MASK = (1 << 64) - 1
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "..", "crates", "wanjiru-codecs", "tests", "corpora", "deflate")
MUTATIONS_PER_STREAM = 256


class SplitMix64:
    def __init__(self, seed):
        self.state = seed & MASK

    def next(self):
        self.state = (self.state + 0x9E3779B97F4A7C15) & MASK
        z = self.state
        z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK
        z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK
        return z ^ (z >> 31)

    def below(self, n):
        return self.next() % n

    def chance(self, percent):
        return self.below(100) < percent


# ------------------------------------------------------------------ the damage (mirrored in Rust)
def mutate(data, seed):
    rng = SplitMix64(seed)
    data = bytearray(data)
    n = len(data)
    if n == 0:
        return bytes(data)
    kind = rng.next() % 6
    if kind == 0:
        pos = rng.next() % n
        bit = rng.next() % 8
        data[pos] ^= 1 << bit
    elif kind == 1:
        pos = rng.next() % n
        val = rng.next() % 256
        data[pos] = val
    elif kind == 2:
        cut = rng.next() % n
        data = data[:cut]
    elif kind == 3:
        pos = rng.next() % n
        del data[pos]
    elif kind == 4:
        pos = rng.next() % (n + 1)
        val = rng.next() % 256
        data.insert(pos, val)
    else:
        k = 1 + rng.next() % 4
        for _ in range(k):
            pos = rng.next() % n
            bit = rng.next() % 8
            data[pos] ^= 1 << bit
    return bytes(data)


# ------------------------------------------------------------------ the verdict
def verdict(data, raw):
    """`err`, or (sha256 hex of the output, bytes of `data` the stream occupied)."""
    try:
        d = zlib.decompressobj(-15 if raw else 15)
        out = d.decompress(data)
        if not d.eof:
            return None
        return hashlib.sha256(out).hexdigest(), len(data) - len(d.unused_data)
    except zlib.error:
        return None


# ------------------------------------------------------------------ inputs
def words(rng, count):
    vocab = []
    for _ in range(count):
        n = 2 + rng.below(8)
        vocab.append(bytes(97 + rng.below(26) for _ in range(n)))
    return vocab


def text(n, seed):
    rng = SplitMix64(seed)
    vocab = words(rng, 200)
    out = bytearray()
    while len(out) < n:
        out += vocab[rng.below(len(vocab))]
        out += b" " if rng.below(12) else b".\n"
    return bytes(out[:n])


def noise(n, seed):
    rng = SplitMix64(seed)
    return bytes(rng.next() & 255 for _ in range(n))


def rows(n, seed):
    rng = SplitMix64(seed)
    row = bytearray(rng.next() & 255 for _ in range(1200))
    out = bytearray()
    while len(out) < n:
        for _ in range(36):
            row[rng.below(1200)] = rng.next() & 255
        out += row
    return bytes(out[:n])


def runs(n, seed):
    rng = SplitMix64(seed)
    out = bytearray()
    while len(out) < n:
        out += bytes([rng.next() & 255]) * (1 + rng.below(600))
    return bytes(out[:n])


def mixed(seed):
    return text(9000, seed) + noise(3000, seed + 1) + runs(9000, seed + 2) + rows(12000, seed + 3)


def compress(data, level=6, strategy=zlib.Z_DEFAULT_STRATEGY, wbits=15, mem=8):
    c = zlib.compressobj(level, zlib.DEFLATED, wbits, mem, strategy)
    return c.compress(data) + c.flush()


def base_streams():
    out = []

    def add(name, data, raw=False, **kw):
        wbits = -15 if raw else kw.pop("wbits", 15)
        out.append((name, "raw" if raw else "zlib", compress(data, wbits=wbits, **kw)))

    add("base-empty", b"", level=6)
    add("base-one-byte", b"x", level=6)
    add("base-zeros-64k", bytes(65536), level=9)
    add("base-pattern2", b"ab" * 30000, level=6)
    add("base-pattern3", b"abc" * 20000, level=1)
    add("base-pattern7", b"abcdefg" * 9000, level=9)
    add("base-noise-level0", noise(70000, 1), level=0)
    add("base-noise-level6", noise(5000, 2), level=6)
    t = text(40000, 3)
    add("base-text-l1", t, level=1)
    add("base-text-l6", t, level=6)
    add("base-text-l9", t, level=9)
    add("base-text-filtered", t, level=6, strategy=zlib.Z_FILTERED)
    add("base-text-huffman", t, level=6, strategy=zlib.Z_HUFFMAN_ONLY)
    add("base-text-rle", t, level=6, strategy=zlib.Z_RLE)
    add("base-text-fixed", t, level=6, strategy=zlib.Z_FIXED)
    add("base-rows", rows(120000, 4), level=6)
    add("base-rows-l9", rows(120000, 5), level=9)
    add("base-runs", runs(80000, 6), level=9)
    block = noise(32768, 7)
    add("base-dist32k", block + block, level=9)
    add("base-len258", (b"x" * 258 + b"y") * 60, level=9)
    add("base-window9", text(15000, 8), wbits=9)
    add("base-window12", text(15000, 9), wbits=12)
    add("base-memlevel1", text(20000, 10), mem=1)
    add("base-mixed", mixed(11), level=6)
    for name, data, kw in [
        ("raw-pattern2", b"ab" * 30000, {}),
        ("raw-text-l6", t, {}),
        ("raw-text-fixed", t, {"strategy": zlib.Z_FIXED}),
        ("raw-text-huffman", t, {"strategy": zlib.Z_HUFFMAN_ONLY}),
        ("raw-rows", rows(60000, 12), {}),
        ("raw-runs", runs(40000, 13), {}),
        ("raw-zeros", bytes(30000), {}),
        ("raw-noise-level0", noise(20000, 14), {"level": 0}),
    ]:
        add(name, data, raw=True, **kw)
    return out


# ------------------------------------------------------------------ a random DEFLATE writer
class BitWriter:
    def __init__(self):
        self.out = bytearray()
        self.acc = 0
        self.n = 0

    def put(self, value, nbits):
        self.acc |= (value & ((1 << nbits) - 1)) << self.n
        self.n += nbits
        while self.n >= 8:
            self.out.append(self.acc & 255)
            self.acc >>= 8
            self.n -= 8

    def put_code(self, code, length):
        rev = 0
        for i in range(length):
            if code >> i & 1:
                rev |= 1 << (length - 1 - i)
        self.put(rev, length)

    def align(self):
        if self.n:
            self.out.append(self.acc & 255)
            self.acc = 0
            self.n = 0


def canonical(lengths):
    """Canonical codes of `lengths`: symbol -> (code, length)."""
    count = [0] * 16
    for l in lengths:
        count[l] += 1
    count[0] = 0
    code = 0
    next_code = [0] * 17
    for bits in range(1, 16):
        code = (code + count[bits - 1]) << 1
        next_code[bits] = code
    codes = {}
    for sym, l in enumerate(lengths):
        if l:
            codes[sym] = (next_code[l], l)
            next_code[l] += 1
    return codes


def random_lengths(rng, nsyms, max_len, k, must=()):
    """Lengths of a complete prefix code over k distinct symbols (always including `must`)."""
    k = max(1, min(k, nsyms))
    chosen = set(must)
    while len(chosen) < k:
        chosen.add(rng.below(nsyms))
    chosen = sorted(chosen)
    if len(chosen) == 1:
        depths = [1]
    else:
        depths = [0]
        while len(depths) < len(chosen):
            candidates = [i for i, d in enumerate(depths) if d < max_len]
            if not candidates:
                break
            i = candidates[rng.below(len(candidates))]
            d = depths.pop(i)
            depths += [d + 1, d + 1]
        chosen = chosen[: len(depths)]
    # shuffle which symbol gets which depth
    order = list(range(len(depths)))
    for i in range(len(order) - 1, 0, -1):
        j = rng.below(i + 1)
        order[i], order[j] = order[j], order[i]
    lengths = [0] * nsyms
    for sym, o in zip(chosen, order):
        lengths[sym] = depths[o]
    return lengths


def damage(rng, lengths, max_len):
    """Sometimes make a valid set of lengths invalid, or empty, or a single code."""
    roll = rng.below(100)
    used = [i for i, l in enumerate(lengths) if l]
    lengths = list(lengths)
    if roll < 78 or not used:
        return lengths
    if roll < 86:  # incomplete
        i = used[rng.below(len(used))]
        if lengths[i] < max_len:
            lengths[i] += 1
    elif roll < 94:  # over-subscribed
        i = used[rng.below(len(used))]
        if lengths[i] > 1:
            lengths[i] -= 1
        else:
            j = rng.below(len(lengths))
            lengths[j] = max(lengths[j], 1)
    elif roll < 97:  # a single code
        lengths = [0] * len(lengths)
        lengths[used[0]] = 1
    else:  # no codes
        lengths = [0] * len(lengths)
    return lengths


LEN_BASE = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258]
LEN_EXTRA = [0] * 8 + [1] * 4 + [2] * 4 + [3] * 4 + [4] * 4 + [5] * 4 + [0]
DIST_EXTRA = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13]
CL_ORDER = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15]


def write_tokens(w, rng, lit_codes, dist_codes, count):
    lit_syms = [s for s in lit_codes if s < 256]
    len_syms = [s for s in lit_codes if 257 <= s <= 285]
    dist_syms = sorted(dist_codes)
    for t in range(count):
        roll = rng.below(100)
        if t < 24 or roll < 62 or not (len_syms and dist_syms):
            if not lit_syms:
                break
            s = lit_syms[rng.below(len(lit_syms))]
            w.put_code(*lit_codes[s])
        else:
            s = len_syms[rng.below(len(len_syms))]
            w.put_code(*lit_codes[s])
            w.put(rng.below(1 << LEN_EXTRA[s - 257]) if LEN_EXTRA[s - 257] else 0, LEN_EXTRA[s - 257])
            small = [d for d in dist_syms if d < 10] if rng.below(100) < 90 else dist_syms
            d = (small or dist_syms)[rng.below(len(small or dist_syms))]
            w.put_code(*dist_codes[d])
            extra = DIST_EXTRA[d] if d < 30 else 0  # symbols 30 and 31 do not exist; zlib refuses them
            w.put(rng.below(1 << extra) if extra else 0, extra)
    if 256 in lit_codes:
        w.put_code(*lit_codes[256])


def stored_block(w, rng, final):
    w.put(final, 1)
    w.put(0, 2)
    w.align()
    n = rng.below(300)
    nlen = (~n) & 0xFFFF if rng.below(100) < 94 else rng.below(65536)
    w.out += n.to_bytes(2, "little") + nlen.to_bytes(2, "little")
    w.out += bytes(rng.below(256) for _ in range(n))


FIXED_LIT = [8] * 144 + [9] * 112 + [7] * 24 + [8] * 8


def fixed_block(w, rng, final):
    w.put(final, 1)
    w.put(1, 2)
    lit = canonical(FIXED_LIT)
    dist = {d: (d, 5) for d in range(30)}
    write_tokens(w, rng, {s: lit[s] for s in list(range(0, 256)) + list(range(256, 286))}, dist, rng.below(120))


def dynamic_block(w, rng, final):
    hlit = 257 + rng.below(30)
    hdist = 1 + rng.below(30)
    if rng.below(100) < 4:  # a header field beyond what the format allows (286 lengths, 30 distances)
        if rng.below(2):
            hlit = 287 + rng.below(2)
        else:
            hdist = 31 + rng.below(2)
    k_lit = 3 + rng.below(min(hlit - 2, 70))
    k_dist = 1 + rng.below(min(hdist, 20))
    lit_good = random_lengths(rng, hlit, 15, k_lit, must=() if rng.below(100) < 3 else (256,))
    dist_good = random_lengths(rng, hdist, 15, k_dist)
    lit_hdr = damage(rng, lit_good, 15)
    dist_hdr = damage(rng, dist_good, 15)
    lengths = lit_hdr + dist_hdr
    # run-length encode the lengths
    items = []  # (symbol, extra value, extra bits)
    i = 0
    while i < len(lengths):
        run = 1
        while i + run < len(lengths) and lengths[i + run] == lengths[i]:
            run += 1
        v = lengths[i]
        if v == 0 and run >= 3 and rng.below(100) < 85:
            if run >= 11 and rng.below(100) < 80:
                r = min(run, 138)
                items.append((18, r - 11, 7))
            else:
                r = min(run, 10)
                items.append((17, r - 3, 3))
            i += r
        elif v != 0 and run >= 4 and rng.below(100) < 85:
            items.append((v, 0, 0))
            r = min(run - 1, 6)
            items.append((16, r - 3, 2))
            i += 1 + r
        else:
            items.append((v, 0, 0))
            i += 1
    if rng.below(100) < 2:  # a repeat with nothing to repeat
        items.insert(0, (16, 0, 2))
    used_cl = sorted({s for s, _, _ in items})
    cl_good = random_lengths(rng, 19, 7, len(used_cl), must=used_cl[:1])
    # the code-length code must cover exactly the symbols used: build it over them
    cl_lengths = [0] * 19
    sub = random_lengths(rng, len(used_cl), 7, len(used_cl))
    for sym, l in zip(used_cl, sub):
        cl_lengths[sym] = l
    cl_hdr = damage(rng, cl_lengths, 7) if rng.below(100) < 15 else cl_lengths
    cl_codes = canonical(cl_lengths)
    hclen = 4
    for idx, sym in enumerate(CL_ORDER):
        if cl_hdr[sym]:
            hclen = max(hclen, idx + 1)
    w.put(final, 1)
    w.put(2, 2)
    w.put(hlit - 257, 5)
    w.put(hdist - 1, 5)
    w.put(hclen - 4, 4)
    for sym in CL_ORDER[:hclen]:
        w.put(cl_hdr[sym], 3)
    for sym, extra, bits in items:
        if sym in cl_codes:
            w.put_code(*cl_codes[sym])
        w.put(extra, bits)
    lit_codes = canonical(lit_good)
    dist_codes = canonical(dist_good)
    write_tokens(w, rng, lit_codes, dist_codes, rng.below(200))


def random_stream(seed):
    rng = SplitMix64(seed)
    w = BitWriter()
    blocks = 1 + rng.below(4)
    for b in range(blocks):
        final = 1 if (b == blocks - 1 and rng.below(100) < 95) else 0
        roll = rng.below(100)
        if roll < 20:
            stored_block(w, rng, final)
        elif roll < 40:
            fixed_block(w, rng, final)
        elif roll < 99:
            dynamic_block(w, rng, final)
        else:
            w.put(final, 1)
            w.put(3, 2)
    w.align()
    data = bytes(w.out)
    tail = rng.below(100)
    if tail < 8 and len(data) > 1:
        data = data[: rng.below(len(data))]
    elif tail < 16:
        data += bytes(rng.below(256) for _ in range(1 + rng.below(8)))
    return data


# ------------------------------------------------------------------ writing
def build():
    streams = base_streams()
    for seed in range(1, 1201):
        streams.append((f"rand-{seed:04d}", "raw", random_stream(seed)))
    blob = bytearray()
    lines = []
    for name, wrap, data in streams:
        v = verdict(data, wrap == "raw")
        outcome = "err" if v is None else f"ok:{v[0]}:{v[1]}"
        lines.append(f"{name}\t{wrap}\t{len(blob)}\t{len(data)}\t{outcome}\n")
        blob += data
    mutation_lines = []
    for name, wrap, data in streams:
        if not name.startswith("base-") and not name.startswith("raw-"):
            continue
        cells = []
        for seed in range(MUTATIONS_PER_STREAM):
            v = verdict(mutate(data, seed), wrap == "raw")
            cells.append("E" if v is None else f"{v[0][:8]}:{v[1]}")
        mutation_lines.append(f"{name}\t{wrap}\t{' '.join(cells)}\n")
    return bytes(blob), "".join(lines), "".join(mutation_lines)


def main():
    blob, streams_tsv, mutations_tsv = build()
    files = {"streams.bin": blob, "streams.tsv": streams_tsv.encode(), "mutations.tsv": mutations_tsv.encode()}
    if "--check" in sys.argv:
        bad = False
        for name, content in files.items():
            path = os.path.join(OUT, name)
            if not os.path.exists(path) or open(path, "rb").read() != content:
                print(f"{name}: differs from the committed file")
                bad = True
        sys.exit(1 if bad else 0)
    os.makedirs(OUT, exist_ok=True)
    for name, content in files.items():
        with open(os.path.join(OUT, name), "wb") as f:
            f.write(content)
    ok = sum(1 for l in streams_tsv.splitlines() if "\tok:" in l)
    total = len(streams_tsv.splitlines())
    print(f"streams.bin {len(blob)} bytes, {total} streams ({ok} decode, {total - ok} do not)")
    cells = [c for l in mutations_tsv.splitlines() for c in l.split("\t")[2].split()]
    print(f"mutations.tsv {len(cells)} damaged streams ({sum(1 for c in cells if c != 'E')} still decode)")


if __name__ == "__main__":
    main()
