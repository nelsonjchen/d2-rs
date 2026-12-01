// SPDX-License-Identifier: MPL-2.0
// The subset of Go encoding/xml's strict Decoder.Token behavior that d2svg's
// font-corpus and theme-pruning scans depend on: namespace translation,
// unescaped character data (including CDATA), matched end tags, and errors
// where Go reports them (bad entities, unmatched tags, malformed attributes,
// illegal characters).

use std::collections::HashMap;

pub(crate) const XML_URL: &str = "http://www.w3.org/XML/1998/namespace";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Name {
    pub space: String,
    pub local: String,
}

#[derive(Clone, Debug)]
pub(crate) struct Attr {
    pub name: Name,
    pub value: String,
}

#[derive(Clone, Debug)]
pub(crate) enum Token {
    Start { name: Name, attrs: Vec<Attr> },
    End { name: Name },
    CharData(String),
    Comment,
    ProcInst,
    Directive,
}

/// Tokenizes a complete document; `None` is any decoder error before clean EOF.
pub(crate) fn tokens(source: &str) -> Option<Vec<Token>> {
    let mut decoder = Decoder::new(source);
    let mut out = Vec::new();
    loop {
        match decoder.token() {
            Ok(Some(token)) => out.push(token),
            Ok(None) => return Some(out),
            Err(()) => return None,
        }
    }
}

/// encoding/xml Decoder, for a fragment of sibling elements. `token` returns
/// `Ok(None)` at clean EOF and `Err(())` on a syntax error or an unclosed stack.
pub(crate) struct Decoder<'a> {
    source: &'a str,
    i: usize,
    stack: Vec<(String, HashMap<String, String>)>,
    pending: Option<Token>,
    text: String,
    eof: bool,
    err: bool,
}

impl<'a> Decoder<'a> {
    pub(crate) fn new(source: &'a str) -> Self {
        Self {
            source,
            i: 0,
            stack: Vec::new(),
            pending: None,
            text: String::new(),
            eof: false,
            err: false,
        }
    }

    pub(crate) fn token(&mut self) -> Result<Option<Token>, ()> {
        if self.err {
            return Err(());
        }
        if let Some(token) = self.pending.take() {
            return Ok(Some(token));
        }
        if self.eof {
            return Ok(None);
        }
        let bytes = self.source.as_bytes();
        loop {
            if self.i >= bytes.len() {
                if !self.text.is_empty() {
                    return Ok(Some(Token::CharData(std::mem::take(&mut self.text))));
                }
                self.eof = true;
                if !self.stack.is_empty() {
                    return self.fail();
                }
                return Ok(None);
            }
            if bytes[self.i] != b'<' {
                let end = self.source[self.i..]
                    .find('<')
                    .map_or(bytes.len(), |n| n + self.i);
                let Some(text) = unescape(&self.source[self.i..end]) else {
                    return self.fail();
                };
                self.text.push_str(&text);
                self.i = end;
                continue;
            }
            let rest = &self.source[self.i..];
            if let Some(after) = rest.strip_prefix("<![CDATA[") {
                let Some(end) = after.find("]]>") else {
                    return self.fail();
                };
                if check_chars(&after[..end]).is_none() {
                    return self.fail();
                }
                self.text.push_str(&after[..end]);
                self.i += 9 + end + 3;
                continue;
            }
            if !self.text.is_empty() {
                return Ok(Some(Token::CharData(std::mem::take(&mut self.text))));
            }
            return self.parse_markup();
        }
    }

    fn fail(&mut self) -> Result<Option<Token>, ()> {
        self.err = true;
        Err(())
    }

