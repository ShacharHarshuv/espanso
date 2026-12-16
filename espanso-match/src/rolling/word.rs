/*
 * This file is part of espanso.
 *
 * Copyright (C) 2019-2021 Federico Terzi
 *
 * espanso is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 *
 * espanso is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with espanso.  If not, see <https://www.gnu.org/licenses/>.
 */

//! An index for "word" triggers: triggers that must be preceded and followed by a word
//! separator, and that do not contain any separator themselves.
//!
//! Such a trigger can only match the whole word typed since the last separator, so instead of
//! walking the matcher tree one character at a time, the matcher keeps the current word and looks
//! it up once a separator is typed. This keeps the cost of each keystroke constant, and the memory
//! needed for millions of triggers small: all the triggers share a single string arena.

use std::hash::{BuildHasher, Hash, Hasher, RandomState};

use hashbrown::HashTable;
use unicase::UniCase;

use super::RollingItem;

/// A word trigger extracted from a match's items.
pub(crate) struct WordTrigger<'a> {
    pub text: &'a str,
    pub case_insensitive: bool,
}

impl<'a> WordTrigger<'a> {
    /// Returns the word trigger described by the items, if they describe one: a word separator,
    /// a run of characters that contains no word separator, and another word separator.
    pub fn from_items(
        items: &'a [RollingItem],
        is_separator: impl Fn(&str) -> bool,
    ) -> Option<Self> {
        let [RollingItem::WordSeparator, RollingItem::Text {
            text,
            case_insensitive,
        }, RollingItem::WordSeparator] = items
        else {
            return None;
        };

        if text.is_empty() {
            return None;
        }

        let mut buf = [0; 4];
        if text.chars().any(|c| is_separator(c.encode_utf8(&mut buf))) {
            return None;
        }

        Some(Self {
            text,
            case_insensitive: *case_insensitive,
        })
    }
}

struct Entry<Id> {
    start: u32,
    len: u32,
    id: Id,
    // Position of the trigger among the inserted ones, to return ids in insertion order
    seq: u32,
}

pub(crate) struct WordIndex<Id> {
    arena: String,
    entries: Vec<Entry<Id>>,
    // Ids of the matches beyond the first one sharing a trigger, by entry. Rare.
    extra_ids: std::collections::HashMap<u32, Vec<(u32, Id)>>,
    inserted: u32,

    sensitive: HashTable<u32>,
    insensitive: HashTable<u32>,
    hasher: RandomState,

    max_len: usize,
}

impl<Id> Default for WordIndex<Id> {
    fn default() -> Self {
        Self {
            arena: String::new(),
            entries: Vec::new(),
            extra_ids: std::collections::HashMap::new(),
            inserted: 0,
            sensitive: HashTable::new(),
            insensitive: HashTable::new(),
            hasher: RandomState::new(),
            max_len: 0,
        }
    }
}

impl<Id: Clone> WordIndex<Id> {
    /// An index that has room for the given triggers, so that building it
    /// does not need to grow (and rehash) its tables.
    pub fn for_triggers(triggers: &[WordTrigger]) -> Self {
        let insensitive = triggers.iter().filter(|t| t.case_insensitive).count();
        let mut index = Self::default();
        index.sensitive.reserve(triggers.len() - insensitive, |_| 0);
        index.insensitive.reserve(insensitive, |_| 0);
        index.entries.reserve_exact(triggers.len());
        index
            .arena
            .reserve_exact(triggers.iter().map(|t| t.text.len()).sum());
        index
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The length in bytes of the longest trigger: longer words cannot match.
    pub fn max_len(&self) -> usize {
        self.max_len
    }

    pub fn insert(&mut self, id: Id, trigger: &WordTrigger) {
        let text = trigger.text;
        let seq = self.inserted;
        self.inserted += 1;
        let hash = self.hash(text, trigger.case_insensitive);
        let (arena, entries) = (&self.arena, &self.entries);
        let table = if trigger.case_insensitive {
            &mut self.insensitive
        } else {
            &mut self.sensitive
        };

        // A trigger is only equal to itself, even in the case-insensitive table: "hi" and "Hi"
        // are two triggers there, both matched by "HI".
        let existing = table
            .find(hash, |&index| {
                entry_text(arena, &entries[index as usize]) == text
            })
            .copied();
        if let Some(index) = existing {
            self.extra_ids.entry(index).or_default().push((seq, id));
            return;
        }

        let index = u32::try_from(self.entries.len()).expect("too many word triggers");
        let start = u32::try_from(self.arena.len()).expect("word triggers are too long");
        self.arena.push_str(text);
        self.entries.push(Entry {
            start,
            len: text.len() as u32,
            id,
            seq,
        });
        self.max_len = self.max_len.max(text.len());

        let (hasher, case_insensitive) = (&self.hasher, trigger.case_insensitive);
        let (arena, entries) = (&self.arena, &self.entries);
        table.insert_unique(hash, index, |&index| {
            hash_text(
                hasher,
                entry_text(arena, &entries[index as usize]),
                case_insensitive,
            )
        });
    }

    /// The ids of the matches whose trigger is the given word. As in the matcher tree, an exact
    /// (case-sensitive) trigger takes precedence over case-insensitive ones.
    pub fn find(&self, word: &str) -> Vec<Id> {
        let sensitive = self.sensitive.find(self.hash(word, false), |&index| {
            entry_text(&self.arena, &self.entries[index as usize]) == word
        });
        let mut ids = Vec::new();
        if let Some(&index) = sensitive {
            self.collect_ids(index, &mut ids);
        } else {
            let folded_word = UniCase::unicode(word);
            for &index in self.insensitive.iter_hash(self.hash(word, true)) {
                let text = entry_text(&self.arena, &self.entries[index as usize]);
                if UniCase::unicode(text) == folded_word {
                    self.collect_ids(index, &mut ids);
                }
            }
        }

        // As in the tree, the ids come in insertion order, also when several
        // triggers differ only by case
        ids.sort_by_key(|(seq, _)| *seq);
        ids.into_iter().map(|(_, id)| id).collect()
    }

    fn collect_ids(&self, index: u32, ids: &mut Vec<(u32, Id)>) {
        let entry = &self.entries[index as usize];
        ids.push((entry.seq, entry.id.clone()));
        if let Some(extra) = self.extra_ids.get(&index) {
            ids.extend(extra.iter().cloned());
        }
    }

    fn hash(&self, text: &str, case_insensitive: bool) -> u64 {
        hash_text(&self.hasher, text, case_insensitive)
    }
}

fn entry_text<'a, Id>(arena: &'a str, entry: &Entry<Id>) -> &'a str {
    &arena[entry.start as usize..(entry.start + entry.len) as usize]
}

