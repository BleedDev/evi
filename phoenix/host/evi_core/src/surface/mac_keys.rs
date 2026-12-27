//! A Mac's keys and buttons as Evi's pages know them, which is as other systems have them: Command is
//! their Ctrl, and Command or Option with an arrow goes as far as Home, End or Ctrl with an arrow there.

use super::Key;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Held {
    pub command: bool,
    pub option: bool,
    pub shift: bool,
    pub control: bool,
}

/// Where the letters and digits are on an American keyboard, by the key's number: for layouts without
/// Latin letters
const LETTERS: [(u16, char); 36] = [
    (0, 'a'), (1, 's'), (2, 'd'), (3, 'f'), (4, 'h'), (5, 'g'), (6, 'z'), (7, 'x'), (8, 'c'), (9, 'v'), (11, 'b'), (12, 'q'), (13, 'w'), (14, 'e'), (15, 'r'), (16, 'y'), (17, 't'), (18, '1'),
    (19, '2'), (20, '3'), (21, '4'), (22, '6'), (23, '5'), (25, '9'), (26, '7'), (28, '8'), (29, '0'), (31, 'o'), (32, 'u'), (34, 'i'), (35, 'p'), (37, 'l'), (38, 'j'), (40, 'k'), (45, 'n'), (46, 'm'),
];
/// F1 to F12
const FUNCTION: [u16; 12] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];

/// The key with this number, which writes `typed`: (it, Ctrl, Shift, Alt) as the pages have them
pub(super) fn read(code: u16, typed: Option<char>, held: Held) -> Option<(Key, bool, bool, bool)> {
    let Held { command, option, shift, control } = held;
    // (key, with Command, with Option)
    let far = |plain: Key, with_command: (Key, bool)| Some(if command { (with_command.0, with_command.1, shift, false) } else { (plain, option, shift, false) });
    match code {
        36 | 76 => Some((Key::Enter, command || control, shift, option)),
        48 => Some((Key::Tab, control, shift, option)),
        53 => Some((Key::Escape, false, shift, false)),
        51 => far(Key::Backspace, (Key::Backspace, true)),
        117 => far(Key::Delete, (Key::Delete, true)),
        115 => Some((Key::Home, command, shift, false)),
        119 => Some((Key::End, command, shift, false)),
        116 => Some((Key::PageUp, false, shift, false)),
        121 => Some((Key::PageDown, false, shift, false)),
        123 => far(Key::Left, (Key::Home, false)),
        124 => far(Key::Right, (Key::End, false)),
        125 => far(Key::Down, (Key::End, true)),
        126 => far(Key::Up, (Key::Home, true)),
        _ => {
            if let Some(n) = FUNCTION.iter().position(|f| *f == code) {
                return Some((Key::F(n as u8 + 1), command || control, shift, option));
            }
            let small = typed.and_then(|c| c.to_lowercase().next()).filter(|c| !c.is_control());
            let on_american = LETTERS.iter().find(|l| l.0 == code).map(|l| l.1);
            let letter = small.filter(|c| c.is_ascii_alphanumeric() || *c == ' ').or(on_american).or(small)?;
            // (Control isn't their Ctrl: Control+A goes to a line's start here)
            Some((Key::Letter(letter), command, shift, option || control))
        }
    }
}

/// A mouse button of `otherMouseDown`
pub(super) fn button(number: isize) -> u8 {
    match number {
        0 => 1,
        1 => 3,
        2 => 2,
        3 => 8,
        4 => 9,
        _ => 10,
    }
}

/// 1, 2, 3, then 1 again. (The Mac counts on)
pub(super) fn clicks(count: isize) -> u8 {
    (count.max(1) - 1) as u8 % 3 + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Held = Held { command: false, option: false, shift: false, control: false };
    const COMMAND: Held = Held { command: true, ..NONE };

    #[test]
    fn command_is_ctrl() {
        assert_eq!(read(8, Some('c'), COMMAND), Some((Key::Letter('c'), true, false, false)));
        assert_eq!(read(6, Some('Z'), Held { shift: true, ..COMMAND }), Some((Key::Letter('z'), true, true, false)));
        // What writes å isn't a command
        assert_eq!(read(0, Some('a'), Held { option: true, ..NONE }), Some((Key::Letter('a'), false, false, true)));
        assert_eq!(read(0, Some('a'), Held { control: true, ..NONE }), Some((Key::Letter('a'), false, false, true)));
    }

    #[test]
    fn letters_are_where_the_layout_has_them() {
        // Dvorak has a J where C is, French digits need Shift, Russian has no C at all
        assert_eq!(read(8, Some('j'), COMMAND).unwrap().0, Key::Letter('j'));
        assert_eq!(read(18, Some('&'), NONE).unwrap().0, Key::Letter('1'));
        assert_eq!(read(8, Some('с'), COMMAND).unwrap().0, Key::Letter('c'));
        assert_eq!(read(49, Some(' '), NONE).unwrap().0, Key::Letter(' '));
        assert_eq!(read(200, None, NONE), None);
        for (n, l) in LETTERS.iter().enumerate() {
            assert!(LETTERS[..n].iter().all(|o| o.0 != l.0 && o.1 != l.1), "{l:?}");
        }
    }

    #[test]
    fn arrows_go_as_far_as_on_a_mac() {
        let shift = Held { shift: true, ..COMMAND };
        assert_eq!(read(123, None, NONE), Some((Key::Left, false, false, false)));
        assert_eq!(read(123, None, Held { option: true, ..NONE }), Some((Key::Left, true, false, false)));
        assert_eq!(read(123, None, shift), Some((Key::Home, false, true, false)));
        assert_eq!(read(126, None, COMMAND), Some((Key::Home, true, false, false)));
        assert_eq!(read(51, Some('\u{7f}'), Held { option: true, ..NONE }), Some((Key::Backspace, true, false, false)));
        assert_eq!(read(96, None, NONE), Some((Key::F(5), false, false, false)));
    }

    #[test]
    fn buttons_and_clicks() {
        assert_eq!([0, 1, 2, 3, 4].map(button), [1, 3, 2, 8, 9]);
        assert_eq!([0, 1, 2, 3, 4, 5].map(clicks), [1, 1, 2, 3, 1, 2]);
    }
}
