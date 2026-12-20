use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;

const LANGS: &[&str] = &["ar", "de", "el", "es", "fr", "pt"];

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let strings_root = manifest_dir.join("strings");

    println!("cargo:rerun-if-changed={}", strings_root.display());

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let mut generated = String::from("pub fn embedded_json(code: &str) -> Option<&'static str> {\n    match code {\n");

    for &lang in LANGS {
        let dir = strings_root.join(lang);
        let mut merged: BTreeMap<String, String> = BTreeMap::new();
        if dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&dir) {
                let mut files: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
                    .collect();
                files.sort();
                for path in files {
                    println!("cargo:rerun-if-changed={}", path.display());
                    if let Ok(raw) = fs::read_to_string(&path) {
                        if let Ok(map) = parse_flat_json_map(&raw) {
                            for (k, v) in map {
                                merged.insert(k, v);
                            }
                        }
                    }
                }
            }
        }
        let out_file = out_dir.join(format!("strings_{lang}.json"));
        let json_out = encode_json_map(&merged);
        fs::write(&out_file, json_out).expect("failed to write merged strings json");
        generated.push_str(&format!(
            "        \"{lang}\" => Some(include_str!(concat!(env!(\"OUT_DIR\"), \"/strings_{lang}.json\"))),\n"
        ));
    }

    generated.push_str("        _ => None,\n    }\n}\n");
    fs::write(out_dir.join("embedded_strings.rs"), generated)
        .expect("failed to write embedded_strings.rs");
}

/// Minimal dependency-free parser for flat `{"key": "value", ...}` UTF-8 JSON objects.
fn parse_flat_json_map(input: &str) -> Result<Vec<(String, String)>, ()> {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    // Skip UTF-8 BOM if present
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        i = 3;
    }
    let mut out = Vec::new();
    skip_ws(bytes, &mut i);
    if i >= bytes.len() || bytes[i] != b'{' {
        return Err(());
    }
    i += 1;
    loop {
        skip_ws(bytes, &mut i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'}' {
            break;
        }
        if bytes[i] == b',' {
            i += 1;
            continue;
        }
        let key = parse_json_string(bytes, &mut i)?;
        skip_ws(bytes, &mut i);
        if i >= bytes.len() || bytes[i] != b':' {
            return Err(());
        }
        i += 1;
        skip_ws(bytes, &mut i);
        let val = parse_json_string(bytes, &mut i)?;
        out.push((key, val));
    }
    Ok(out)
}

fn skip_ws(b: &[u8], i: &mut usize) {
    while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\r' | b'\n') {
        *i += 1;
    }
}

fn parse_json_string(b: &[u8], i: &mut usize) -> Result<String, ()> {
    if *i >= b.len() || b[*i] != b'"' {
        return Err(());
    }
    *i += 1;
    let mut s = String::new();
    while *i < b.len() {
        let ch = b[*i];
        if ch == b'"' {
            *i += 1;
            return Ok(s);
        }
        if ch == b'\\' {
            *i += 1;
            if *i >= b.len() {
                return Err(());
            }
            match b[*i] {
                b'"' => { s.push('"'); *i += 1; }
                b'\\' => { s.push('\\'); *i += 1; }
                b'/' => { s.push('/'); *i += 1; }
                b'n' => { s.push('\n'); *i += 1; }
                b'r' => { s.push('\r'); *i += 1; }
                b't' => { s.push('\t'); *i += 1; }
                b'b' => { s.push('\u{0008}'); *i += 1; }
                b'f' => { s.push('\u{000C}'); *i += 1; }
                b'u' => {
                    *i += 1;
                    if *i + 4 > b.len() {
                        return Err(());
                    }
                    let hex = std::str::from_utf8(&b[*i..*i + 4]).map_err(|_| ())?;
                    let code = u16::from_str_radix(hex, 16).map_err(|_| ())?;
                    *i += 4;
                    if (0xD800..=0xDBFF).contains(&code)
                        && *i + 6 <= b.len()
                        && b[*i] == b'\\'
                        && b[*i + 1] == b'u'
                    {
                        let hex2 = std::str::from_utf8(&b[*i + 2..*i + 6]).map_err(|_| ())?;
                        let low = u16::from_str_radix(hex2, 16).map_err(|_| ())?;
                        *i += 6;
                        let combined = 0x10000
                            + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
                        if let Some(c) = char::from_u32(combined) {
                            s.push(c);
                        }
                    } else if let Some(c) = char::from_u32(code as u32) {
                        s.push(c);
                    }
                }
                other => { s.push(other as char); *i += 1; }
            }
        } else {
            // Copy valid UTF-8 sequence
            let rest = std::str::from_utf8(&b[*i..]).map_err(|_| ())?;
            let c = rest.chars().next().ok_or(())?;
            s.push(c);
            *i += c.len_utf8();
        }
    }
    Err(())
}

fn encode_json_map(map: &BTreeMap<String, String>) -> String {
    let mut out = String::from("{\n");
    let len = map.len();
    for (idx, (k, v)) in map.iter().enumerate() {
        out.push_str("  \"");
        push_escaped(&mut out, k);
        out.push_str("\": \"");
        push_escaped(&mut out, v);
        out.push('"');
        if idx + 1 < len {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str("}\n");
    out
}

fn push_escaped(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
}
