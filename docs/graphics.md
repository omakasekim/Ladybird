# Terminal graphics

Ladybird panes show images sent with three protocols:

| Protocol | Sequence | Status |
|---|---|---|
| Kitty graphics | APC `ESC _ G <keys> ; <payload> ESC \` | transmit, display, place, delete, query, chunking, zlib, unicode placeholders, z-index |
| Sixel | DCS `ESC P <P1>;<P2>;<P3> q <data> ESC \` | full decoding: raster attributes, HLS/RGB colours, repeat, 256 registers, transparent background |
| iTerm2 inline images | OSC `1337 ; File=<args>:<base64> BEL` | `inline=1` images (PNG, JPEG, GIF first frame), `width`/`height` in cells, px, % or auto, multipart (`MultipartFile=` / `FilePart=` / `FileEnd`) |

The code is in `crates/lb-term/src/graphics/` (protocol, store, snapshot) and
`crates/lb-gui/src/render/image.rs` (GPU atlas, quads in cell space).

## Kitty graphics protocol

The spec is <https://sw.kovidgoyal.net/kitty/graphics-protocol/>.

- Actions: `a=t` transmit, `a=T` transmit and display, `a=p` put, `a=d` delete, `a=q` query.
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
- Not supported (an error is answered): animation (`a=f`, `a=a`, `a=c`) and relative
  placements (`P=`/`Q=`).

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
the grid size. The GUI scales the image into its cells.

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
| Image bytes in one snapshot | 64 MiB (newest images first) |

PNG and JPEG headers are checked against the caps before any pixel buffer is allocated.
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
8. `t=s` (shared memory) is read from `/dev/shm/<name>` on Linux and unlinked; elsewhere it is
   refused (it would need `shm_open`/`mmap` FFI).
9. `S=` and `O=` select part of the file.

The rewriter only holds back bytes while a kitty command's control data is incomplete (at most
1 KiB, and 8 KiB of path payload). A lone trailing ESC is passed on at once. Chunks without a
file transmission are not copied.

## Snapshots, reattach and restore

`Terminal::snapshot()` includes the images (as PNG when they were sent as PNG, otherwise
zlib-compressed RGBA) and re-creates each placement at its line, also in the scrollback, so
reattaching a GUI and restarting the server keep them. Virtual placements are re-created too;
their placeholder cells are ordinary text. Image numbers (`I=`) are not kept.

## Not supported yet

- Kitty animation frames and relative placements.
- Sixel display mode (`DECSDM`, `CSI ? 80 h`): sixels always scroll; the cursor ends on the
  line below the image, at the column where it started.
- iTerm2 downloads (`inline=0`) and the `File=` protocol's `doNotMoveCursor`.
