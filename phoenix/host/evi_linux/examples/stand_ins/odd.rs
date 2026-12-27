//! Gateway messages with something wrong: from good ones (sent.txt), with values gone, of another kind,
//! huge or cut. The same seed makes the same ones.

use serde_json::{json, Value};

pub struct Odd {
    good: Vec<Value>,
    seed: u64,
}

const TEXTS: [&str; 8] = ["", "\u{0}", "😀👩‍👩‍👧‍👦🏳️‍🌈", "\u{202e}gnol\u{202c}", "`````` ||**__~~", "\n\n\n", "\u{feff}é́́́́́́́́", "<@1002> <#7001> <:x:1> <t:99999999999999999999:R>"];

impl Odd {
    pub fn new(sent: &str, seed: u64) -> Odd {
        Odd { good: sent.lines().filter_map(|l| serde_json::from_str(l).ok()).collect(), seed: seed | 1 }
    }

    /// Below `n`
    pub fn up_to(&mut self, n: usize) -> usize {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed >> 11) as usize % n
    }

    fn text(&mut self) -> String {
        match self.up_to(400) {
            0 => "😀".repeat(260_000),
            1 => "a\n".repeat(500_000),
            2..=9 => "\"\\\u{1}".repeat(3000),
            k => TEXTS[k % TEXTS.len()].into(),
        }
    }

    fn value(&mut self) -> Value {
        match self.up_to(16) {
            0 => Value::Null,
            1 => json!(true),
            2 => json!(-1),
            3 => json!(u64::MAX),
            4 => json!(1e308),
            5 => json!([]),
            6 => json!({}),
            7 => json!("18446744073709551616"),
            8 => json!("99999999999999999999999999999999999999999"),
            9 => json!("-5"),
            10 => json!(501 + self.up_to(100)),
            11 => json!((501 + self.up_to(100)).to_string()),
            12 => json!([null, 1, "x", [], {}]),
            13 => (0..60).fold(json!("deep"), |v, _| json!([v])),
            _ => json!(self.text()),
        }
    }

    /// Something else in place of one of `v`'s values, or none
    fn spoil(&mut self, v: &mut Value) {
        let deeper = self.up_to(4) > 0;
        match v {
            Value::Object(o) if !o.is_empty() => {
                let k = o.keys().nth(self.up_to(o.len())).unwrap().clone();
                if deeper && (o[&k].is_object() || o[&k].is_array()) {
                    self.spoil(&mut o[&k]);
                } else if self.up_to(3) == 0 {
                    o.remove(&k);
                } else {
                    o[&k] = self.value();
                }
            }
            Value::Array(a) if !a.is_empty() => {
                let k = self.up_to(a.len());
                match self.up_to(6) {
                    0 => _ = a.remove(k),
                    1 if a[k].to_string().len() < 5000 => a.extend(vec![a[k].clone(); 300]),
                    _ if deeper => self.spoil(&mut a[k]),
                    _ => a[k] = self.value(),
                }
            }
            _ => *v = self.value(),
        }
    }

    /// Another message each time (so that plugins have something to say about it), one of a hundred
    fn another(&mut self, m: &mut Value) {
        let id = (501 + self.up_to(100)).to_string();
        for at in ["/d/id", "/d/message_id", "/d/messages/0/id", "/d/ids/0"] {
            if let Some(v) = m.pointer_mut(at).filter(|v| v.is_string()) {
                *v = json!(id);
            }
        }
    }

    pub fn message(&mut self) -> Vec<u8> {
        let which = self.up_to(self.good.len());
        let mut m = self.good[which].clone();
        self.another(&mut m);
        // (some stay good, so that there's something the odd ones are about)
        for _ in 0..self.up_to(4) {
            match m.get_mut("d") {
                Some(d) if self.up_to(12) > 0 => self.spoil(d),
                _ => self.spoil(&mut m),
            }
        }
        let mut b = m.to_string().into_bytes();
        match self.up_to(40) {
            0 => b.truncate(self.up_to(b.len()).max(1)),
            1 => {
                let k = self.up_to(b.len());
                b[k] = 0xff;
            }
            2 => b = [&b"{}"[..], b"[]", b"null", b"\"t\"", b"{", b"{\"t\":\"", b"{\"t\":\"READY\"}", b"{\"t\":\"MESSAGE_DELETE\",\"d\":"][self.up_to(8)].to_vec(),
            3 => b.splice(0..0, *b"  ").for_each(drop),
            _ => {}
        }
        b
    }

    /// The `d` of a good message of this name, spoiled
    #[allow(dead_code)]
    pub fn data(&mut self, name: &str) -> Value {
        let mut d = self.good.iter().find(|m| m["t"] == name).map(|m| m["d"].clone()).unwrap_or_default();
        for _ in 0..self.up_to(4) {
            self.spoil(&mut d);
        }
        d
    }
}

/// What of the process's memory is its own, in KB
pub fn memory() -> String {
    let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines().filter(|l| l.starts_with("RssAnon") || l.starts_with("Threads")).collect::<Vec<_>>().join(" ").replace('\t', " ")
}
