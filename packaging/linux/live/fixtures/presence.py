"""Hold a second client on the Unix socket with a presence name and focus, until killed."""
import json, socket, struct, sys, time
path, name, focus = sys.argv[1], sys.argv[2], sys.argv[3]
s = socket.socket(socket.AF_UNIX)
s.connect(path)
body = json.dumps({"id": 1, "method": "presence.set", "params": {"name": name, "focus": focus}}).encode()
s.sendall(b"J" + struct.pack("<I", len(body)) + body)
s.settimeout(1)
while True:
    try:
        if not s.recv(65536):
            break
    except socket.timeout:
        pass
    time.sleep(0.2)
