//! Taking the secrets a peko typed out of what a page or a window shows
//! back.
//!
//! What is read is not always the value as it was typed: line breaks
//! become spaces, long text is cut (`…`, or a field that takes only so
//! many characters), and an address, a page's source, JSON or a script
//! writes characters another way (`%20`, `&amp;`, `\n`, `\u0026`).

use std::cmp::Reverse;
use std::ops::Range;

use super::secret_requests::MIN_REDACTED_LEN;

/// What a line of a page or a window has between a field's label and what
/// the field holds.
const FIELD_VALUE: &[u8] = b" = \"";

/// `text` with every value of `typed` (name, value) replaced by its name.
/// Values shorter than [`MIN_REDACTED_LEN`] would hit ordinary text and are
/// left.
#[must_use]
pub fn scrub(text: &str, typed: &[(String, String)]) -> String {
    let mut typed: Vec<_> = typed
        .iter()
        .filter(|(_, value)| value.len() >= MIN_REDACTED_LEN)
        .collect();
    if typed.is_empty() {
        return text.to_string();
    }
    // One value may be the beginning of another.
    typed.sort_by_key(|(_, value)| Reverse(value.len()));
    let plain: Vec<_> = typed
        .iter()
        .map(|(name, value)| (name.as_str(), Plain::of(value).bytes))
        .filter(|(_, value)| value.len() >= MIN_REDACTED_LEN)
        .collect();
    let mut scrubbed = String::with_capacity(text.len());
    let mut copied = 0;
    for (name, place) in Plain::of(text).places_of(&plain, text) {
        scrubbed.push_str(&text[copied..place.start]);
        scrubbed.push_str(&format!("[secret:{name}]"));
        copied = place.end;
    }
    scrubbed.push_str(&text[copied..]);
    // A value beside text that reads as a code by chance is only found as
    // it was typed.
    for (name, value) in typed {
        if scrubbed.contains(value.as_str()) {
            scrubbed = scrubbed.replace(value.as_str(), &format!("[secret:{name}]"));
        }
    }
    scrubbed
}

/// Text without its spacing and without other ways of writing a character,
/// and where in the text each byte of it is.
struct Plain {
    bytes: Vec<u8>,
    places: Vec<Range<usize>>,
}

impl Plain {
    fn with_capacity(len: usize) -> Self {
        Self {
            bytes: Vec::with_capacity(len),
            places: Vec::with_capacity(len),
        }
    }

    fn of(text: &str) -> Self {
        let mut read = Self::with_capacity(text.len());
        for (at, byte) in text.bytes().enumerate() {
            read.push(byte, at..at + 1);
            // What a code stands for may end another: an address inside an
            // address is written twice over.
            while let Some((many, stands_for)) = written(&read.bytes) {
                let from = read.bytes.len() - many;
                let place = read.places[from].start..at + 1;
                read.bytes.truncate(from);
                read.places.truncate(from);
                for byte in stands_for {
                    read.push(byte, place.clone());
                }
            }
        }
        let mut plain = Self::with_capacity(read.bytes.len());
        let mut at = 0;
        while at < read.bytes.len() {
            if let Some((many, stands_for)) = alike(&read.bytes[at..]) {
                if let Some(byte) = stands_for {
                    plain.push(byte, read.places[at].clone());
                }
                at += many;
            } else {
                plain.push(read.bytes[at], read.places[at].clone());
                at += 1;
            }
        }
        plain
    }

    fn push(&mut self, byte: u8, place: Range<usize>) {
        self.bytes.push(byte);
        self.places.push(place);
    }

