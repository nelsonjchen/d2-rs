//! Unicode classes for the regexp2 patterns of the pinned Chroma lexers.
//!
//! regexp2 builds its categories and word class from Go's unicode tables,
//! which are Unicode 17.0.0 in Go 1.27.4. regex-syntax 0.8.12 still ships
//! Unicode 16.0.0, so [`UNICODE_17`] adds the missing members and drops
//! U+0295 from Ll (Unicode 17 reclassified it as Lo). Those ranges lengthen
//! every translated class, and parsing them made each compiled lexer rule
//! measurably slower. A lexer run therefore uses them only when its text
//! contains a code point listed in [`CHANGED`]: on any other text the
//! Unicode 16 classes match exactly the same characters.

macro_rules! letter_17 {
    () => {
        concat!(
            r"\x{88f}\x{c5c}\x{cdc}\x{a7ce}-\x{a7cf}\x{a7d2}\x{a7d4}\x{a7f1}",
            r"\x{10940}-\x{10959}\x{10ec5}-\x{10ec7}\x{11db0}-\x{11ddb}",
            r"\x{16ea0}-\x{16eb8}\x{16ebb}-\x{16ed3}\x{16ff2}-\x{16ff3}",
            r"\x{187f8}-\x{187ff}\x{18d09}-\x{18d1e}\x{18d80}-\x{18df2}",
            r"\x{1e6c0}-\x{1e6de}\x{1e6e0}-\x{1e6e2}\x{1e6e4}-\x{1e6e5}",
            r"\x{1e6e7}-\x{1e6ed}\x{1e6f0}-\x{1e6f4}\x{1e6fe}-\x{1e6ff}",
            r"\x{2b73a}-\x{2b73f}\x{2cea2}-\x{2cead}\x{323b0}-\x{33479}",
        )
    };
}
macro_rules! nonspacing_mark_17 {
    () => {
        concat!(
            r"\x{1acf}-\x{1add}\x{1ae0}-\x{1aeb}\x{10efa}-\x{10efb}",
            r"\x{11b60}\x{11b62}-\x{11b64}\x{11b66}\x{1e6e3}\x{1e6e6}\x{1e6ee}-\x{1e6ef}\x{1e6f5}",
        )
    };
}
macro_rules! decimal_17 {
    () => {
        r"\x{11de0}-\x{11de9}"
    };
}
// regexp2 v2.13.2 syntax/charclass.go IsWordChar and `\w`: L, Mn, Nd, Pc and
// both join controls. Each item list ends with a property, so a following
// `-` in an enclosing class is never read as a range.
macro_rules! word_17 {
    () => {
        concat!(
            r"\u{200c}\u{200d}",
            letter_17!(),
            nonspacing_mark_17!(),
            decimal_17!(),
            r"\p{L}\p{Mn}\p{Nd}\p{Pc}",
        )
    };
}

/// Class items for the regexp2 classes the translators substitute. Items are
/// valid inside brackets, so they can be spliced into an enclosing class.
pub(super) struct Tables {
    /// `\w` and the word-boundary predicate.
    pub(super) word: &'static str,
    /// `word`, bracketed for use outside a class.
    pub(super) word_class: &'static str,
    /// `\d` (Nd).
    pub(super) decimal: &'static str,
    /// Whether the Unicode 17 supplements are included; also the cache slot.
    pub(super) unicode17: bool,
}

pub(super) const UNICODE_17: Tables = Tables {
    word: word_17!(),
    word_class: concat!("[", word_17!(), "]"),
    decimal: concat!(decimal_17!(), r"\p{Nd}"),
    unicode17: true,
};
pub(super) const UNICODE_16: Tables = Tables {
    // A property unioned into an empty class needs no sort, so it comes first.
    word: r"\p{L}\p{Mn}\p{Nd}\u{200c}\u{200d}\p{Pc}",
    word_class: r"[\p{L}\p{Mn}\p{Nd}\u{200c}\u{200d}\p{Pc}]",
    // The regex crate's \d is Unicode Nd too.
    decimal: r"\d",
    unicode17: false,
};

impl Tables {
    /// Class items for a regexp2 `\p{name}`, or None to keep the regex
    /// crate's table for the property.
    pub(super) fn category(&self, name: &[char]) -> Option<&'static str> {
        if !self.unicode17 {
            return None;
        }
        Some(match name {
            ['L'] => concat!(letter_17!(), r"\p{L}"),
            // The subtraction must not apply to sibling items, so Ll stays
            // one nested class.
            ['L', 'l'] => r"[[\x{a7cf}\x{16ebb}-\x{16ed3}\p{Ll}]--[\x{295}]]",
            ['L', 'u'] => r"\x{a7ce}\x{a7d2}\x{a7d4}\x{16ea0}-\x{16eb8}\p{Lu}",
            ['M', 'n'] => concat!(nonspacing_mark_17!(), r"\p{Mn}"),
            ['N'] => concat!(decimal_17!(), r"\x{16ff4}-\x{16ff6}\p{N}"),
            ['N', 'd'] => concat!(decimal_17!(), r"\p{Nd}"),
            _ => return None,
        })
    }
}

