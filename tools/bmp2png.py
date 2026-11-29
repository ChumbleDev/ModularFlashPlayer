import struct, sys, zlib
b = open(sys.argv[1], 'rb').read()
off = struct.unpack_from('<I', b, 10)[0]; w, h = struct.unpack_from('<ii', b, 18); h = abs(h)
rows = []
for y in range(h):
    r = bytearray(b'\x00')
    for x in range(w):
        o = off + (y * w + x) * 4
        r += bytes((b[o + 2], b[o + 1], b[o]))
    rows.append(bytes(r))
def ch(t, d): c = struct.pack('>I', len(d)) + t + d; return c + struct.pack('>I', zlib.crc32(t + d))
open(sys.argv[2], 'wb').write(b'\x89PNG\r\n\x1a\n' + ch(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0)) + ch(b'IDAT', zlib.compress(b''.join(rows))) + ch(b'IEND', b''))