    fn parse_markup(&mut self) -> Result<Option<Token>, ()> {
        let bytes = self.source.as_bytes();
        let rest = &self.source[self.i..];
        if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else {
                return self.fail();
            };
            self.i += 4 + end + 3;
            return Ok(Some(Token::Comment));
        }
        if let Some(after) = rest.strip_prefix("<?") {
            let Some(end) = after.find("?>") else {
                return self.fail();
            };
            self.i += 2 + end + 2;
            return Ok(Some(Token::ProcInst));
        }
        if rest.starts_with("<!") {
            let Some(end) = rest.find('>') else {
                return self.fail();
            };
            self.i += end + 1;
            return Ok(Some(Token::Directive));
        }
        if let Some(after) = rest.strip_prefix("</") {
            let Some(end) = after.find('>') else {
                return self.fail();
            };
            let raw = after[..end].trim_end();
            let Some((open, namespaces)) = self.stack.pop() else {
                return self.fail();
            };
            if open != raw {
                return self.fail();
            }
            self.i += 2 + end + 1;
            return Ok(Some(Token::End {
                name: translate(raw, &namespaces, true),
            }));
        }
        let mut j = self.i + 1;
        let name_start = j;
        while j < bytes.len() && is_name_byte(bytes[j]) {
            j += 1;
        }
        if j == name_start {
            return self.fail();
        }
        let raw_name = &self.source[name_start..j];
        let mut raw_attrs = Vec::new();
        let self_closing;
        loop {
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            match bytes.get(j) {
                Some(b'>') => {
                    self_closing = false;
                    j += 1;
                    break;
                }
                Some(b'/') => {
                    if bytes.get(j + 1) != Some(&b'>') {
                        return self.fail();
                    }
                    self_closing = true;
                    j += 2;
                    break;
                }
                Some(_) => {}
                None => return self.fail(),
            }
            let attr_start = j;
            while j < bytes.len() && is_name_byte(bytes[j]) {
                j += 1;
            }
            if j == attr_start {
                return self.fail();
            }
            let attr_name = &self.source[attr_start..j];
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if bytes.get(j) != Some(&b'=') {
                return self.fail();
            }
            j += 1;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let Some(quote) = bytes.get(j).copied() else {
                return self.fail();
            };
            if quote != b'"' && quote != b'\'' {
                return self.fail();
            }
            let value_start = j + 1;
            let Some(rel) = self.source[value_start..].find(quote as char) else {
                return self.fail();
            };
            let value_end = rel + value_start;
            let raw = &self.source[value_start..value_end];
            if raw.contains('<') {
                return self.fail();
            }
            let Some(value) = unescape(raw) else {
                return self.fail();
            };
            raw_attrs.push((attr_name, value));
            j = value_end + 1;
        }
        let mut namespaces = self
            .stack
            .last()
            .map(|(_, ns)| ns.clone())
            .unwrap_or_default();
        for (name, value) in &raw_attrs {
            if *name == "xmlns" {
                namespaces.insert(String::new(), value.clone());
            } else if let Some(prefix) = name.strip_prefix("xmlns:") {
                namespaces.insert(prefix.to_owned(), value.clone());
            }
        }
        let name = translate(raw_name, &namespaces, true);
        let attrs = raw_attrs
            .into_iter()
            .map(|(attr, value)| Attr {
                name: translate(attr, &namespaces, false),
                value,
            })
            .collect();
        let start = Token::Start {
            name: name.clone(),
            attrs,
        };
        if self_closing {
            self.pending = Some(Token::End { name });
        } else {
            self.stack.push((raw_name.to_owned(), namespaces));
        }
        self.i = j;
        Ok(Some(start))
    }
}

/// encoding/xml Decoder.translate.
fn translate(raw: &str, namespaces: &HashMap<String, String>, element: bool) -> Name {
    let (prefix, local) = match raw.split_once(':') {
        Some((prefix, local)) if !prefix.is_empty() && !local.is_empty() => (prefix, local),
        _ => ("", raw),
    };
    let space = match prefix {
        "xmlns" => "xmlns".to_owned(),
        "xml" => XML_URL.to_owned(),
        "" if !element => String::new(),
        _ => namespaces
            .get(prefix)
            .cloned()
            .unwrap_or_else(|| prefix.to_owned()),
    };
    if raw == "xmlns" {
        return Name {
            space: String::new(),
            local: "xmlns".into(),
        };
    }
    Name {
        space,
        local: local.to_owned(),
    }
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':') || b >= 0x80
}

fn check_chars(text: &str) -> Option<()> {
    text.chars()
        .all(|c| {
            let r = c as u32;
            r == 0x09
                || r == 0x0A
                || r == 0x0D
                || (0x20..=0xD7FF).contains(&r)
                || (0xE000..=0xFFFD).contains(&r)
                || r >= 0x10000
        })
        .then_some(())
}

/// Character data / attribute unescaping (strict entities; `\r\n` → `\n`).
fn unescape(raw: &str) -> Option<String> {
    check_chars(raw)?;
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(index) = rest.find('&') {
        out.push_str(&rest[..index]);
        let end = rest[index..].find(';')? + index;
        let entity = &rest[index + 1..end];
        let c = match entity {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "apos" => '\'',
            "quot" => '"',
            _ => {
                let number = entity.strip_prefix('#')?;
                let code = if let Some(hex) = number.strip_prefix('x') {
                    u32::from_str_radix(hex, 16).ok()?
                } else {
                    number.parse().ok()?
                };
                char::from_u32(code)?
            }
        };
        out.push(c);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Some(out.replace("\r\n", "\n").replace('\r', "\n"))
}