/// Code points whose membership in L, Ll, Lu, Mn, N, Nd or the word class
/// differs between the two table sets: the members added above and U+0295.
const CHANGED: &[(char, char)] = &[
    ('\u{295}', '\u{295}'),
    ('\u{88f}', '\u{88f}'),
    ('\u{c5c}', '\u{c5c}'),
    ('\u{cdc}', '\u{cdc}'),
    ('\u{1acf}', '\u{1add}'),
    ('\u{1ae0}', '\u{1aeb}'),
    ('\u{a7ce}', '\u{a7cf}'),
    ('\u{a7d2}', '\u{a7d2}'),
    ('\u{a7d4}', '\u{a7d4}'),
    ('\u{a7f1}', '\u{a7f1}'),
    ('\u{10940}', '\u{10959}'),
    ('\u{10ec5}', '\u{10ec7}'),
    ('\u{10efa}', '\u{10efb}'),
    ('\u{11b60}', '\u{11b60}'),
    ('\u{11b62}', '\u{11b64}'),
    ('\u{11b66}', '\u{11b66}'),
    ('\u{11db0}', '\u{11ddb}'),
    ('\u{11de0}', '\u{11de9}'),
    ('\u{16ea0}', '\u{16eb8}'),
    ('\u{16ebb}', '\u{16ed3}'),
    ('\u{16ff2}', '\u{16ff6}'),
    ('\u{187f8}', '\u{187ff}'),
    ('\u{18d09}', '\u{18d1e}'),
    ('\u{18d80}', '\u{18df2}'),
    ('\u{1e6c0}', '\u{1e6de}'),
    ('\u{1e6e0}', '\u{1e6f5}'),
    ('\u{1e6fe}', '\u{1e6ff}'),
    ('\u{2b73a}', '\u{2b73f}'),
    ('\u{2cea2}', '\u{2cead}'),
    ('\u{323b0}', '\u{33479}'),
];

/// The table set for matching `text`: Unicode 17 only when the text holds a
/// code point whose classification changed.
pub(super) fn tables(text: &str) -> &'static Tables {
    let changed = !text.is_ascii()
        && text.chars().any(|ch| {
            CHANGED
                .binary_search_by(|&(low, high)| {
                    if high < ch {
                        std::cmp::Ordering::Less
                    } else if low > ch {
                        std::cmp::Ordering::Greater
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .is_ok()
        });
    if changed { &UNICODE_17 } else { &UNICODE_16 }
}

/// Checks one code point using the same predicate as the regex word class.
pub(super) fn is_word(character: &str) -> bool {
    static WORD: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    WORD.get_or_init(|| regex::Regex::new(UNICODE_17.word_class).unwrap())
        .is_match(character)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_16_tables_differ_only_on_changed_code_points() {
        let all: String = (0..=0x10ffff).filter_map(char::from_u32).collect();
        let members = |class: &str| -> std::collections::BTreeSet<char> {
            regex::Regex::new(class)
                .unwrap()
                .find_iter(&all)
                .flat_map(|m| m.as_str().chars())
                .collect()
        };
        let mut classes = vec![(
            UNICODE_17.word_class.to_owned(),
            UNICODE_16.word_class.to_owned(),
        )];
        classes.push((
            format!("[{}]", UNICODE_17.decimal),
            format!("[{}]", UNICODE_16.decimal),
        ));
        for name in ["L", "Ll", "Lu", "Mn", "N", "Nd"] {
            let chars: Vec<char> = name.chars().collect();
            let items = UNICODE_17.category(&chars).unwrap();
            assert!(UNICODE_16.category(&chars).is_none());
            classes.push((format!("[{items}]"), format!(r"\p{{{name}}}")));
        }
        for (exact, fast) in classes {
            let (exact_set, fast_set) = (members(&exact), members(&fast));
            for ch in exact_set.symmetric_difference(&fast_set) {
                assert!(
                    tables(&ch.to_string()).unicode17,
                    "{exact} vs {fast}: U+{:04X}",
                    *ch as u32
                );
            }
        }
        assert!(!tables("return é ः").unicode17);
        assert!(tables("select\u{10940}").unicode17);
    }
}