fn hash_text(hasher: &RandomState, text: &str, case_insensitive: bool) -> u64 {
    if !case_insensitive {
        return hasher.hash_one(text);
    }

    // Hash the case folded bytes: words that are equal ignoring case have the same ones.
    // ASCII words, by far the most common, are folded on the stack.
    const MAX_STACK_LEN: usize = 64;
    if text.is_ascii() && text.len() <= MAX_STACK_LEN {
        let mut buf = [0u8; MAX_STACK_LEN];
        for (folded, byte) in buf.iter_mut().zip(text.bytes()) {
            *folded = byte.to_ascii_lowercase();
        }
        return hasher.hash_one(&buf[..text.len()]);
    }

    let mut folded = FoldedBytes(Vec::with_capacity(text.len()));
    UniCase::unicode(text).hash(&mut folded);
    hasher.hash_one(folded.0.as_slice())
}

/// Collects the bytes a `UniCase` feeds when hashed, which are the case folded ones.
struct FoldedBytes(Vec<u8>);

impl Hasher for FoldedBytes {
    fn write(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn finish(&self) -> u64 {
        unreachable!("only used to collect bytes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(triggers: &[(i32, &str, bool)]) -> WordIndex<i32> {
        let mut index = WordIndex::default();
        for (id, text, case_insensitive) in triggers {
            index.insert(
                *id,
                &WordTrigger {
                    text,
                    case_insensitive: *case_insensitive,
                },
            );
        }
        index
    }

    #[test]
    fn find_sensitive() {
        let index = index(&[(1, "hello", false), (2, "world", false)]);
        assert_eq!(index.find("hello"), vec![1]);
        assert_eq!(index.find("Hello"), Vec::<i32>::new());
        assert_eq!(index.find("hell"), Vec::<i32>::new());
        assert_eq!(index.max_len(), 5);
    }

    #[test]
    fn find_insensitive() {
        let index = index(&[(1, "hello", true), (2, "straße", true)]);
        assert_eq!(index.find("HeLLo"), vec![1]);
        assert_eq!(index.find("STRASSE"), vec![2]);
        assert_eq!(index.find("STRAẞE"), vec![2]);
    }

    #[test]
    fn folded_hash_is_the_same_for_ascii_and_unicode_paths() {
        let hasher = RandomState::new();
        // "K" is ASCII, the Kelvin sign is not, both fold to "k"
        assert_eq!(
            hash_text(&hasher, "Kilo", true),
            hash_text(&hasher, "\u{212A}ilo", true)
        );
        assert_eq!(
            hash_text(&hasher, "kilo", true),
            hash_text(&hasher, "KILO", true)
        );
        let long = "a".repeat(100);
        assert_eq!(
            hash_text(&hasher, &long, true),
            hash_text(&hasher, &long.to_uppercase(), true)
        );
        let index = index(&[(1, "kilo", true)]);
        assert_eq!(index.find("\u{212A}ILO"), vec![1]);
    }

    #[test]
    fn duplicates_keep_insertion_order() {
        let index = index(&[(1, "hi", true), (3, "Hi", true), (2, "hi", true)]);
        assert_eq!(index.find("hi"), vec![1, 3, 2]);
    }

    #[test]
    fn sensitive_takes_precedence() {
        let index = index(&[(1, "hi", true), (2, "hi", false)]);
        assert_eq!(index.find("hi"), vec![2]);
        assert_eq!(index.find("HI"), vec![1]);
    }

    #[test]
    fn word_trigger_from_items() {
        let items = |text: &str| {
            vec![
                RollingItem::WordSeparator,
                RollingItem::Text {
                    text: text.to_string(),
                    case_insensitive: false,
                },
                RollingItem::WordSeparator,
            ]
        };
        let is_separator = |c: &str| c == " " || c == ",";
        assert!(WordTrigger::from_items(&items("hello"), is_separator).is_some());
        assert!(WordTrigger::from_items(&items("hello world"), is_separator).is_none());
        assert!(WordTrigger::from_items(&items(""), is_separator).is_none());
        assert!(WordTrigger::from_items(&items("hello")[1..], is_separator).is_none());
    }
}
