//! Shelf packer for the glyph atlases. Glyphs of similar height share a shelf; shelves are
//! stacked top to bottom. The atlas can grow (the square doubles) without moving anything
//! already placed, so a growth only needs a texture copy, never a re-raster.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Debug)]
struct Shelf {
    y: u32,
    h: u32,
    /// Next free x.
    x: u32,
}

#[derive(Clone, Debug)]
pub struct Packer {
    size: u32,
    max: u32,
    shelves: Vec<Shelf>,
    /// Bottom of the last shelf.
    top: u32,
    pad: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Alloc {
    Ok(Slot),
    /// The atlas must grow to the given size first (call `grow`, then retry).
    Grow(u32),
    /// Already at the maximum size: clear everything and start over.
    Full,
}

impl Packer {
    pub fn new(size: u32, max: u32) -> Packer {
        Packer {
            size,
            max: max.max(size),
            shelves: Vec::new(),
            top: 0,
            pad: 1,
        }
    }

    pub fn size(&self) -> u32 {
        self.size
    }

    pub fn clear(&mut self) {
        self.shelves.clear();
        self.top = 0;
    }

    pub fn grow(&mut self, size: u32) {
        if size > self.size {
            self.size = size.min(self.max);
        }
    }

    pub fn alloc(&mut self, w: u32, h: u32) -> Alloc {
        let (pw, ph) = (w + self.pad, h + self.pad);
        if pw > self.max || ph > self.max {
            return Alloc::Full;
        }
        // Best shelf: the shortest one that fits with little waste.
        let mut best: Option<usize> = None;
        for (i, s) in self.shelves.iter().enumerate() {
            if s.h >= ph && s.h <= ph + ph / 3 + 2 && s.x + pw <= self.size {
                match best {
                    Some(b) if self.shelves[b].h <= s.h => {}
                    _ => best = Some(i),
                }
            }
        }
        if let Some(i) = best {
            let s = &mut self.shelves[i];
            let slot = Slot {
                x: s.x,
                y: s.y,
                w,
                h,
            };
            s.x += pw;
            return Alloc::Ok(slot);
        }
        if self.top + ph <= self.size && pw <= self.size {
            let slot = Slot {
                x: 0,
                y: self.top,
                w,
                h,
            };
            self.shelves.push(Shelf {
                y: self.top,
                h: ph,
                x: pw,
            });
            self.top += ph;
            return Alloc::Ok(slot);
        }
        if self.size < self.max {
            return Alloc::Grow((self.size * 2).min(self.max));
        }
        Alloc::Full
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlaps(a: &Slot, b: &Slot) -> bool {
        a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
    }

    #[test]
    fn packs_without_overlap() {
        let mut p = Packer::new(256, 256);
        let mut slots = Vec::new();
        for i in 0..200u32 {
            let (w, h) = (5 + i % 13, 9 + i % 7);
            match p.alloc(w, h) {
                Alloc::Ok(s) => {
                    assert!(s.x + s.w <= 256 && s.y + s.h <= 256);
                    slots.push(s)
                }
                other => panic!("unexpected {other:?} at {i}"),
            }
        }
        for (i, a) in slots.iter().enumerate() {
            for b in &slots[i + 1..] {
                assert!(!overlaps(a, b), "{a:?} {b:?}");
            }
        }
    }

    #[test]
    fn grows_then_full() {
        let mut p = Packer::new(64, 128);
        let mut grew = false;
        let mut placed = Vec::new();
        loop {
            match p.alloc(30, 30) {
                Alloc::Ok(s) => placed.push(s),
                Alloc::Grow(n) => {
                    assert_eq!(n, 128);
                    p.grow(n);
                    grew = true;
                }
                Alloc::Full => break,
            }
        }
        assert!(grew);
        assert_eq!(placed.len(), 16);
        for (i, a) in placed.iter().enumerate() {
            for b in &placed[i + 1..] {
                assert!(!overlaps(a, b));
            }
        }
        p.clear();
        assert!(matches!(
            p.alloc(30, 30),
            Alloc::Ok(Slot { x: 0, y: 0, .. })
        ));
    }

    #[test]
    fn too_big_is_full() {
        let mut p = Packer::new(64, 64);
        assert_eq!(p.alloc(100, 10), Alloc::Full);
    }

    #[test]
    fn similar_heights_share_a_shelf() {
        let mut p = Packer::new(512, 512);
        match (p.alloc(10, 20), p.alloc(10, 18)) {
            (Alloc::Ok(a), Alloc::Ok(b)) => assert_eq!(a.y, b.y),
            _ => panic!(),
        }
    }
}
