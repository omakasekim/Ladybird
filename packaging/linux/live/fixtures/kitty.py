"""Print a PNG with the kitty graphics protocol (direct transmission, chunked)."""
import base64, sys
data = base64.standard_b64encode(open(sys.argv[1], "rb").read())
first = True
while data:
    chunk, data = data[:4096], data[4096:]
    m = 1 if data else 0
    ctl = f"a=T,f=100,m={m}" if first else f"m={m}"
    sys.stdout.write(f"\x1b_G{ctl};{chunk.decode()}\x1b\\")
    first = False
sys.stdout.flush()
