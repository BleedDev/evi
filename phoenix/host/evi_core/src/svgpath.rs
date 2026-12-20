//! SVG path data -> Direct2D geometry, so Evi's own icon paths (the same strings Evi's UI uses)
//! draw exactly as they do on Discord's desktop app. Supports M L H V C S Q T A Z, both cases.

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;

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
        self.i += 1;
        c == b'1'
    }
}

pub unsafe fn build(d: &str, sink: &ID2D1GeometrySink, ox: f32, oy: f32, scale: f32, even_odd: bool) {
    let p = |x: f32, y: f32| D2D_POINT_2F { x: ox + x * scale, y: oy + y * scale };
    let mut t = Tokens { s: d.as_bytes(), i: 0 };
    let (mut cx, mut cy) = (0.0f32, 0.0f32);
    let (mut sx, mut sy) = (0.0f32, 0.0f32);
    // Last control point, for S and T
    let (mut lcx, mut lcy) = (0.0f32, 0.0f32);
    let mut last = b' ';
    let mut open = false;
    sink.SetFillMode(if even_odd { D2D1_FILL_MODE_ALTERNATE } else { D2D1_FILL_MODE_WINDING });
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
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                }
                cx = bx + t.number();
                cy = by + t.number();
                sx = cx;
                sy = cy;
                sink.BeginFigure(p(cx, cy), D2D1_FIGURE_BEGIN_FILLED);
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
                sink.AddLine(p(cx, cy));
            }
            b'H' => {
                cx = bx + t.number();
                sink.AddLine(p(cx, cy));
            }
            b'V' => {
                cy = (if rel { cy } else { 0.0 }) + t.number();
                sink.AddLine(p(cx, cy));
            }
            b'C' => {
                let (x1, y1) = (bx + t.number(), by + t.number());
                let (x2, y2) = (bx + t.number(), by + t.number());
                let (x, y) = (bx + t.number(), by + t.number());
                sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(x1, y1), point2: p(x2, y2), point3: p(x, y) });
                lcx = x2;
                lcy = y2;
                cx = x;
                cy = y;
            }
            b'S' => {
                let (x1, y1) = if matches!(last, b'C' | b'S') { (2.0 * cx - lcx, 2.0 * cy - lcy) } else { (cx, cy) };
                let (x2, y2) = (bx + t.number(), by + t.number());
                let (x, y) = (bx + t.number(), by + t.number());
                sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: p(x1, y1), point2: p(x2, y2), point3: p(x, y) });
                lcx = x2;
                lcy = y2;
                cx = x;
                cy = y;
            }
            b'Q' => {
                let (x1, y1) = (bx + t.number(), by + t.number());
                let (x, y) = (bx + t.number(), by + t.number());
                sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: p(x1, y1), point2: p(x, y) });
                lcx = x1;
                lcy = y1;
                cx = x;
                cy = y;
            }
            b'T' => {
                let (x1, y1) = if matches!(last, b'Q' | b'T') { (2.0 * cx - lcx, 2.0 * cy - lcy) } else { (cx, cy) };
                let (x, y) = (bx + t.number(), by + t.number());
                sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: p(x1, y1), point2: p(x, y) });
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
                sink.AddArc(&D2D1_ARC_SEGMENT {
                    point: p(x, y),
                    size: D2D_SIZE_F { width: rx * scale, height: ry * scale },
                    rotationAngle: rot,
                    sweepDirection: if sweep { D2D1_SWEEP_DIRECTION_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE },
                    arcSize: if large { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
                });
                cx = x;
                cy = y;
            }
            b'Z' => {
                if open {
                    sink.EndFigure(D2D1_FIGURE_END_CLOSED);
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
                            sink.BeginFigure(p(cx, cy), D2D1_FIGURE_BEGIN_FILLED);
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
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
    }
}
