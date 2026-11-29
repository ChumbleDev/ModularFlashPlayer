"""Writes a minimal SWF (solid colour background) for smoke tests."""
import struct, sys
def rect(xmax, ymax):
    n = 15
    bits = format(n, '05b') + ''.join(format(v, '015b') for v in (0, xmax, 0, ymax))
    bits += '0' * (-len(bits) % 8)
    return int(bits, 2).to_bytes(len(bits) // 8, 'big')
body = rect(300 * 20, 200 * 20) + struct.pack('<HH', 12 << 8, 1)
body += struct.pack('<HBBB', (9 << 6) | 3, 0x20, 0x80, 0xE0)   # SetBackgroundColor
body += struct.pack('<H', 1 << 6)                              # ShowFrame
body += struct.pack('<H', 0)                                   # End
swf = b'FWS' + bytes([9]) + struct.pack('<I', 8 + len(body)) + body
open(sys.argv[1] if len(sys.argv) > 1 else 'samples/solid.swf', 'wb').write(swf)
