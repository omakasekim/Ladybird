"""Kitty animation + relative placement fixture (graphics2): a 160x80 image that alternates red
and blue every 400 ms (a=f frames, a=a playback), a green child placed relative to it (P/Q/H/V),
then an animated GIF as an iTerm2 inline image if a path is given."""
import base64, sys, zlib

W, H = 160, 80


def send(ctl, raw=b""):
    data = base64.standard_b64encode(raw)
    if len(data) <= 4096:
        sys.stdout.write(f"\x1b_G{ctl};{data.decode()}\x1b\\")
        return
    first = True
    while data:
        chunk, data = data[:4096], data[4096:]
        m = 1 if data else 0
        c = f"{ctl},m={m}" if first else f"a=f,m={m}" if ctl.startswith("a=f") else f"m={m}"
        sys.stdout.write(f"\x1b_G{c};{chunk.decode()}\x1b\\")
        first = False


def solid(rgba, w=W, h=H):
    return zlib.compress(bytes(rgba) * (w * h))


send(f"a=T,q=2,i=42,p=1,f=32,o=z,s={W},v={H},C=1", solid([255, 0, 0, 255]))
send(f"a=f,q=2,i=42,f=32,o=z,s={W},v={H},z=400", solid([0, 0, 255, 255]))
send("a=a,q=2,i=42,r=1,z=400")
send("a=a,q=2,i=42,s=3,v=1")
send("a=t,q=2,i=43,f=32,o=z,s=40,v=40", solid([0, 255, 0, 255], 40, 40))
send("a=p,q=2,i=43,p=2,P=42,Q=1,H=30,V=0")
if len(sys.argv) > 1:
    gif = open(sys.argv[1], "rb").read()
    sys.stdout.write("\n" * 6)
    sys.stdout.write(f"\x1b]1337;File=inline=1:{base64.standard_b64encode(gif).decode()}\x07")
sys.stdout.flush()