    /// Where the values of `typed` (name, plain value) are in `text`, which
    /// this is the plain form of.
    fn places_of<'a>(
        &self,
        typed: &[(&'a str, Vec<u8>)],
        text: &str,
    ) -> Vec<(&'a str, Range<usize>)> {
        let mut places = Vec::new();
        let mut at = 0;
        while at < self.bytes.len() {
            // The longest there, and of two alike the whole one.
            let found = typed
                .iter()
                .rev()
                .filter_map(|(name, value)| {
                    let n = self.shown(at, value, text)?;
                    Some((n, n == value.len(), *name))
                })
                .max_by_key(|(n, whole, _)| (*n, *whole));
            if let Some((n, _, name)) = found {
                let place = self.places[at].start..self.places[at + n - 1].end;
                places.push((name, place));
                at += n;
            } else {
                at += 1;
            }
        }
        places
    }

    /// How much of `value` is at `at`: all of it, or its beginning when the
    /// rest was cut.
    fn shown(&self, at: usize, value: &[u8], text: &str) -> Option<usize> {
        let here = &self.bytes[at..];
        let same = here.iter().zip(value).take_while(|(a, b)| a == b).count();
        if same == 0 {
            return None;
        }
        // A field that takes only so many characters shows no `…`.
        let in_field = || text.as_bytes()[..self.places[at].start].ends_with(FIELD_VALUE);
        // Not into a character that only begins alike.
        let whole = (0..=same)
            .rev()
            .find(|n| value.get(*n).is_none_or(|b| b & 0xC0 != 0x80));
        let is_it = |n: &usize| {
            let after = &here[*n..];
            *n == value.len()
                || *n >= MIN_REDACTED_LEN
                    && (is_cut(after) || after.starts_with(b"'") && in_field())
        };
        // Nor into one of which only the `&` or `%` was left.
        let ends = [Some(same), whole, same.checked_sub(1)];
        ends.into_iter().flatten().find(is_it)
    }
}

/// A character that `text` ends in written as `%2F`, `&lt;`, `&#47;`,
/// `\n`, `\/`, `\x2f` or `\u002f`: how many bytes that takes, and what it
/// stands for.
fn written(text: &[u8]) -> Option<(usize, Vec<u8>)> {
    let last = *text.last()?;
    let len = text.len();
    let character = |many: usize, is: char| Some((many, is.to_string().into_bytes()));
    match last {
        b';' => {
            let back = text.iter().rev().take(10).position(|b| *b == b'&')?;
            let name = std::str::from_utf8(&text[len - back..len - 1]).ok()?;
            let is = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                _ => {
                    let number = name.strip_prefix('#')?;
                    let hex = number.strip_prefix(['x', 'X']);
                    let code =
                        hex.map_or_else(|| number.parse(), |hex| u32::from_str_radix(hex, 16));
                    char::from_u32(code.ok()?)?
                }
            };
            character(back + 1, is)
        }
        b'"' | b'\'' | b'/' | b'\\' | b'n' | b'r' | b't' if text[..len - 1].ends_with(b"\\") => {
            let spacing = last.is_ascii_alphabetic();
            Some((2, vec![if spacing { b' ' } else { last }]))
        }
        _ if last.is_ascii_hexdigit() => {
            // The number in the `digits` at the end, after `mark`.
            let after = |text: &[u8], mark: &[u8], digits: usize| {
                let (before, number) = text.split_at_checked(text.len().checked_sub(digits)?)?;
                let is_number = before.ends_with(mark) && number.iter().all(u8::is_ascii_hexdigit);
                let number = std::str::from_utf8(number).ok().filter(|_| is_number)?;
                u32::from_str_radix(number, 16).ok()
            };
            if let Some(byte) = after(text, b"%", 2) {
                return Some((3, vec![u8::try_from(byte).ok()?]));
            }
            if let Some(code) = after(text, b"\\x", 2) {
                return character(4, char::from_u32(code)?);
            }
            let code = after(text, b"\\u", 4)?;
            if let Some(is) = char::from_u32(code) {
                return character(6, is);
            }
            // The second half of a character written as two.
            let first = after(&text[..len - 6], b"\\u", 4)?;
            let halves = [u16::try_from(first).ok()?, u16::try_from(code).ok()?];
            let is = char::decode_utf16(halves).next()?.ok()?;
            character(12, is)
        }
        _ => None,
    }
}

/// What is read as nothing (spacing, the `+` an address has for a space,
/// and a backslash, which one more level of writing doubles) or as another
/// (the quote that stands for another inside quotes): how many bytes, and
/// what they are read as.
fn alike(text: &[u8]) -> Option<(usize, Option<u8>)> {
    let first = *text.first()?;
    if first == b'"' {
        return Some((1, Some(b'\'')));
    }
    if first == b'\\' {
        return (!is_cut(text)).then_some((1, None));
    }
    if first.is_ascii() {
        let spacing = first.is_ascii_whitespace() || matches!(first, b'+' | 0x0B);
        return spacing.then_some((1, None));
    }
    (2..=3).find_map(|many| {
        let character = std::str::from_utf8(text.get(..many)?)
            .ok()?
            .chars()
            .next()?;
        let spacing = character.is_whitespace() || character == '\u{FEFF}';
        spacing.then_some((many, None))
    })
}

