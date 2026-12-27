//! A small D-Bus client for the services of the user's desktop (its keyring, its file dialogs, its file
//! manager). Only what those need, no library to be missing. Every wait has an end, so it's for Evi's
//! own threads, never for Phoenix's.

use std::io::{Read, Write};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::time::{Duration, Instant};

/// Longest message read. (A keyring's or a dialog's answer is a few KB)
const MOST: usize = 1 << 20;
/// Deepest a value is nested
const DEEPEST: u32 = 12;

/// A value as D-Bus sends it. Numbers nothing here asks about keep only their place
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Byte(u8),
    Bool(bool),
    U32(u32),
    I32(i32),
    U64(u64),
    /// A kind of number Evi doesn't use
    Other,
    Str(String),
    Path(String),
    Signature(String),
    /// What its values are, and they
    Array(String, Vec<Value>),
    Struct(Vec<Value>),
    /// One of a dictionary (an array of these)
    Entry(Box<(Value, Value)>),
    Variant(Box<Value>),
}

impl Value {
    pub(crate) fn str(s: &str) -> Value {
        Value::Str(s.into())
    }

    pub(crate) fn path(s: &str) -> Value {
        Value::Path(s.into())
    }

    pub(crate) fn bytes(b: &[u8]) -> Value {
        Value::Array("y".into(), b.iter().map(|&b| Value::Byte(b)).collect())
    }

    /// `a{sv}`, what options come as
    pub(crate) fn options(of: Vec<(&str, Value)>) -> Value {
        Value::Array("{sv}".into(), of.into_iter().map(|(k, v)| Value::Entry(Box::new((Value::str(k), Value::Variant(Box::new(v)))))).collect())
    }

    /// `a{ss}`
    pub(crate) fn strings(of: &[(&str, &str)]) -> Value {
        Value::Array("{ss}".into(), of.iter().map(|(k, v)| Value::Entry(Box::new((Value::str(k), Value::str(v))))).collect())
    }

    pub(crate) fn text(&self) -> Option<&str> {
        match self {
            Value::Str(s) | Value::Path(s) => Some(s),
            Value::Variant(v) => v.text(),
            _ => None,
        }
    }

    pub(crate) fn number(&self) -> Option<u32> {
        match self {
            Value::U32(n) => Some(*n),
            Value::Variant(v) => v.number(),
            _ => None,
        }
    }

    pub(crate) fn yes(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            Value::Variant(v) => v.yes(),
            _ => None,
        }
    }

    pub(crate) fn items(&self) -> &[Value] {
        match self {
            Value::Array(_, v) | Value::Struct(v) => v,
            Value::Variant(v) => v.items(),
            _ => &[],
        }
    }

    /// A list of bytes
    pub(crate) fn raw(&self) -> Option<Vec<u8>> {
        self.items().iter().map(|v| if let Value::Byte(b) = v { Some(*b) } else { None }).collect()
    }

    /// The value under `key` in a dictionary with text for keys
    pub(crate) fn get(&self, key: &str) -> Option<&Value> {
        self.items().iter().find_map(|v| match v {
            Value::Entry(e) if e.0.text() == Some(key) => Some(&e.1),
            _ => None,
        })
    }

    fn signature(&self) -> String {
        match self {
            Value::Byte(_) => "y".into(),
            Value::Bool(_) => "b".into(),
            Value::U32(_) => "u".into(),
            Value::I32(_) => "i".into(),
            Value::U64(_) | Value::Other => "t".into(),
            Value::Str(_) => "s".into(),
            Value::Path(_) => "o".into(),
            Value::Signature(_) => "g".into(),
            Value::Array(of, _) => format!("a{of}"),
            Value::Struct(v) => format!("({})", signatures(v)),
            Value::Entry(e) => format!("{{{}{}}}", e.0.signature(), e.1.signature()),
            Value::Variant(_) => "v".into(),
        }
    }
}

fn signatures(v: &[Value]) -> String {
    v.iter().map(Value::signature).collect()
}

/// Where values of this kind start: at a multiple of this
fn alignment(kind: u8) -> usize {
    match kind {
        b'y' | b'g' | b'v' => 1,
        b'n' | b'q' => 2,
        b'x' | b't' | b'd' | b'(' | b'{' => 8,
        _ => 4,
    }
}

fn pad(out: &mut Vec<u8>, to: usize) {
    out.resize(out.len().next_multiple_of(to), 0);
}

