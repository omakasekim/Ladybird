#!/usr/bin/env python3
"""A keyboard and a mouse for a Wayland compositor that has none (sway without a screen).

Reads one command per line from stdin and says "ok" when its events are sent:

    key ctrl+shift+v Return    presses and releases one after the other
    type TEXT                  characters of a US keyboard
    move X Y                   the mouse goes there, in pixels of the output given as WIDTHxHEIGHT
    down, up                   its left button
    wheel N                    N steps down, or up if negative
    compose TEXT               what an input method does: shows the last character, then commits all of them

It speaks the wire protocol itself: zwp_virtual_keyboard_v1 with the keymap of a US keyboard (from xkbcli),
zwlr_virtual_pointer_v1 and zwp_input_method_v2. All three are there as long as the program runs, like real devices
that stay plugged in and an input method that starts with the desktop.
"""

import os
import select
import socket
import struct
import subprocess
import sys
import tempfile
import time

# Key codes of the kernel (linux/input-event-codes.h) in the order of the keys, without and with shift.
ROWS = [
    (2, "1234567890-=", "!@#$%^&*()_+"),
    (16, "qwertyuiop[]", "QWERTYUIOP{}"),
    (30, "asdfghjkl;'`", 'ASDFGHJKL:"~'),
    (43, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
    (57, " ", " "),
]
NAMED = {
    "Escape": 1, "BackSpace": 14, "Tab": 15, "Return": 28, "space": 57, "Up": 103, "Left": 105, "Right": 106,
    "Down": 108, "minus": 12, "equal": 13, "comma": 51, "period": 52,
}
# The key, and its bit in the state that xkb keeps.
MODIFIERS = {"shift": (42, 1), "ctrl": (29, 4), "alt": (56, 8), "super": (125, 64)}
LEFT_BUTTON = 0x110


def key_of(char):
    for first, plain, shifted in ROWS:
        if char in plain:
            return first + plain.index(char), False
        if char in shifted:
            return first + shifted.index(char), True
    raise ValueError(f"no key for {char!r}")


def text(s):
    """A string as the protocol wants it: length with the final zero, padded to four bytes."""
    b = s.encode() + b"\0"
    return struct.pack("=I", len(b)) + b + b"\0" * (-len(b) % 4)


class Devices:
    def __init__(self, width, height):
        self.size = (width, height)
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.socket.connect(os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]))
        self.last = 1
        self.rest = b""
        self.globals = {}
        # The input method, and how often the compositor has told it how things stand: its answers name that number.
        self.method, self.told = None, 0
        self.registry = self.new()
        self.send(1, 1, struct.pack("=I", self.registry))
        self.settle()
        seat = self.bind("wl_seat", 1)
        keyboards = self.bind("zwp_virtual_keyboard_manager_v1", 1)
        pointers = self.bind("zwlr_virtual_pointer_manager_v1", 1)
        self.keyboard, self.pointer = self.new(), self.new()
        self.send(keyboards, 0, struct.pack("=II", seat, self.keyboard))
        self.send(pointers, 0, struct.pack("=II", seat, self.pointer))
        methods = self.bind("zwp_input_method_manager_v2", 1)
        self.method = self.new()
        self.send(methods, 0, struct.pack("=II", seat, self.method))
        keymap = subprocess.run(["xkbcli", "compile-keymap", "--layout", "us"], check=True, capture_output=True).stdout
        with tempfile.TemporaryFile() as f:
            f.write(keymap + b"\0")
            f.flush()
            # Format 1 is a keymap as text.
            self.send(self.keyboard, 0, struct.pack("=II", 1, len(keymap) + 1), [f.fileno()])
        self.settle()

    def new(self):
        self.last += 1
        return self.last

    def bind(self, interface, version):
        if interface not in self.globals:
            sys.exit(f"the compositor has no {interface}")
        id = self.new()
        name = struct.pack("=I", self.globals[interface])
        self.send(self.registry, 0, name + text(interface) + struct.pack("=II", version, id))
        return id

    def send(self, id, opcode, body=b"", fds=()):
        message = struct.pack("=II", id, (len(body) + 8) << 16 | opcode) + body
        if fds:
            socket.send_fds(self.socket, [message], list(fds))
        else:
            self.socket.sendall(message)

    def settle(self):
        """Waits until the compositor has done everything it was sent."""
        done = self.new()
        self.send(1, 0, struct.pack("=I", done))
        while not self.read(done):
            select.select([self.socket], [], [], 10)

    def read(self, awaited):
        """Reads the events that are there. True if the one of `awaited` was among them."""
        data = self.socket.recv(65536)
        if not data:
            sys.exit("the compositor has closed the connection")
        self.rest += data
        seen = False
        while len(self.rest) >= 8:
            id, word = struct.unpack("=II", self.rest[:8])
            size, opcode = word >> 16, word & 0xFFFF
            if len(self.rest) < size:
                break
            body, self.rest = self.rest[8:size], self.rest[size:]
            if id == 1 and opcode == 0:
                sys.exit(f"protocol error: {body[12:].rstrip(bytes(1)).decode(errors='replace')}")
            if id == self.registry and opcode == 0:
                name, length = struct.unpack("=II", body[:8])
                self.globals[body[8 : 8 + length - 1].decode()] = name
            if id == self.method and opcode == 5:
                self.told += 1
            elif id == self.method and opcode == 6:
                sys.exit("there is another input method")
            seen = seen or id == awaited
        return seen

    @staticmethod
    def now():
        return int(time.monotonic() * 1000) & 0xFFFFFFFF

    def press(self, code, modifiers=()):
        held = 0
        for m in modifiers:
            held |= MODIFIERS[m][1]
            self.send(self.keyboard, 1, struct.pack("=III", self.now(), MODIFIERS[m][0], 1))
            self.send(self.keyboard, 2, struct.pack("=IIII", held, 0, 0, 0))
        for down in (1, 0):
            self.send(self.keyboard, 1, struct.pack("=III", self.now(), code, down))
            time.sleep(0.008)
        for m in reversed(modifiers):
            held &= ~MODIFIERS[m][1]
            self.send(self.keyboard, 1, struct.pack("=III", self.now(), MODIFIERS[m][0], 0))
            self.send(self.keyboard, 2, struct.pack("=IIII", held, 0, 0, 0))

    def key(self, chord):
        *modifiers, name = chord.split("+")
        code = NAMED[name] if name in NAMED else key_of(name)[0]
        self.press(code, modifiers)

    def type(self, s):
        for char in s:
            code, shift = key_of(char)
            self.press(code, ("shift",) if shift else ())
            time.sleep(0.012)

    def move(self, x, y):
        self.send(self.pointer, 1, struct.pack("=IIIII", self.now(), x, y, *self.size))
        self.send(self.pointer, 4)

    def button(self, down):
        self.send(self.pointer, 2, struct.pack("=III", self.now(), LEFT_BUTTON, down))
        self.send(self.pointer, 4)

    def wheel(self, steps):
        for _ in range(abs(steps)):
            # A wheel (0), and a whole step of it. 15 is what a step is worth to programs that count in pixels, as a
            # fixed-point number with 8 bits behind the point.
            down = 1 if steps > 0 else -1
            self.send(self.pointer, 5, struct.pack("=I", 0))
            self.send(self.pointer, 7, struct.pack("=IIii", self.now(), 0, down * 15 << 8, down))
            self.send(self.pointer, 4)
            time.sleep(0.02)

    def compose(self, s):
        self.settle()
        self.send(self.method, 1, text(s[-1]) + struct.pack("=ii", 0, 0))
        self.send(self.method, 3, struct.pack("=I", self.told))
        time.sleep(0.1)
        self.settle()
        self.send(self.method, 0, text(s))
        self.send(self.method, 3, struct.pack("=I", self.told))

    def do(self, line):
        command, _, rest = line.partition(" ")
        if command == "key":
            for chord in rest.split():
                self.key(chord)
                time.sleep(0.06)
        elif command == "type":
            self.type(rest)
        elif command == "move":
            self.move(*map(int, rest.split()))
        elif command in ("down", "up"):
            self.button(int(command == "down"))
        elif command == "wheel":
            self.wheel(int(rest))
        elif command == "compose":
            self.compose(rest)
        else:
            raise ValueError(f"unknown command {command!r}")
        time.sleep(0.03)
        self.settle()


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    devices = Devices(*map(int, sys.argv[1].split("x")))
    print("ok", flush=True)
    for line in sys.stdin:
        devices.do(line.rstrip("\n"))
        print("ok", flush=True)


if __name__ == "__main__":
    main()
