// SPDX-License-Identifier: MIT
// Native translation of Chroma v2.27.0 Python RegexLexer state execution.
use super::{Control, Token, push, unicode, xml};
use regex::Regex;
use std::{collections::BTreeMap, sync::OnceLock};
#[path = "python_rules.rs"]
mod rules;
pub(super) struct Definition {
    pattern: &'static str,
    kinds: &'static [&'static str],
    push: &'static [&'static str],
    pop: usize,
    not_dot: bool,
    boundary: bool,
    anchor: u8,
}
struct Compiled {
    name: &'static str,
    definition: &'static Definition,
    /// Compiled on first attempt: a lexer run tries only a prefix of each
    /// state's rules, so compiling every pinned rule up front is pure
    /// per-process startup cost.
    /// One compiled form per unicode::Tables set.
    regex: [OnceLock<Regex>; 2],
}
impl Compiled {
    fn regex(&self, tables: &unicode::Tables) -> &Regex {
        let index = usize::from(tables.unicode17);
        self.regex[index].get_or_init(|| {
            let definition = self.definition;
            let name = self.name;
            let pattern = xml::translate(definition.pattern, tables);
            let pattern = if definition.boundary {
                // These keyword rules end in a word character. Match the
                // following non-word character without including it in the token.
                let word = tables.word;
                format!(r"\A(?m:({pattern})(?:\z|[^{word}]))")
            } else {
                format!(r"\A(?m:{pattern})")
            };
            Regex::new(&pattern).unwrap_or_else(|error| panic!("Python {name}: {pattern}: {error}"))
        })
    }
}
fn states() -> &'static BTreeMap<&'static str, Vec<Compiled>> {
    static STATES: OnceLock<BTreeMap<&str, Vec<Compiled>>> = OnceLock::new();
    STATES.get_or_init(|| {
        rules::STATES
            .iter()
            .map(|(name, definitions)| {
                (
                    *name,
                    definitions
                        .iter()
                        .map(|definition| Compiled {
                            name,
                            definition,
                            regex: Default::default(),
                        })
                        .collect(),
                )
            })
            .collect()
    })
}
pub(super) fn tokenize(source: &str, control: &mut Control<'_>) -> Vec<Token> {
    let states = states();
    let tables = unicode::tables(source);
    let mut stack = vec![vec!["root"]];
    let mut offset = 0;
    let mut tokens = Vec::new();
    while offset < source.len() && !stack.is_empty() && control.check() {
        let mut selected = None;
        'rules: for state in stack.last().unwrap() {
            for rule in &states[state] {
                if !control.check() {
                    return tokens;
                }
                if rule.definition.not_dot && source[..offset].ends_with('.') {
                    continue;
                }
                if rule.definition.anchor == 2 && offset != 0 {
                    continue;
                }
                if rule.definition.anchor == 1 && offset != 0 && !source[..offset].ends_with('\n') {
                    continue;
                }
                let Some(captures) = rule.regex(tables).captures(&source[offset..]) else {
                    continue;
                };
                selected = Some((rule, captures));
                break 'rules;
            }
        }
        if let Some((rule, captures)) = selected {
            let definition = rule.definition;
            let matched = captures.get(usize::from(definition.boundary)).unwrap();
            for (index, kind) in definition.kinds.iter().enumerate() {
                let value = if definition.kinds.len() == 1 {
                    matched.as_str()
                } else {
                    captures
                        .get(index + 1 + usize::from(definition.boundary))
                        .map_or("", |group| group.as_str())
                };
                push(&mut tokens, kind, value, control);
            }
            offset += matched.end();
            if definition.pop > 0 {
                stack.truncate(stack.len() - definition.pop);
            }
            if !definition.push.is_empty() {
                stack.push(definition.push.to_vec());
            }
        } else {
            let character = source[offset..].chars().next().unwrap();
            if character == '\n' && stack != [vec!["root"]] {
                stack = vec![vec!["root"]];
                continue;
            }
            let end = offset + character.len_utf8();
            push(&mut tokens, "Error", &source[offset..end], control);
            offset = end;
        }
    }
    tokens
}
#[cfg(test)]
mod tests {
    #[test]
    fn every_pinned_rule_compiles() {
        for rules in super::states().values() {
            for rule in rules {
                rule.regex(&super::unicode::UNICODE_16);
                rule.regex(&super::unicode::UNICODE_17);
            }
        }
    }
}
