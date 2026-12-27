//! SVG path data -> what the painter draws, so Evi's own icon paths (the same strings Evi's UI uses)
//! draw exactly as they do on Discord's desktop app. Supports M L H V C S Q T A Z, both cases.

/// Takes a path's parts; each goes on from where the last one ended
pub trait Pen {
    fn begin(&mut self, x: f32, y: f32);
    fn line(&mut self, x: f32, y: f32);
    fn quad(&mut self, x1: f32, y1: f32, x: f32, y: f32);
    fn cubic(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32);
    fn arc(&mut self, radii: (f32, f32), turned: f32, large: bool, clockwise: bool, x: f32, y: f32);
    fn end(&mut self, closed: bool);
}

struct Tokens<'a> {
    s: &'a [u8],
    i: usize,
}

impl<'a> Tokens<'a> {
    fn skip(&mut self) {
        while self.i < self.s.len() && (self.s[self.i] == b' ' || self.s[self.i] == b',' || self.s[self.i] == b'\n' || self.s[self.i] == b'\t') {
            self.i += 1;
        }
    }
    fn command(&mut self) -> Option<u8> {
        self.skip();
        let c = *self.s.get(self.i)?;
        if c.is_ascii_alphabetic() {
            self.i += 1;
            Some(c)
        } else {
            None
        }
    }
    fn has_number(&mut self) -> bool {
        self.skip();
        self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'-' || *c == b'.' || *c == b'+')
    }
    fn number(&mut self) -> f32 {
        self.skip();
        let start = self.i;
        let mut seen_dot = false;
        let mut seen_e = false;
        if self.i < self.s.len() && (self.s[self.i] == b'-' || self.s[self.i] == b'+') {
            self.i += 1;
        }
        while self.i < self.s.len() {
            let c = self.s[self.i];
            if c.is_ascii_digit() {
                self.i += 1;
            } else if c == b'.' && !seen_dot && !seen_e {
                seen_dot = true;
                self.i += 1;
            } else if (c == b'e' || c == b'E') && !seen_e {
                seen_e = true;
                self.i += 1;
                if self.i < self.s.len() && (self.s[self.i] == b'-' || self.s[self.i] == b'+') {
                    self.i += 1;
                }
            } else {
                break;
            }
        }
        std::str::from_utf8(&self.s[start..self.i]).ok().and_then(|t| t.parse().ok()).unwrap_or(0.0)
    }
    /// Arc flags may be written without separators ("a2 2 0 011 1")
    fn flag(&mut self) -> bool {
        self.skip();
        let c = self.s.get(self.i).copied().unwrap_or(b'0');
        self.i = (self.i + 1).min(self.s.len());
        c == b'1'
    }
}

pub fn build(d: &str, pen: &mut impl Pen) {
    let mut t = Tokens { s: d.as_bytes(), i: 0 };
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    // Last control point, for S and T
    let (mut lcx, mut lcy) = (0.0f32, 0.0f32);
    let mut last = b' ';
    let mut open = false;
    let mut cmd = match t.command() {
        Some(c) => c,
        None => return,
    };
    loop {
        let rel = cmd.is_ascii_lowercase();
        let (bx, by) = if rel { (cx, cy) } else { (0.0, 0.0) };
        match cmd.to_ascii_uppercase() {
            b'M' => {
                if open {
                    pen.end(false);
                }
                cx = bx + t.number();
                cy = by + t.number();
                sx = cx;
                sy = cy;
                pen.begin(cx, cy);
                open = true;
                // Further pairs are line-tos
                cmd = if rel { b'l' } else { b'L' };
                last = b'M';
                if !t.has_number() {
                    match t.command() {
                        Some(c) => {
                            cmd = c;
                            continue;
                        }
                        None => break,
                    }
                }
                continue;
            }
            b'L' => {
                cx = bx + t.number();
                cy = by + t.number();
                pen.line(cx, cy);
            }
            b'H' => {
                cx = bx + t.number();
                pen.line(cx, cy);
            }
            b'V' => {
                cy = (if rel { cy } else { 0.0 }) + t.number();
                pen.line(cx, cy);
            }
            b'C' => {
                let (x1, y1) = (bx + t.number(), by + t.number());
                let (x2, y2) = (bx + t.number(), by + t.number());
                let (x, y) = (bx + t.number(), by + t.number());
                pen.cubic(x1, y1, x2, y2, x, y);
                lcx = x2;
                lcy = y2;
                cx = x;
                cy = y;
            }
            b'S' => {
                let (x1, y1) = if matches!(last, b'C' | b'S') { (2.0 * cx - lcx, 2.0 * cy - lcy) } else { (cx, cy) };
                let (x2, y2) = (bx + t.number(), by + t.number());
                let (x, y) = (bx + t.number(), by + t.number());
                pen.cubic(x1, y1, x2, y2, x, y);
                lcx = x2;
                lcy = y2;
                cx = x;
                cy = y;
            }
            b'Q' => {
                let (x1, y1) = (bx + t.number(), by + t.number());
                let (x, y) = (bx + t.number(), by + t.number());
                pen.quad(x1, y1, x, y);
                lcx = x1;
                lcy = y1;
                cx = x;
                cy = y;
            }
            b'T' => {
                let (x1, y1) = if matches!(last, b'Q' | b'T') { (2.0 * cx - lcx, 2.0 * cy - lcy) } else { (cx, cy) };
                let (x, y) = (bx + t.number(), by + t.number());
                pen.quad(x1, y1, x, y);
                lcx = x1;
                lcy = y1;
                cx = x;
                cy = y;
            }
            b'A' => {
                let rx = t.number();
                let ry = t.number();
                let rot = t.number();
                let large = t.flag();
                let sweep = t.flag();
                let (x, y) = (bx + t.number(), by + t.number());
                pen.arc((rx, ry), rot, large, sweep, x, y);
                cx = x;
                cy = y;
            }
            b'Z' => {
                if open {
                    pen.end(true);
                    open = false;
                }
                cx = sx;
                cy = sy;
                last = b'Z';
                match t.command() {
                    Some(c) => {
                        cmd = c;
                        // A path may continue after Z without an M: start a figure at the current point
                        if !matches!(c, b'M' | b'm') {
                            pen.begin(cx, cy);
                            open = true;
                        }
                        continue;
                    }
                    None => break,
                }
            }
            _ => break,
        }
        last = cmd.to_ascii_uppercase();
        if !t.has_number() {
            match t.command() {
                Some(c) => cmd = c,
                None => break,
            }
        }
    }
    if open {
        pen.end(false);
    }
}
