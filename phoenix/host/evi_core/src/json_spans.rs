//! Where the parts of a JSON object are in its bytes, for changing one and leaving the rest as it is.

fn skip_ws(raw: &[u8], mut i: usize) -> usize {
    while i < raw.len() && matches!(raw[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

fn scan_string(raw: &[u8], start: usize) -> Option<usize> {
    if raw.get(start).copied() != Some(b'"') {
        return None;
    }
    let mut i = start + 1;
    while i < raw.len() {
        match raw[i] {
            b'"' => return Some(i + 1),
            b'\\' => {
                i += 2;
                if i > raw.len() {
                    return None;
                }
            }
            0x00..=0x1f => return None,
            _ => i += 1,
        }
    }
    None
}

fn scan_value(raw: &[u8], start: usize, depth: usize) -> Option<usize> {
    if depth > 32 {
        return None;
    }
    let i = skip_ws(raw, start);
    let b = *raw.get(i)?;
    match b {
        b'"' => scan_string(raw, i),
        b'{' => {
            let mut pos = skip_ws(raw, i + 1);
            if raw.get(pos).copied() == Some(b'}') {
                return Some(pos + 1);
            }
            loop {
                pos = scan_string(raw, pos)?;
                pos = skip_ws(raw, pos);
                if raw.get(pos).copied() != Some(b':') {
                    return None;
                }
                pos = scan_value(raw, pos + 1, depth + 1)?;
                pos = skip_ws(raw, pos);
                match raw.get(pos).copied() {
                    Some(b',') => pos = skip_ws(raw, pos + 1),
                    Some(b'}') => return Some(pos + 1),
                    _ => return None,
                }
            }
        }
        b'[' => {
            let mut pos = skip_ws(raw, i + 1);
            if raw.get(pos).copied() == Some(b']') {
                return Some(pos + 1);
            }
            loop {
                pos = scan_value(raw, pos, depth + 1)?;
                pos = skip_ws(raw, pos);
                match raw.get(pos).copied() {
                    Some(b',') => pos = skip_ws(raw, pos + 1),
                    Some(b']') => return Some(pos + 1),
                    _ => return None,
                }
            }
        }
        b't' if raw[i..].starts_with(b"true") => Some(i + 4),
        b'f' if raw[i..].starts_with(b"false") => Some(i + 5),
        b'n' if raw[i..].starts_with(b"null") => Some(i + 4),
        b'-' | b'0'..=b'9' => {
            let mut pos = i;
            while pos < raw.len()
                && matches!(raw[pos], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
            {
                pos += 1;
            }
            Some(pos)
        }
        _ => None,
    }
}

/// Scans direct key/value byte spans of a JSON object starting at `obj_start` (`{`).
/// Returns `((key_decoded, val_start, val_end), ...)` and the object's closing `}` index.
pub(crate) fn scan_object_fields(raw: &[u8], obj_start: usize) -> Option<(Vec<(String, usize, usize)>, usize)> {
    let start = skip_ws(raw, obj_start);
    if raw.get(start).copied() != Some(b'{') {
        return None;
    }
    let mut fields = Vec::new();
    let mut pos = skip_ws(raw, start + 1);
    if raw.get(pos).copied() == Some(b'}') {
        return Some((fields, pos));
    }
    loop {
        let key_end = scan_string(raw, pos)?;
        let key: String = serde_json::from_slice(&raw[pos..key_end]).ok()?;
        pos = skip_ws(raw, key_end);
        if raw.get(pos).copied() != Some(b':') {
            return None;
        }
        let val_start = skip_ws(raw, pos + 1);
        let val_end = scan_value(raw, val_start, 0)?;
        fields.push((key, val_start, val_end));
        pos = skip_ws(raw, val_end);
        match raw.get(pos).copied() {
            Some(b',') => pos = skip_ws(raw, pos + 1),
            Some(b'}') => return Some((fields, pos)),
            _ => return None,
        }
    }
}
