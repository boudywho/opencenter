//! Tiny JSON writer.
//!
//! A machine-readable readout is useful for monitoring, but pulling a
//! serialization crate into a program whose selling point is "no dependencies you
//! cannot audit" is not. This writer emits valid JSON for the handful of shapes
//! `opencenter` produces and nothing else.

use core::fmt::Write as _;

/// Builder for a single JSON object.
#[derive(Default)]
pub struct Obj {
    buf: String,
    first: bool,
}

impl Obj {
    pub fn new() -> Obj {
        Obj {
            buf: String::from("{"),
            first: true,
        }
    }

    fn sep(&mut self) {
        if !self.first {
            self.buf.push(',');
        }
        self.first = false;
    }

    pub fn raw(&mut self, key: &str, value: &str) -> &mut Self {
        self.sep();
        escape_into(&mut self.buf, key);
        self.buf.push(':');
        self.buf.push_str(value);
        self
    }

    pub fn num(&mut self, key: &str, v: impl Into<i64>) -> &mut Self {
        self.raw(key, &v.into().to_string())
    }

    pub fn bool(&mut self, key: &str, v: bool) -> &mut Self {
        self.raw(key, if v { "true" } else { "false" })
    }

    pub fn str(&mut self, key: &str, v: &str) -> &mut Self {
        let mut s = String::with_capacity(v.len() + 2);
        escape_into(&mut s, v);
        self.raw(key, &s)
    }

    pub fn arr(&mut self, key: &str, values: &[u8]) -> &mut Self {
        let mut s = String::from("[");
        for (i, v) in values.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(s, "{v}");
        }
        s.push(']');
        self.raw(key, &s)
    }

    pub fn obj(&mut self, key: &str, inner: &Obj) -> &mut Self {
        // A nested object is written with its closing brace, unlike the top-level
        // builder which closes in `finish()`.
        let mut s = inner.buf.clone();
        s.push('}');
        self.raw(key, &s)
    }

    pub fn finish(mut self) -> String {
        self.buf.push('}');
        self.buf
    }

}

/// Minimal JSON string escaping (`"`, `\`, control characters).
#[cfg_attr(not(test), allow(dead_code))]
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    escape_into(&mut out, s);
    out
}

fn escape_into(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_quotes_and_controls() {
        assert_eq!(escape("a\"b"), "\"a\\\"b\"");
        assert_eq!(escape("tab\there"), "\"tab\\there\"");
        assert_eq!(escape("\u{1}"), "\"\\u0001\"");
        assert_eq!(escape("plain"), "\"plain\"");
    }

    #[test]
    fn builds_nested_object() {
        let mut inner = Obj::new();
        inner.num("a", 1).bool("b", true);
        let mut outer = Obj::new();
        outer.str("name", "x").obj("in", &inner).arr("pts", &[1, 2, 3]);
        assert_eq!(
            outer.finish(),
            r#"{"name":"x","in":{"a":1,"b":true},"pts":[1,2,3]}"#
        );
    }
}