fn write(out: &mut Vec<u8>, v: &Value) {
    let number = |out: &mut Vec<u8>, n: u32| {
        pad(out, 4);
        out.extend(n.to_le_bytes());
    };
    match v {
        Value::Byte(b) => out.push(*b),
        Value::Bool(b) => number(out, u32::from(*b)),
        Value::U32(n) => number(out, *n),
        Value::I32(n) => number(out, *n as u32),
        Value::U64(n) => {
            pad(out, 8);
            out.extend(n.to_le_bytes());
        }
        Value::Other => {
            pad(out, 8);
            out.extend([0; 8]);
        }
        Value::Str(s) | Value::Path(s) => {
            number(out, s.len() as u32);
            out.extend(s.as_bytes());
            out.push(0);
        }
        Value::Signature(s) => {
            out.push(s.len() as u8);
            out.extend(s.as_bytes());
            out.push(0);
        }
        Value::Array(of, items) => {
            number(out, 0);
            let length = out.len() - 4;
            // (the room before the first one isn't part of the length)
            pad(out, alignment(of.as_bytes().first().copied().unwrap_or(b'y')));
            let start = out.len();
            for i in items {
                write(out, i);
            }
            let n = (out.len() - start) as u32;
            out[length..length + 4].copy_from_slice(&n.to_le_bytes());
        }
        Value::Struct(items) => {
            pad(out, 8);
            for i in items {
                write(out, i);
            }
        }
        Value::Entry(e) => {
            pad(out, 8);
            write(out, &e.0);
            write(out, &e.1);
        }
        Value::Variant(v) => {
            write(out, &Value::Signature(v.signature()));
            write(out, v);
        }
    }
}

