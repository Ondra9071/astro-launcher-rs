//! Unreal Engine `.ini` files. Unknown content is kept as it is.

use std::{fs, io, path::Path};

pub const SETTINGS: &str = "/Script/Astro.AstroServerSettings";

#[derive(Default)]
pub struct Ini {
    lines: Vec<String>,
}

fn section_of(line: &str) -> Option<&str> {
    line.trim().strip_prefix('[')?.strip_suffix(']')
}

fn key_value(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    if line.starts_with([';', '#']) {
        return None;
    }
    let (k, v) = line.split_once('=')?;
    Some((k.trim_end(), v.trim()))
}

impl Ini {
    pub fn parse(text: &str) -> Self {
        Self { lines: text.lines().map(str::to_owned).collect() }
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(Self::parse(&decode(&bytes))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        let mut inside = false;
        for line in &self.lines {
            if let Some(s) = section_of(line) {
                inside = s == section;
            } else if inside
                && let Some((k, v)) = key_value(line)
                && k == key
            {
                return Some(v);
            }
        }
        None
    }

    pub fn set(&mut self, section: &str, key: &str, value: &str) {
        let new = format!("{key}={value}");
        let mut out = Vec::with_capacity(self.lines.len() + 2);
        let (mut inside, mut written) = (false, false);
        // Where the section ends, without trailing blank lines.
        let mut insert_at = None;
        for line in self.lines.drain(..) {
            if let Some(s) = section_of(&line) {
                inside = s == section;
            } else if inside && key_value(&line).is_some_and(|(k, _)| k == key) {
                if !written {
                    out.push(new.clone());
                    written = true;
                }
                continue;
            }
            let blank = line.trim().is_empty();
            out.push(line);
            if inside && !blank {
                insert_at = Some(out.len());
            }
        }
        if !written {
            match insert_at {
                Some(i) => out.insert(i, new),
                None => {
                    if !out.is_empty() {
                        out.push(String::new());
                    }
                    out.push(format!("[{section}]"));
                    out.push(new);
                }
            }
        }
        self.lines = out;
    }

    pub fn text(&self) -> String {
        self.lines.iter().flat_map(|l| [l.as_str(), "\r\n"]).collect()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        crate::sys::write_atomic(path, self.text().as_bytes())
    }
}

/// Windows editors may save UTF-16 or add a BOM.
fn decode(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], conv: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| conv(*c)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_unknown_content_and_collapses_duplicates() {
        let mut ini = Ini::parse("; note\r\n[A]\r\nX=1\r\nP=(a=1)\r\nP=(a=2)\r\nX=2\r\n\r\n[B]\r\nX=9\r\n");
        ini.set("A", "X", "5");
        ini.set("A", "New", "n");
        ini.set("C", "Y", "z");
        assert_eq!(
            ini.text(),
            "; note\r\n[A]\r\nX=5\r\nP=(a=1)\r\nP=(a=2)\r\nNew=n\r\n\r\n[B]\r\nX=9\r\n\r\n[C]\r\nY=z\r\n"
        );
        assert_eq!(ini.get("B", "X"), Some("9"));
        assert_eq!(ini.get("B", "Y"), None);
    }

    #[test]
    fn fills_an_empty_section() {
        let mut ini = Ini::parse("[A]\n[B]\n");
        ini.set("A", "K", "v");
        assert_eq!(ini.text(), "[A]\r\nK=v\r\n[B]\r\n");
    }

    #[test]
    fn reads_files_from_windows_editors() {
        let text = "ServerName=Zoë’s Größe";
        let mut utf16 = vec![0xFF, 0xFE];
        utf16.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let bom = [b"\xEF\xBB\xBF", text.as_bytes()].concat();
        for bytes in [utf16.as_slice(), &bom, text.as_bytes()] {
            assert_eq!(decode(bytes), text);
        }
    }
}