/// Whether text was cut here, perhaps within a character written as `%2F`,
/// `&lt;` or `\u002f`.
fn is_cut(text: &[u8]) -> bool {
    let digits = |from: usize, most: usize| {
        let number = text.iter().skip(from).take(most);
        from + number.take_while(|b| b.is_ascii_hexdigit()).count()
    };
    let partly = match text.first() {
        Some(b'%') => digits(1, 1),
        Some(b'\\') => match text.get(1) {
            Some(b'u') => digits(2, 3),
            Some(b'x') => digits(2, 1),
            _ => 1,
        },
        Some(b'&') => {
            let name = text[1..].iter().take(8);
            name.take_while(|b| b.is_ascii_alphanumeric() || **b == b'#')
                .count()
                + 1
        }
        _ => 0,
    };
    text[partly..].starts_with("…".as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrubbed(value: &str, text: &str) -> String {
        scrub(text, &[("KEY".into(), value.into())])
    }

    #[test]
    fn a_value_is_taken_out_however_it_is_written() {
        let key = "-----BEGIN KEY-----\nZm9v+mFy/ZXhh\nbXBsZQ==\n-----END KEY-----";
        assert_eq!(scrubbed(key, &format!("a {key} b")), "a [secret:KEY] b");
        let on_one_line = key.replace('\n', " ");
        assert_eq!(
            scrubbed(key, &format!("field \"Area\" = \"{on_one_line}\"")),
            "field \"Area\" = \"[secret:KEY]\""
        );

        let value = "p&ss <w>ör\"d/1+2'3 é";
        for written in [
            "p&amp;ss &lt;w&gt;ör&quot;d/1+2&#39;3 é",
            "p&amp;ss &lt;w&gt;&#xF6;r&quot;d/1+2&#x27;3&nbsp;&#233;",
            "p%26ss%20%3Cw%3E%C3%B6r%22d%2F1%2B2%273%20%C3%A9",
            "p%26ss+%3cw%3e%c3%b6r%22d/1%2b2'3+%c3%a9",
            // Inside another address.
            "p%2526ss%2520%253Cw%253E%25C3%25B6r%2522d%252F1%252B2%25273%2520%25C3%25A9",
        ] {
            assert_eq!(
                scrubbed(value, &format!("[4] link \"Next\" /go?pw={written}&page=2")),
                "[4] link \"Next\" /go?pw=[secret:KEY]&page=2",
                "{written}"
            );
        }
        // JSON, a script, and JSON inside JSON.
        for written in [
            r#"p&ss <w>ör\"d/1+2'3 é"#,
            r#"p\u0026ss \u003Cw\u003e\u00f6r\"d\/1+2\u00273\u00a0\u00e9"#,
            r#"p\x26ss \x3cw\x3e\xf6r\"d\/1+2\'3 \xE9"#,
            r#"p&ss <w>ör\\\"d/1+2'3 é"#,
            r#"p\\u0026ss <w>ör\\\"d\\\/1+2'3\\n\\u00e9"#,
        ] {
            assert_eq!(
                scrubbed(value, &format!(r#"{{"pw":"{written}","n":1}}"#)),
                r#"{"pw":"[secret:KEY]","n":1}"#,
                "{written}"
            );
        }
        let in_json = serde_json::json!({ "key": key }).to_string();
        assert_eq!(scrubbed(key, &in_json), r#"{"key":"[secret:KEY]"}"#);
        for value in [
            "C:\\new\\table\\u00zz",
            "one \\\n  two \\\n  three",
            "\"in 'quotes'\"\\",
            "wave \u{1F44B} and é\\",
            r"\\server\\share\n1",
        ] {
            for shown in [value.to_string(), serde_json::json!(value).to_string()] {
                let twice = serde_json::json!(shown).to_string();
                for text in [shown, twice] {
                    let shown = scrubbed(value, &format!("a {text} b"));
                    let left = shown.replace("[secret:KEY]", "").replace(['"', '\\'], "");
                    assert_eq!(left, "a  b", "{text}: {shown}");
                }
            }
        }
        assert_eq!(
            scrubbed(
                "wave \u{1F44B} \u{1F44B}",
                r"= wave \ud83d\udc4b \uD83D\uDC4B."
            ),
            "= [secret:KEY]."
        );
        // As a window's text is quoted.
        assert_eq!(
            scrubbed("open \"sesame\"", "= \"open 'sesame'\""),
            "= \"[secret:KEY]\""
        );
        // Text that reads as a code by chance does not hide it.
        assert_eq!(scrubbed("ab12345678", "100%ab12345678"), "100%[secret:KEY]");
        assert_eq!(scrubbed("100%41 of 7", "x 100%41 of 7"), "x [secret:KEY]");
    }

    #[test]
    fn the_beginning_of_a_value_that_was_cut_is_taken_out() {
        let value = "correct/horse €battery & staple";
        for (text, wanted) in [
            (
                "= \"correct/horse €bat…\" (31 characters)",
                "= \"[secret:KEY]…\" (31 characters)",
            ),
            // Where it goes on with a character that begins as `…` does.
            ("correct/horse …", "[secret:KEY] …"),
            ("/go?pw=correct%2Fhorse%20%E2%82…", "/go?pw=[secret:KEY]…"),
            ("/go?pw=correct%2Fhorse%2…", "/go?pw=[secret:KEY]%2…"),
            ("correct/horse €battery &am…", "[secret:KEY] &am…"),
            (r"correct\/horse \u20ac…", "[secret:KEY]…"),
            (r"correct\/horse \u20…", r"[secret:KEY] \u20…"),
            // A field that takes 12 characters.
            (
                "field \"Code\" = \"correct/hors\"",
                "field \"Code\" = \"[secret:KEY]\"",
            ),
            // A label of the same words.
            (
                "field \"correct/horse\" = \"\"",
                "field \"correct/horse\" = \"\"",
            ),
            (
                "link \"correct/horse\" /horses",
                "link \"correct/horse\" /horses",
            ),
            // Not cut, or too little of it to be told from other words.
            ("a correct/horse race", "a correct/horse race"),
            ("correct…", "correct…"),
            ("\"correct/horse race\"", "\"correct/horse race\""),
        ] {
            assert_eq!(scrubbed(value, text), wanted);
        }
    }

    /// One secret may begin as another: the longer one is taken out whole,
    /// and a field that holds the shorter one is said to hold that.
    #[test]
    fn a_value_that_begins_as_another_is_taken_out_whole() {
        let typed = [
            ("A".to_string(), "hunter2hunter2".to_string()),
            ("B".to_string(), "hunter2hunter2-2026-rest".to_string()),
        ];
        for (text, wanted) in [
            ("is hunter2hunter2-2026-rest", "is [secret:B]"),
            ("is hunter2%68unter2%2D2026-rest", "is [secret:B]"),
            ("is hunter2hunter2-20…", "is [secret:B]…"),
            ("is hunter2hunter2", "is [secret:A]"),
            (
                "field \"Code\" = \"hunter2hunter2\"",
                "field \"Code\" = \"[secret:A]\"",
            ),
        ] {
            assert_eq!(scrub(text, &typed), wanted);
        }
    }

    /// The page decides how long its text is and how often it is escaped.
    #[test]
    fn nested_codes_take_no_longer_than_other_text() {
        let deep = [
            format!("%{}", "25".repeat(128 * 1024)),
            format!("&{}", "amp;".repeat(64 * 1024)),
            "\\".repeat(256 * 1024),
        ];
        let started = std::time::Instant::now();
        for text in deep {
            assert_eq!(scrubbed("correct horse", &text), text);
        }
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(20), "{took:?}");
    }

    #[test]
    fn a_value_of_mostly_spacing_hits_nothing_else() {
        assert_eq!(
            scrubbed("a         b", "tab, a         b"),
            "tab, [secret:KEY]"
        );
        assert_eq!(scrubbed("1234", "1234"), "1234");
    }
}