/// The end of the whole kind that starts a signature (`a{sv}u`: 5)
fn first_kind(s: &[u8]) -> Option<usize> {
    match s.first()? {
        b'a' => Some(1 + first_kind(&s[1..])?),
        open @ (b'(' | b'{') => {
            let close = if *open == b'(' { b')' } else { b'}' };
            let mut at = 1;
            while *s.get(at)? != close {
                at += first_kind(s.get(at..)?)?;
            }
            // (nothing between them isn't allowed: a list of those would never end)
            (at > 1).then_some(at + 1)
        }
        b')' | b'}' => None,
        _ => Some(1),
    }
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn align(&mut self, to: usize) {
        self.at = self.at.next_multiple_of(to);
    }

    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let v = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(v)
    }

    fn number(&mut self) -> Option<u32> {
        self.align(4);
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn text(&mut self, n: usize) -> Option<String> {
        let s = String::from_utf8(self.take(n)?.to_vec()).ok()?;
        self.take(1)?;
        Some(s)
    }

    fn all(&mut self, mut kinds: &[u8], deep: u32) -> Option<Vec<Value>> {
        let mut out = Vec::new();
        while !kinds.is_empty() {
            let end = first_kind(kinds)?;
            out.push(self.value(&kinds[..end], deep)?);
            kinds = &kinds[end..];
        }
        Some(out)
    }

    /// One value of the kind `kind` (a whole one)
    fn value(&mut self, kind: &[u8], deep: u32) -> Option<Value> {
        if deep == 0 {
            return None;
        }
        let first = *kind.first()?;
        self.align(alignment(first));
        Some(match first {
            b'y' => Value::Byte(*self.take(1)?.first()?),
            b'b' => Value::Bool(self.number()? != 0),
            b'u' => Value::U32(self.number()?),
            b't' => Value::U64(u64::from_le_bytes(self.take(8)?.try_into().ok()?)),
            b'n' | b'q' => self.take(2).map(|_| Value::Other)?,
            b'i' | b'h' => self.take(4).map(|_| Value::Other)?,
            b'x' | b'd' => self.take(8).map(|_| Value::Other)?,
            b's' | b'o' => {
                let n = self.number()? as usize;
                let s = self.text(n)?;
                if first == b's' { Value::Str(s) } else { Value::Path(s) }
            }
            b'g' => {
                let n = *self.take(1)?.first()? as usize;
                Value::Signature(self.text(n)?)
            }
            b'v' => {
                let n = *self.take(1)?.first()? as usize;
                let kind = self.text(n)?;
                if first_kind(kind.as_bytes())? != kind.len() {
                    return None;
                }
                Value::Variant(Box::new(self.value(kind.as_bytes(), deep - 1)?))
            }
            b'a' => {
                let of = &kind[1..];
                let n = self.number()? as usize;
                self.align(alignment(*of.first()?));
                let end = self.at.checked_add(n).filter(|&e| e <= self.b.len())?;
                let mut items = Vec::new();
                while self.at < end {
                    items.push(self.value(of, deep - 1)?);
                }
                if self.at != end {
                    return None;
                }
                Value::Array(String::from_utf8(of.to_vec()).ok()?, items)
            }
            b'(' => Value::Struct(self.all(kind.get(1..kind.len() - 1)?, deep - 1)?),
            b'{' => {
                let mut both = self.all(kind.get(1..kind.len() - 1)?, deep - 1)?.into_iter();
                Value::Entry(Box::new((both.next()?, both.next()?)))
            }
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Kind {
    Call,
    Answer,
    Error,
    Signal,
}

#[derive(Clone, Debug)]
pub(crate) struct Message {
    pub kind: Kind,
    /// Its number, and that of the call it answers
    pub serial: u32,
    pub answers: u32,
    pub path: String,
    pub interface: String,
    pub member: String,
    pub error: String,
    pub sender: String,
    pub destination: String,
    pub body: Vec<Value>,
}

impl Message {
    fn new(kind: Kind) -> Message {
        let none = String::new;
        Message { kind, serial: 0, answers: 0, path: none(), interface: none(), member: none(), error: none(), sender: none(), destination: none(), body: vec![] }
    }

    fn write(&self) -> Vec<u8> {
        let mut body = Vec::new();
        for v in &self.body {
            write(&mut body, v);
        }
        let kind = match self.kind { Kind::Call => 1, Kind::Answer => 2, Kind::Error => 3, Kind::Signal => 4 };
        // Small, first version. No service's window is asked to come up by itself
        let mut out = vec![b'l', kind, 0, 1];
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(self.serial.to_le_bytes());
        let field = |n: u8, v: Value| Value::Struct(vec![Value::Byte(n), Value::Variant(Box::new(v))]);
        let mut fields = Vec::new();
        if !self.path.is_empty() {
            fields.push(field(1, Value::path(&self.path)));
        }
        for (n, s) in [(2, &self.interface), (3, &self.member), (4, &self.error), (6, &self.destination)] {
            if !s.is_empty() {
                fields.push(field(n, Value::str(s)));
            }
        }
        if self.answers != 0 {
            fields.push(field(5, Value::U32(self.answers)));
        }
        if !self.body.is_empty() {
            fields.push(field(8, Value::Signature(signatures(&self.body))));
        }
        write(&mut out, &Value::Array("(yv)".into(), fields));
        pad(&mut out, 8);
        out.extend(body);
        out
    }

    /// How long the message starting with these 16 bytes is, all of it
    fn length(head: &[u8]) -> Option<usize> {
        let n = |at: usize| Some(u32::from_le_bytes(head.get(at..at + 4)?.try_into().ok()?) as usize);
        let all = n(12)?.checked_add(16)?.checked_next_multiple_of(8)?.checked_add(n(4)?)?;
        (head[0] == b'l' && all <= MOST).then_some(all)
    }

    /// None: a kind of message that isn't known (to be left alone)
    fn read(b: &[u8]) -> Result<Option<Message>, String> {
        let damaged = || "a damaged D-Bus message".to_string();
        let kind = match b.get(1) {
            Some(1) => Kind::Call,
            Some(2) => Kind::Answer,
            Some(3) => Kind::Error,
            Some(4) => Kind::Signal,
            Some(_) => return Ok(None),
            None => return Err(damaged()),
        };
        let mut m = Message::new(kind);
        let mut r = Reader { b, at: 8 };
        m.serial = r.number().ok_or_else(damaged)?;
        let fields = r.value(b"a(yv)", DEEPEST).ok_or_else(damaged)?;
        let mut kinds = String::new();
        for f in fields.items() {
            let [Value::Byte(n), Value::Variant(v)] = f.items() else { return Err(damaged()) };
            let text = || v.text().map(String::from).ok_or_else(damaged);
            match n {
                1 => m.path = text()?,
                2 => m.interface = text()?,
                3 => m.member = text()?,
                4 => m.error = text()?,
                5 => m.answers = v.number().ok_or_else(damaged)?,
                6 => m.destination = text()?,
                7 => m.sender = text()?,
                8 => if let Value::Signature(s) = &**v { kinds.clone_from(s) },
                _ => {}
            }
        }
        r.align(8);
        m.body = r.all(kinds.as_bytes(), DEEPEST).ok_or_else(damaged)?;
        Ok(Some(m))
    }
}

/// Why a call got no answer
#[derive(Debug, PartialEq)]
pub(crate) enum Failed {
    /// The service said no: the error's name
    Said(String),
    /// Nothing came in time, or there's no bus
    Lost(String),
}

/// A connection to the user's session bus
pub(crate) struct Bus {
    stream: UnixStream,
    serial: u32,
    /// This connection's own name (`:1.42`)
    pub(crate) name: String,
    /// What has come and wasn't asked for yet
    waiting: Vec<Message>,
    read: Vec<u8>,
}

/// One way in an address (`unix:path=/run/user/1000/bus,guid=...`)
fn socket(address: &str) -> Option<SocketAddr> {
    address.strip_prefix("unix:")?.split(',').find_map(|part| {
        let (key, value) = part.split_once('=')?;
        let value = super::unescape(value)?;
        match key {
            "path" => SocketAddr::from_pathname(std::ffi::OsString::from_vec(value)).ok(),
            "abstract" => SocketAddr::from_abstract_name(value).ok(),
            _ => None,
        }
    })
}

impl Bus {
    /// The user's bus, as the session says where it is
    pub(crate) fn session(limit: Duration) -> Result<Bus, Failed> {
        // Tests bring their own bus: this PC's isn't theirs
        if cfg!(test) {
            return Err(Failed::Lost("no session bus in tests".into()));
        }
        let address = super::variable("DBUS_SESSION_BUS_ADDRESS")
            .or_else(|| Some(format!("unix:path={}/bus", super::variable("XDG_RUNTIME_DIR")?.trim_end_matches('/'))))
            .ok_or_else(|| Failed::Lost("no session bus".into()))?;
        Bus::at(&address, limit)
    }

    pub(crate) fn at(address: &str, limit: Duration) -> Result<Bus, Failed> {
        let lost = |e: std::io::Error| Failed::Lost(e.to_string());
        let stream = address.split(';').filter_map(socket).find_map(|a| UnixStream::connect_addr(&a).ok()).ok_or_else(|| Failed::Lost("no session bus".into()))?;
        let mut bus = Bus { stream, serial: 0, name: String::new(), waiting: vec![], read: vec![] };
        let until = Instant::now() + limit;
        let _ = bus.stream.set_write_timeout(Some(limit));
        // Who this is goes with the socket; the bus is told to look there
        let uid: String = unsafe { libc::getuid() }.to_string().bytes().map(|b| format!("{b:02x}")).collect();
        bus.stream.write_all(format!("\0AUTH EXTERNAL {uid}\r\n").as_bytes()).map_err(lost)?;
        let mut line = Vec::new();
        while !line.ends_with(b"\r\n") && line.len() < 512 {
            bus.more(Some(until))?;
            line.append(&mut bus.read);
        }
        if !line.starts_with(b"OK ") {
            return Err(Failed::Lost("the session bus didn't let Evi in".into()));
        }
        bus.stream.write_all(b"BEGIN\r\n").map_err(lost)?;
        let hello = bus.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "Hello", vec![], limit)?;
        bus.name = hello.first().and_then(Value::text).unwrap_or_default().into();
        Ok(bus)
    }

    /// The socket itself. Shut, it ends any wait on it
    pub(crate) fn socket(&self) -> Option<UnixStream> {
        self.stream.try_clone().ok()
    }

    /// Reads what has come, waiting for it until then (None: however long it takes)
    fn more(&mut self, until: Option<Instant>) -> Result<(), Failed> {
        let lost = |e: std::io::Error| Failed::Lost(e.to_string());
        let left = match until {
            Some(u) => Some(u.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()).ok_or_else(|| Failed::Lost("no answer in time".into()))?),
            None => None,
        };
        self.stream.set_read_timeout(left).map_err(lost)?;
        let mut b = [0; 4096];
        match self.stream.read(&mut b) {
            Ok(0) => Err(Failed::Lost("the session bus closed".into())),
            Ok(n) => {
                self.read.extend(&b[..n]);
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Err(Failed::Lost("no answer in time".into())),
            Err(e) => Err(lost(e)),
        }
    }

    /// The next message that comes
    fn next(&mut self, until: Option<Instant>) -> Result<Message, Failed> {
        loop {
            while self.read.len() < 16 {
                self.more(until)?;
            }
            let n = Message::length(&self.read).ok_or_else(|| Failed::Lost("a D-Bus message that's too long".into()))?;
            while self.read.len() < n {
                self.more(until)?;
            }
            let one: Vec<u8> = self.read.drain(..n).collect();
            if let Some(m) = Message::read(&one).map_err(Failed::Lost)? {
                return Ok(m);
            }
        }
    }

    /// The first message, of those here and those still to come, that `wanted` takes
    pub(crate) fn wait(&mut self, limit: Option<Duration>, wanted: impl Fn(&Message) -> bool) -> Result<Message, Failed> {
        if let Some(i) = self.waiting.iter().position(&wanted) {
            return Ok(self.waiting.remove(i));
        }
        let until = limit.map(|l| Instant::now() + l);
        loop {
            let m = self.next(until)?;
            if wanted(&m) {
                return Ok(m);
            }
            // (signals nobody waits for don't pile up)
            if self.waiting.len() >= 64 {
                self.waiting.remove(0);
            }
            self.waiting.push(m);
        }
    }

    fn send(&mut self, mut m: Message) -> Result<u32, Failed> {
        self.serial += 1;
        m.serial = self.serial;
        self.stream.write_all(&m.write()).map_err(|e| Failed::Lost(e.to_string()))?;
        Ok(m.serial)
    }

    pub(crate) fn call(&mut self, to: &str, path: &str, interface: &str, member: &str, args: Vec<Value>, limit: Duration) -> Result<Vec<Value>, Failed> {
        let m = Message { path: path.into(), interface: interface.into(), member: member.into(), destination: to.into(), body: args, ..Message::new(Kind::Call) };
        let n = self.send(m)?;
        let m = self.wait(Some(limit), |m| m.answers == n && matches!(m.kind, Kind::Answer | Kind::Error))?;
        if m.kind == Kind::Error { Err(Failed::Said(m.error)) } else { Ok(m.body) }
    }

    /// Asks the bus for signals (they're not sent otherwise)
    pub(crate) fn listen(&mut self, rule: &str, limit: Duration) -> Result<(), Failed> {
        self.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "AddMatch", vec![Value::str(rule)], limit).map(|_| ())
    }
}

/// The other side, for tests: a service on a bus of their own
#[cfg(test)]
pub(crate) mod service {
    use super::*;
    use std::io::BufRead;

    /// A bus only this test knows (None: this PC has no dbus-daemon)
    pub(crate) struct Private {
        daemon: std::process::Child,
        pub(crate) address: String,
    }

    impl Private {
        pub(crate) fn new() -> Option<Private> {
            let mut daemon = std::process::Command::new("dbus-daemon")
                .args(["--session", "--nofork", "--nopidfile", "--print-address"])
                // (nothing of this PC is started for it)
                .env("XDG_DATA_DIRS", "/none").env("XDG_DATA_HOME", "/none")
                .stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null())
                .spawn().ok()?;
            let mut address = String::new();
            std::io::BufReader::new(daemon.stdout.take()?).read_line(&mut address).ok()?;
            Some(Private { daemon, address: address.trim().into() })
        }

        pub(crate) fn join(&self) -> Bus {
            Bus::at(&self.address, Duration::from_secs(5)).unwrap()
        }

        /// A service called `name`: `answer` gets each call and says what to answer (an error's name
        /// else) and which signals to send after it
        pub(crate) fn serve(&self, name: &str, mut answer: impl FnMut(&Message) -> (Result<Vec<Value>, String>, Vec<(String, String, String, Vec<Value>)>) + Send + 'static) {
            let mut bus = self.join();
            let got = bus.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "RequestName", vec![Value::str(name), Value::U32(0)], Duration::from_secs(5)).unwrap();
            assert_eq!(got, [Value::U32(1)]);
            std::thread::spawn(move || while let Ok(m) = bus.wait(None, |m| m.kind == Kind::Call) {
                let (body, signals) = answer(&m);
                let to = Message { answers: m.serial, destination: m.sender.clone(), ..Message::new(Kind::Answer) };
                let sent = bus.send(match body {
                    Ok(body) => Message { body, ..to },
                    Err(error) => Message { kind: Kind::Error, error, ..to },
                });
                for (path, interface, member, body) in signals {
                    let _ = bus.send(Message { path, interface, member, body, destination: m.sender.clone(), ..Message::new(Kind::Signal) });
                }
                if sent.is_err() {
                    break;
                }
            });
        }
    }

    impl Drop for Private {
        fn drop(&mut self) {
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Value> {
        vec![
            Value::str("caf\u{e9}"),
            Value::options(vec![("modal", Value::Bool(true)), ("name", Value::str("a.txt")), ("filters", Value::Array("(sa(us))".into(), vec![Value::Struct(vec![Value::str("TXT"), Value::Array("(us)".into(), vec![Value::Struct(vec![Value::U32(0), Value::str("*.txt")])])])]))]),
            Value::Array("(oayays)".into(), vec![]),
            Value::Struct(vec![Value::path("/a/b"), Value::bytes(b"\0\x01\xff"), Value::Byte(7), Value::U64(u64::MAX)]),
        ]
    }

    #[test]
    fn messages_come_back_as_they_went() {
        let m = Message { serial: 9, path: "/x".into(), member: "Do".into(), interface: "a.B".into(), destination: "a.b".into(), body: sample(), ..Message::new(Kind::Call) };
        let b = m.write();
        assert_eq!(Message::length(&b), Some(b.len()));
        let back = Message::read(&b).unwrap().unwrap();
        assert_eq!((back.serial, &*back.path, &*back.member, back.body), (9, "/x", "Do", sample()));
        // Cut off or with any byte changed: an error or another message, never a crash
        for n in 0..b.len() {
            let _ = Message::length(&b[..n]);
            let _ = Message::read(&b[..n]);
            for x in [0, 1, 0x7f, 0xff, b'a', b'(', b'v'] {
                let mut c = b.clone();
                c[n] = x;
                let _ = Message::length(&c);
                let _ = Message::read(&c);
            }
        }
    }

    #[test]
    fn kinds_are_told_apart() {
        for (s, n) in [("a{sv}u", 5), ("(sa(us))s", 8), ("aay", 3), ("u", 1)] {
            assert_eq!(first_kind(s.as_bytes()), Some(n), "{s}");
        }
        for s in ["", "a", "(s", "{s", ")", "()", "a()", "a{}"] {
            assert_eq!(first_kind(s.as_bytes()), None, "{s}");
        }
    }

    #[test]
    fn asks_a_service_on_a_real_bus() {
        let Some(private) = service::Private::new() else { return eprintln!("no dbus-daemon here") };
        private.serve("rest.evi.Test", |m| match &*m.member {
            "Echo" => (Ok(m.body.clone()), vec![("/x".into(), "rest.evi.Test".into(), "Echoed".into(), vec![Value::U32(3)])]),
            "Slow" => {
                std::thread::sleep(Duration::from_millis(1000));
                (Ok(vec![]), vec![])
            }
            _ => (Err("rest.evi.Test.No".into()), vec![]),
        });
        let mut bus = private.join();
        assert!(bus.name.starts_with(':'));
        let mut ask = |member: &str, args, limit| bus.call("rest.evi.Test", "/x", "rest.evi.Test", member, args, Duration::from_millis(limit));
        assert_eq!(ask("Echo", sample(), 2000), Ok(sample()));
        assert_eq!(ask("Else", vec![], 2000), Err(Failed::Said("rest.evi.Test.No".into())));
        let t = Instant::now();
        assert!(matches!(ask("Slow", vec![], 100), Err(Failed::Lost(_))) && t.elapsed() < Duration::from_millis(900));
        // The late answer isn't taken for this one's
        assert_eq!(ask("Echo", vec![Value::U32(1)], 5000), Ok(vec![Value::U32(1)]));
        assert_eq!(bus.wait(Some(Duration::from_secs(2)), |m| m.member == "Echoed").unwrap().body, [Value::U32(3)]);
        assert!(matches!(bus.call("rest.evi.Nobody", "/", "a.B", "C", vec![], Duration::from_secs(2)), Err(Failed::Said(e)) if e.ends_with("ServiceUnknown")));
        // The daemon answers for itself too: a second opinion on how messages are written
        let id = bus.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetConnectionUnixUser", vec![Value::str(&bus.name.clone())], Duration::from_secs(2));
        assert_eq!(id, Ok(vec![Value::U32(unsafe { libc::getuid() })]));
        // Shut from another thread, a wait ends
        let shut = bus.socket().unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let _ = shut.shutdown(std::net::Shutdown::Both);
        });
        assert!(bus.wait(None, |_| false).is_err());
    }

    #[test]
    fn addresses() {
        assert!(socket("unix:path=/run/user/1000/bus,guid=ab").unwrap().as_pathname().unwrap().ends_with("bus"));
        assert_eq!(socket("unix:abstract=/tmp/dbus-%41b").unwrap().as_abstract_name(), Some(&b"/tmp/dbus-Ab"[..]));
        assert!(socket("tcp:host=x").is_none() && socket("unix:guid=ab").is_none());
    }
}
