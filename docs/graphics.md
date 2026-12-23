# Terminal graphics

Ladybird panes show images sent with three protocols:

| Protocol | Sequence | Status |
|---|---|---|
| Kitty graphics | APC `ESC _ G <keys> ; <payload> ESC \` | transmit, display, place, delete, query, chunking, zlib, unicode placeholders, z-index, animation (`a=f`, `a=a`, `a=c`), relative placements (`P`/`Q`/`H`/`V`) |
| Sixel | DCS `ESC P <P1>;<P2>;<P3> q <data> ESC \` | full decoding: raster attributes, HLS/RGB colours, repeat, 256 registers, transparent background; scrolling and display mode (DECSDM) |
| iTerm2 inline images | OSC `1337 ; File=<args>:<base64> BEL` | `inline=1` images (PNG, JPEG, animated GIF), `width`/`height` in cells, px, % or auto, multipart (`MultipartFile=` / `FilePart=` / `FileEnd`) |

The code is in `crates/lb-term/src/graphics/` (protocol, store, animation in `anim.rs`, the
cross-pane memory budget in `budget.rs`, snapshot) and `crates/lb-gui/src/render/image.rs` (GPU
atlas, quads in cell space, animation clock).

## Kitty graphics protocol

The spec is <https://sw.kovidgoyal.net/kitty/graphics-protocol/>.

- Actions: `a=t` transmit, `a=T` transmit and display, `a=p` put, `a=d` delete, `a=q` query,
  `a=f` animation frame, `a=a` animation control, `a=c` compose frames (see "Animation").
- Formats: `f=24` RGB, `f=32` RGBA, `f=100` PNG. Compression: `o=z` (zlib).
- Media: `t=d` direct (base64 payload, optionally chunked with `m=1` ... `m=0`).
  The file media (`t=f`, `t=t`, `t=s`) are handled by the server before any terminal sees
  them; see "Files" below.
- Placement keys: `x y w h` (source rectangle), `X Y` (offset in the first cell), `c r`
  (cells; when only one is given the other follows the aspect ratio), `z` (z-index),
  `C=1` (do not move the cursor), `p` (placement id; re-using it moves the placement),
  `U=1` (virtual placement for unicode placeholders).
- Image numbers: `I=` gets a fresh id, the reply carries both (`i=<id>,I=<n>`); `a=p,I=<n>`
  uses the newest image with that number.
- Deletes: `d=a i n c p q x y z r` and their upper-case variants (which also free image data
  that no placement uses any more). `x`/`y` are 1-based cells.
- Replies: `ESC _ G i=<id>[,I=<n>][,p=<pid>] ; OK|<CODE>:<message> ESC \`; `q=1` hides OK,
  `q=2` hides errors too. No reply when neither `i` nor `I` was given. Only the server's
  terminal replies; GUI mirrors never do.
- After a placement the cursor moves right by the image's columns and down by its rows
  minus one (it ends on the image's last row), unless `C=1`.
- Images scroll with the text: placements are anchored to absolute lines, survive in the
  scrollback, and are dropped when their lines leave it. `ED 2` (clear screen) removes the
  placements on the screen; other erase commands do not touch images. `RIS` drops every image.
  The alternate screen has its own placements, dropped when it is left.
- z-index: `z >= 0` is drawn over the text; `z < 0` under the text (the text, and
  non-default cell backgrounds, are drawn again over the image). Equal z: lower image id first.

### Animation

Every frame is a full canvas of the image's size (RGBA); frame 1 is the image itself.

- `a=f` adds a frame (or edits frame `r=`): the payload (any format, chunked, zlib) is a
  rectangle of `s x v` pixels (PNG: its own size) put at (`x=`, `y=`), alpha-blended or, with
  `X=1`, copied over the base: frame `r=` when editing, else frame `c=`, else the `Y=` colour
  (32-bit RGBA, default transparent black). `z=` is the gap in ms (new frames 40 ms; negative =
  gapless, skipped while playing). A frame rectangle that starts outside the image is EINVAL;
  one that runs past the edge is clipped.
- `a=a`: `s=1` stop, `s=2` play and wait at the last frame for more frames, `s=3` play and loop;
  `v=` loop count (`1` = forever, `n` = play n times, then stop at the last frame); `c=` makes
  a frame current; `r=` with `z=` sets a frame's gap (the root frame's gap is 0 until set, and
  a gap of 0 counts as gapless). New images are stopped.
- `a=c` composes the `w x h` rectangle at (`X=`, `Y=`) of frame `r=` onto frame `c=` at (`x=`,
  `y=`), blended or replaced (`C=1`). Out-of-bounds rectangles, and overlapping ones within one
  frame, are EINVAL. Missing images or frames are ENOENT; too many frames or no memory, ENOSPC.
- Frames count against the memory caps; at most `max_frames` (1000) per image.

Terminals never run a clock. The GUI advances animations when it draws a frame
(`Terminal::animate`, on a monotonic clock), only for images that are on screen (placements in
the viewport and unicode placeholders), and asks for its next wakeup at the earliest due frame.
With nothing animating on screen it schedules nothing: no idle wakeups. Hidden images hold
their frame and resume, a full gap later, without catching up. Setting `graphics.animation`:
`"focused"` (default: animations pause while the window is unfocused), `"always"`, `"off"`.
A loop that finished or a loading-mode image at its last frame stops asking for wakeups until a
frame or control command arrives. The GPU atlas keeps one slot per image and overwrites it for
each new frame of the same size, so animations never fill the atlas.

### Relative placements

`a=p,i=<id>,p=<pid>,P=<parent image>,Q=<parent placement>,H=<cols>,V=<rows>` places an image
`H` columns right and `V` rows down (negative: left, up) from the parent placement's top-left.
The cursor never moves. Children move with their parent (re-placing the parent with its `p=`
moves the group) and are deleted with it; with an upper-case delete their images are freed too
when nothing else uses them. Chains of up to 8 relative placements work (ETOODEEP beyond), cycles are
ECYCLE, a missing parent ENOPARENT. A virtual (unicode placeholder) placement cannot be a child
(EINVAL); a virtual parent is not supported (EINVAL). A child that would start left of column 0
is clamped to column 0.

### Unicode placeholders

A virtual placement (`a=p,U=1,c=<cols>,r=<rows>`) is shown wherever the program prints
`U+10EEEE` cells: the foreground colour carries the image id (256-colour index or 24-bit RGB,
plus an optional third diacritic for the high byte), the underline colour the placement id,
and diacritics from kitty's `rowcolumn-diacritics.txt` the row and column of the image grid.
Missing diacritics are inherited from the cell on the left. These are ordinary text cells,
so images placed this way survive tmux, `lb attach`, reattach and snapshots for free.
The image is fitted into the `c x r` box with its aspect ratio kept and centred.

## Sizing

Images are measured in cells of the GUI's real cell size in physical pixels (font metrics,
rounded). The GUI sends it with every `pane.resize` as `cell_w`/`cell_h` (also when only the
font changed and the grid did not) and sets the same value on its mirror terminals, so the
server's terminal and the mirrors agree on how many cells an image covers and where the cursor
ends up. The server also answers `CSI 14 t` and XTSMGRAPHICS geometry from it and fills the PTY
winsize pixel fields (`cols * cell_w`, `rows * cell_h`) that sixel tools read with `TIOCGWINSZ`.
Until a client sends a cell size (old clients, `lb attach`) the cell is 8 x 16 px and the
winsize pixel fields are 0. With several GUIs on one pane the last `pane.resize` wins, as for
the grid size. The GUI scales the image into its cells. The web client gets the same cell size
from `pane.attach` (`cell_px`) and mirrors kitty placements in its own grid (docs/web.md,
"Images"); sixel and iTerm2 images reach it through a re-attach snapshot.

## Limits

Per terminal (`lb_term::graphics::Limits`, defaults):

| Limit | Default |
|---|---|
| Image width or height | 10 000 px |
| Decoded size of one image (RGBA) | 64 MiB |
| All images of one terminal | 160 MiB, least recently used evicted first |
| Images / placements | 1000 / 4096 |
| Transmitted payload of one image (base64, all chunks) | 96 MiB |
| APC string (parser) | 64 MiB, longer ones are dropped |
| Decode time of one image | 2 s (PNG checked per row, sixel every 64 KiB) |
| Image bytes in one snapshot | 64 MiB (newest images first, frames included) |
| Animation frames of one image | 1000 (GIFs also stop at 64 MiB of frames) |
| All images of all panes of one process | setting `graphics.max_mb`, 512 MiB |

PNG and JPEG headers are checked against the caps before any pixel buffer is allocated.

The global cap (`lb_term::graphics::Budget`) applies across every terminal of a process: the
server's panes in `ladybirdd`, the mirror terminals in the GUI. Past it the least recently
used images of any pane are freed (an image is used when stored or placed). A pane frees
images chosen for it the next time it parses output or draws, so panes never lock each other.
`Budget::trim_to` frees down to a target under memory pressure. `0` keeps only the per-terminal
caps.
Sixel images are capped at a square of `sqrt(64 MiB / 4)` = 4096 px per side.
The GUI keeps images in one GPU atlas and downscales any image larger than 2048 px per side.

## Files (`t=f`, `t=t`, `t=s`)

Terminals never read files. The server rewrites file transmissions in the raw PTY output
(`lb_term::graphics::FileRewriter`, in `lb-server` `pty.rs`) into ordinary direct
transmissions before the output reaches its own terminal, any client, or the scrollback
file. So a GUI attached to a remote server never reads its own local files on a remote
program's behalf, every mirror sees the same bytes, and restored sessions still have the
images after the temp files are gone. A refused request is passed on unchanged, and the
terminal answers `EBADF:Failed to read image file`.

Rules (`check_path` in `graphics/files.rs`), checked on the canonical path (symlinks resolved):

1. The path must be absolute UTF-8 without NUL bytes.
2. It must be a regular file (no directory, device, FIFO or socket), at most 64 MiB. It is
   opened with `O_NOFOLLOW | O_NONBLOCK` and checked again after opening.
3. Nothing under `/proc`, `/sys`, `/dev` (except `/dev/shm` for `t=s` on Linux), `/etc`,
   `/private/etc`, `/var/run`, `/private/var/run` or `/run`.
4. No path with a hidden component (`~/.ssh`, `~/.aws`, `~/.ladybird`, ...) unless the file is
   inside a temp dir.
5. Outside temp dirs, `t=f` only reads files that start with a PNG, JPEG or GIF signature
   (also after `O=` offsets), and raw pixel formats (`f=24`/`f=32`) are refused, so an
   arbitrary file can never be shown as pixels.
6. `t=t` files must be inside a temp dir and have `tty-graphics-protocol` in their path; they
   are deleted after reading.
7. Temp dirs: `/tmp`, `/var/tmp`, `/private/tmp`, `/private/var/folders/*/*/T` (macOS per-user),
   `$TMPDIR`, `/dev/shm`, plus `FileRules::temp_dirs`.
8. `t=s` (shared memory; the program's own memory, so raw `f=24`/`f=32` are allowed). Linux:
   `/dev/shm/<name>` (one optional leading `/` stripped, no other `/`), checked with rules 1-3,
   read, then unlinked. macOS and other non-Linux unix: POSIX shared memory. The name must be
   non-empty, have at most one leading `/` and no other `/`, no NUL, not be `.`/`..`, and be at
   most 31 bytes (macOS `PSHMNAMLEN`). The object is opened read-only and must belong to the
   server's user, with an `fstat` size > 0 and at most `max_file_bytes`. `O=` must be below the
   real size and `O=`+`S=` must not exceed it (the size in the escape code is never trusted).
   The range is mapped read-only and copied, and the object is `shm_unlink`ed after a successful
   read (kitty semantics); a refused object is left in place. For `f=24`/`f=32` with `s=` and
   `v=`, `s*v*bpp` must fit in the bytes read. Windows refuses `t=s`.
9. `S=` and `O=` select part of the file.

The server reads files off its I/O thread. The I/O loop only scans the output (zero-copy when
there is no `ESC _ G`). A chunk with a file transmission, and all output and injected text after
it, waits in a per-pane ordered queue run by a small worker pool (at most 3 threads), so the byte
order is unchanged and one pane's 64 MiB read never stalls another pane. While a pane has queued
output its PTY is not read (backpressure). Queued output of a killed or restarted process is
dropped.

The rewriter only holds back bytes while a kitty command's control data is incomplete (at most
1 KiB, and 8 KiB of path payload). A lone trailing ESC is passed on at once. Chunks without a
file transmission are not copied.

## Sixel display mode (DECSDM)

`CSI ? 80 h` turns on sixel display mode (xterm): sixel images are drawn at the top-left of the
screen, do not scroll and leave the cursor where it is. `CSI ? 80 l` (default) is scrolling mode:
the image starts at the cursor, and the cursor ends on the line below it, at the start column.
DECRQM reports the mode; snapshots keep it; `RIS` resets it.

## Animated GIFs (iTerm2)

GIFs sent as iTerm2 inline images keep all their frames (composited with the GIF disposal
methods, at most 1000 frames and 64 MiB) and play with the same machinery as kitty frames:
delays under 20 ms become 100 ms, as in browsers; a GIF with a loop count plays that many
times, one without the NETSCAPE extension plays once.

## Snapshots, reattach and restore

`Terminal::snapshot()` includes the images (as PNG when they were sent as PNG, otherwise
zlib-compressed RGBA) and re-creates each placement at its line, also in the scrollback, so
reattaching a GUI and restarting the server keep them. Virtual placements are re-created too;
their placeholder cells are ordinary text. Animated images keep every frame, each frame's gap,
the current frame, the playback state and the loop count (a finished loop comes back stopped
at its frame). Relative placements are re-created after the others, parents first, with their
links. Image numbers (`I=`) are kept, so a program can go on naming its images by them.

## Not supported yet

- Kitty: virtual (unicode placeholder) placements as parents of relative placements; indexed
  formats `f=8`/`f=16`.
- iTerm2 downloads (`inline=0`) and the `File=` protocol's `doNotMoveCursor`.
