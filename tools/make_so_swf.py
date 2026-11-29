"""Builds an AS2 (AVM1) SWF that paints RED on first run and GREEN once its
SharedObject has been saved. Proves Flash->storage persistence end to end."""
import struct, sys

def s(x): return b'\x00' + x.encode() + b'\x00'          # push string
def i(n): return b'\x07' + struct.pack('<i', n)          # push int32
def push(*items): 
    body = b''.join(items)
    return b'\x96' + struct.pack('<H', len(body)) + body
GETVAR, SETVAR, GETMEM, SETMEM, CALLM, POP = b'\x1c', b'\x1d', b'\x4e', b'\x4f', b'\x52', b'\x17'

def call(obj_expr, method, args):   # args: list of byte-sequences pushing each arg
    out = b''
    for a in reversed(args): out += a
    out += push(i(len(args)))
    out += obj_expr + push(s(method)) + CALLM + POP
    return out
def getv(name): return push(s(name)) + GETVAR
def pushv(name): return push(s(name)) + GETVAR   # value expression

code = b''
code += push(s('col'), i(0xFF0000)) + SETVAR
# if (so.data.count) col = green
code += push(s('so')) + push(s('t')) + push(i(1)) + getv('SharedObject') + push(s('getLocal')) + CALLM + SETVAR
cond = getv('so') + push(s('data')) + GETMEM + push(s('count')) + GETMEM
green = push(s('col'), i(0x00FF00)) + SETVAR
code += cond + b'\x9d' + struct.pack('<Hh', 2, 5) + b'\x99' + struct.pack('<Hh', 2, len(green)) + green
# so.data.count = 1; so.flush()
code += getv('so') + push(s('data')) + GETMEM + push(s('count'), i(1)) + SETMEM
code += push(i(0)) + getv('so') + push(s('flush')) + CALLM + POP
# draw
code += push(i(1), s('m'), i(2)) + getv('_root') + push(s('createEmptyMovieClip')) + CALLM + POP
code += push(s('col')) + GETVAR + push(i(1)) + getv('m') + push(s('beginFill')) + CALLM + POP
def mv(x, y, name): return push(i(y), i(x), i(2)) + getv('m') + push(s(name)) + CALLM + POP
code += mv(0, 0, 'moveTo') + mv(300, 0, 'lineTo') + mv(300, 200, 'lineTo') + mv(0, 200, 'lineTo') + mv(0, 0, 'lineTo')
code += push(i(0)) + getv('m') + push(s('endFill')) + CALLM + POP
code += b'\x00'

def rect(xmax, ymax):
    bits = format(15, '05b') + ''.join(format(v, '015b') for v in (0, xmax, 0, ymax))
    bits += '0' * (-len(bits) % 8)
    return int(bits, 2).to_bytes(len(bits) // 8, 'big')
def tag(t, body): return struct.pack('<H', (t << 6) | 0x3f) + struct.pack('<I', len(body)) + body
body = rect(6000, 4000) + struct.pack('<HH', 12 << 8, 1)
body += tag(9, bytes([0xff, 0xff, 0xff]))   # white background
body += tag(12, code)                       # DoAction
body += struct.pack('<H', 1 << 6) + struct.pack('<H', 0)
open(sys.argv[1], 'wb').write(b'FWS' + bytes([8]) + struct.pack('<I', 8 + len(body)) + body)
