//! Reader for the reference vectors written by `tools/oracles/make_imgproc_vectors.py`.

#![allow(
    dead_code,
    reason = "each test binary uses a different part of this module"
)]

use std::collections::BTreeMap;

/// One case: its name, its `key=value` parameters, and its blobs (`in`, `out`, ...).
pub struct Case {
    pub name: String,
    params: BTreeMap<String, String>,
    bytes: BTreeMap<String, Vec<u8>>,
    words: BTreeMap<String, Vec<u32>>,
}

impl Case {
    pub fn text(&self, key: &str) -> &str {
        self.params
            .get(key)
            .unwrap_or_else(|| panic!("case {}: no parameter {key}", self.name))
    }

    pub fn uint(&self, key: &str) -> u32 {
        self.text(key)
            .parse()
            .unwrap_or_else(|_| panic!("case {}: {key} is not an integer", self.name))
    }

    pub fn float(&self, key: &str) -> f64 {
        self.text(key)
            .parse()
            .unwrap_or_else(|_| panic!("case {}: {key} is not a number", self.name))
    }

    pub fn bytes(&self, tag: &str) -> &[u8] {
        self.bytes
            .get(tag)
            .unwrap_or_else(|| panic!("case {}: no blob {tag}", self.name))
    }

    pub fn words(&self, tag: &str) -> &[u32] {
        self.words
            .get(tag)
            .unwrap_or_else(|| panic!("case {}: no list {tag}", self.name))
    }
}

fn from_hex(s: &str) -> Vec<u8> {
    assert!(s.len() % 2 == 0, "odd hex length");
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).expect("hex digit"))
        .collect()
}

/// Parse a vector file.
pub fn cases(text: &str) -> Vec<Case> {
    let mut out: Vec<Case> = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("case ") {
            let mut parts = rest.split(' ');
            let name = parts.next().expect("case name").to_string();
            let params = parts
                .filter_map(|kv| kv.split_once('='))
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            out.push(Case {
                name,
                params,
                bytes: BTreeMap::new(),
                words: BTreeMap::new(),
            });
        } else {
            let (tag, data) = line.split_once(' ').unwrap_or((line, ""));
            let case = out.last_mut().expect("blob before any case");
            if tag.ends_with("32") {
                let v = data
                    .split(' ')
                    .filter(|t| !t.is_empty())
                    .map(|t| t.parse().expect("u32"))
                    .collect();
                case.words.insert(tag.to_string(), v);
            } else {
                case.bytes.insert(tag.to_string(), from_hex(data));
            }
        }
    }
    out
}
