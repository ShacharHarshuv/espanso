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

use std::collections::HashMap;

use super::{
    tree::{MatcherTreeNode, MatcherTreeRef},
    util::extract_string_from_events,
    word::{WordIndex, WordTrigger},
    RollingMatch,
};
use crate::Matcher;
use crate::{
    event::{Event, Key},
    MatchResult,
};
use unicase::UniCase;

pub(crate) type IsWordSeparator = bool;

#[derive(Clone)]
pub struct RollingMatcherState<'a, Id> {
    paths: Vec<RollingMatcherStatePath<'a, Id>>,
    // The word typed since the last word separator, if it can still match a word trigger
    word: Option<WordState>,
}

impl<Id> Default for RollingMatcherState<'_, Id> {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            word: None,
        }
    }
}

#[derive(Clone)]
struct WordState {
    left_separator: Option<String>,
    word: String,
}

#[derive(Clone)]
struct RollingMatcherStatePath<'a, Id> {
    node: &'a MatcherTreeNode<Id>,
    events: Vec<(Event, IsWordSeparator)>,
    // Whether the path started before the current word (see `WordState`)
    before_word: bool,
}

#[derive(Default)]
pub struct RollingMatcherOptions {
    pub char_word_separators: Vec<String>,
    pub key_word_separators: Vec<Key>,
}

pub struct RollingMatcher<Id> {
    char_word_separators: Vec<String>,
    key_word_separators: Vec<Key>,

    root: MatcherTreeNode<Id>,
    words: WordIndex<Id>,
}

impl<'a, Id> Matcher<'a, RollingMatcherState<'a, Id>, Id> for RollingMatcher<Id>
where
    Id: Clone,
{
    fn process(
        &'a self,
        prev_state: Option<&RollingMatcherState<'a, Id>>,
        event: Event,
    ) -> (RollingMatcherState<'a, Id>, Vec<MatchResult<Id>>) {
        let (next_word, word_results) = self.process_word(prev_state, &event);

        // A word starts at a separator, or at the beginning of the state
        let starts_new_word = prev_state.is_none() || self.is_word_separator(&event);

        // Each ref comes with whether its path started before the word that ends with this
        // event (its match takes precedence over the word's one, as it would have come first in
        // the tree), and whether it started before the word that starts with this event.
        let mut next_refs = Vec::new();

        // First compute the old refs
        if let Some(prev_state) = prev_state {
            for node_path in &prev_state.paths {
                next_refs.extend(
                    self.find_refs(node_path.node, &event, true)
                        .into_iter()
                        .map(|(node_ref, is_word_separator)| {
                            let mut new_events = node_path.events.clone();
                            new_events.push((event.clone(), is_word_separator));
                            (
                                node_ref,
                                new_events,
                                node_path.before_word,
                                starts_new_word || node_path.before_word,
                            )
                        }),
                );
            }
        }

        // Calculate new ones. In the tree, a word path starts where the root's word separator
        // ref is (or, at the beginning of the state, in the refs explored from it), after the
        // root's own key and char refs.
        let root_refs = self.find_refs(&self.root, &event, true);
        next_refs.extend(root_refs.into_iter().map(|(node_ref, is_word_separator)| {
            (
                node_ref,
                vec![(event.clone(), is_word_separator)],
                false,
                starts_new_word && !is_word_separator,
            )
        }));
        if prev_state.is_none() {
            // If there is no previous state, we handle it as a word separator, exploring a step
            // forward in the state.
            if let Some(MatcherTreeRef::Node(node)) = self.root.word_separators.as_ref() {
                next_refs.extend(self.find_refs(node, &event, true).into_iter().map(
                    |(node_ref, is_word_separator)| {
                        (
                            node_ref,
                            vec![(event.clone(), is_word_separator)],
                            false,
                            false,
                        )
                    },
                ));
            }
        }

        let mut next_paths = Vec::new();

        for (node_ref, events, before_ending_word, before_word) in next_refs {
            match node_ref {
                MatcherTreeRef::Matches(matches) => {
                    if !word_results.is_empty() && !before_ending_word {
                        break;
                    }

                    let (trigger, left_separator, right_separator) =
                        extract_string_from_events(&events);
                    let results = matches
                        .iter()
                        .map(|id| MatchResult {
                            id: id.clone(),
                            trigger: trigger.clone(),
                            left_separator: left_separator.clone(),
                            right_separator: right_separator.clone(),
                            vars: HashMap::new(),
                        })
                        .collect();

                    // Reset the state and return the matches
                    return (RollingMatcherState::default(), results);
                }
                MatcherTreeRef::Node(node) => {
                    next_paths.push(RollingMatcherStatePath {
                        node: node.as_ref(),
                        events,
                        before_word,
                    });
                }
            }
        }

        if !word_results.is_empty() {
            // Reset the state and return the matches
            return (RollingMatcherState::default(), word_results);
        }

        let current_state = RollingMatcherState {
            paths: next_paths,
            word: next_word,
        };

        (current_state, Vec::new())
    }
}

impl<Id: Clone> RollingMatcher<Id> {
    pub fn new(matches: &[RollingMatch<Id>], opt: RollingMatcherOptions) -> Self {
        // Word triggers go in the word index, which scales to millions of them,
        // all the others in the matcher tree.
        let mut word_matches = Vec::new();
        let mut word_triggers = Vec::new();
        let mut tree_matches = Vec::new();
        for m in matches {
            let word_trigger = WordTrigger::from_items(&m.items, |c| {
                opt.char_word_separators.iter().any(|sep| sep == c)
            });
            if let Some(word_trigger) = word_trigger {
                word_matches.push(m);
                word_triggers.push(word_trigger);
            } else {
                tree_matches.push(m);
            }
        }
        let mut words = WordIndex::for_triggers(&word_triggers);
        for (m, word_trigger) in word_matches.iter().zip(&word_triggers) {
            words.insert(m.id.clone(), word_trigger);
        }

        let root = MatcherTreeNode::from_matches(tree_matches);
        Self {
            root,
            words,
            char_word_separators: opt.char_word_separators,
            key_word_separators: opt.key_word_separators,
        }
    }

    /// Follows the current word for the word index, and looks it up when it ends.
    ///
    /// It mirrors what the tree does for a `WordSeparator, chars..., WordSeparator` path: the word
    /// starts after a separator (or at the beginning of the state, which counts as one), and
    /// matches when the next separator is typed.
    fn process_word(
        &self,
        prev_state: Option<&RollingMatcherState<'_, Id>>,
        event: &Event,
    ) -> (Option<WordState>, Vec<MatchResult<Id>>) {
        if self.words.is_empty() {
            return (None, Vec::new());
        }

        let chars = match event {
            Event::Key { chars, .. } => chars.as_ref(),
            Event::VirtualSeparator => None,
        };

        if self.is_word_separator(event) {
            let mut results = Vec::new();
            if let Some(WordState {
                left_separator,
                word,
            }) = prev_state.and_then(|state| state.word.as_ref())
            {
                if !word.is_empty() {
                    let ids = self.words.find(word);
                    if !ids.is_empty() {
                        let mut trigger = String::new();
                        if let Some(left) = left_separator {
                            trigger.push_str(left);
                        }
                        trigger.push_str(word);
                        if let Some(right) = chars {
                            trigger.push_str(right);
                        }
                        results = ids
                            .into_iter()
                            .map(|id| MatchResult {
                                id,
                                trigger: trigger.clone(),
                                left_separator: left_separator.clone(),
                                right_separator: chars.cloned(),
                                vars: HashMap::new(),
                            })
                            .collect();
                    }
                }
            }

            // The separator also starts the next word
            let next_word = WordState {
                left_separator: chars.cloned(),
                word: String::new(),
            };
            return (Some(next_word), results);
        }

        let Some(chars) = chars else {
            // Keys that do not produce text break the word
            return (None, Vec::new());
        };

        let next_word = match prev_state {
            // The beginning of the state counts as a separator
            None => Some(WordState {
                left_separator: None,
                word: chars.clone(),
            }),
            Some(state) => state.word.as_ref().and_then(|prev| {
                if prev.word.len() + chars.len() > self.words.max_len() {
                    // Too long to match any trigger
                    return None;
                }
                let mut word = prev.clone();
                word.word.push_str(chars);
                Some(word)
            }),
        };

        (next_word, Vec::new())
    }

    fn find_refs<'a>(
        &'a self,
        node: &'a MatcherTreeNode<Id>,
        event: &Event,
        has_previous_state: bool,
    ) -> Vec<(&'a MatcherTreeRef<Id>, IsWordSeparator)> {
        let mut refs = Vec::new();

        if let Event::Key { key, chars } = event {
            // Key matching
            if let Some((_, node_ref)) = node.keys.iter().find(|(k, _)| k == key) {
                refs.push((node_ref, false));
            }

            if let Some(char) = chars {
                // Char matching
                if let Some((_, node_ref)) = node.chars.iter().find(|(c, _)| c == char) {
                    refs.push((node_ref, false));
                }

                // Char case-insensitive
                let insensitive_char = UniCase::new(char);
                if let Some((_, node_ref)) = node
                    .chars_insensitive
                    .iter()
                    .find(|(c, _)| *c == insensitive_char)
                {
                    refs.push((node_ref, false));
                }
            }
        }

        if self.is_word_separator(event) {
            if let Some(node_ref) = node.word_separators.as_ref() {
                refs.push((node_ref, true));
            }
        }

        // If there is no previous state, we handle it as a word separator, exploring a step forward
        // in the state.
        if !has_previous_state {
            if let Some(MatcherTreeRef::Node(node)) = node.word_separators.as_ref() {
                refs.extend(self.find_refs(node, event, true));
            }
        }

        refs
    }

    fn is_word_separator(&self, event: &Event) -> bool {
        match event {
            Event::Key { key, chars } => {
                if self.key_word_separators.contains(key) {
                    true
                } else if let Some(char) = chars {
                    self.char_word_separators.contains(char)
                } else {
                    false
                }
            }
            Event::VirtualSeparator => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rolling::StringMatchOptions;
    use crate::util::tests::get_matches_after_str;

    fn match_result<Id: Default>(id: Id, trigger: &str) -> MatchResult<Id> {
        MatchResult {
            id,
            trigger: trigger.to_string(),
            ..Default::default()
        }
    }

    fn match_result_with_sep<Id: Default>(
        id: Id,
        trigger: &str,
        left: Option<&str>,
        right: Option<&str>,
    ) -> MatchResult<Id> {
        MatchResult {
            id,
            trigger: trigger.to_string(),
            left_separator: left.map(str::to_owned),
            right_separator: right.map(str::to_owned),
            ..Default::default()
        }
    }

    #[test]
    fn matcher_process_simple_strings() {
        let matcher = RollingMatcher::new(
            &[
                RollingMatch::from_string(1, "hi", &StringMatchOptions::default()),
                RollingMatch::from_string(2, "hey", &StringMatchOptions::default()),
                RollingMatch::from_string(3, "my", &StringMatchOptions::default()),
                RollingMatch::from_string(4, "myself", &StringMatchOptions::default()),
                RollingMatch::from_string(5, "hi", &StringMatchOptions::default()),
            ],
            RollingMatcherOptions::default(),
        );

        assert_eq!(
            get_matches_after_str("hi", &matcher),
            vec![match_result(1, "hi"), match_result(5, "hi")]
        );
        assert_eq!(
            get_matches_after_str("my", &matcher),
            vec![match_result(3, "my")]
        );
        assert_eq!(
            get_matches_after_str("mmy", &matcher),
            vec![match_result(3, "my")]
        );
        assert_eq!(get_matches_after_str("invalid", &matcher), vec![]);
    }

    #[test]
    fn matcher_process_word_matches() {
        let matcher = RollingMatcher::new(
            &[
                RollingMatch::from_string(
                    1,
                    "hi",
                    &StringMatchOptions {
                        left_word: true,
                        right_word: true,
                        ..Default::default()
                    },
                ),
                RollingMatch::from_string(2, "hey", &StringMatchOptions::default()),
            ],
            RollingMatcherOptions {
                char_word_separators: vec![".".to_string(), ",".to_string()],
                ..Default::default()
            },
        );

        assert_eq!(get_matches_after_str("hi", &matcher), vec![]);
        // Word matches are also triggered when there is no left separator but it's a new state
        assert_eq!(
            get_matches_after_str("hi,", &matcher),
            vec![match_result_with_sep(1, "hi,", None, Some(","))]
        );
        assert_eq!(
            get_matches_after_str(".hi,", &matcher),
            vec![match_result_with_sep(1, ".hi,", Some("."), Some(","))]
        );
    }

    #[test]
    fn matcher_process_case_insensitive() {
        let matcher = RollingMatcher::new(
            &[
                RollingMatch::from_string(
                    1,
                    "hi",
                    &StringMatchOptions {
                        case_insensitive: true,
                        ..Default::default()
                    },
                ),
                RollingMatch::from_string(2, "hey", &StringMatchOptions::default()),
                RollingMatch::from_string(
                    3,
                    "arty",
                    &StringMatchOptions {
                        case_insensitive: true,
                        ..Default::default()
                    },
                ),
            ],
            RollingMatcherOptions {
                char_word_separators: vec![".".to_string(), ",".to_string()],
                ..Default::default()
            },
        );

        assert_eq!(
            get_matches_after_str("hi", &matcher),
            vec![match_result(1, "hi")]
        );
        assert_eq!(
            get_matches_after_str("Hi", &matcher),
            vec![match_result(1, "Hi")]
        );
        assert_eq!(
            get_matches_after_str("HI", &matcher),
            vec![match_result(1, "HI")]
        );
        assert_eq!(
            get_matches_after_str("arty", &matcher),
            vec![match_result(3, "arty")]
        );
        assert_eq!(
            get_matches_after_str("arTY", &matcher),
            vec![match_result(3, "arTY")]
        );
        assert_eq!(
            get_matches_after_str("ARTY", &matcher),
            vec![match_result(3, "ARTY")]
        );
    }

    // The word index must behave exactly as the matcher tree did for word triggers.
    // Expanding the text items keeps the triggers out of the index, in the tree.
    #[test]
    fn word_index_behaves_like_the_tree() {
        struct Rng(u64);
        impl Rng {
            fn next(&mut self, n: usize) -> usize {
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                (self.0 % n as u64) as usize
            }
        }
        let letters = ["a", "b", "A", "B"];

        for seed in 1..200u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let mut matches = Vec::new();
            for id in 0..=rng.next(12) {
                let len = 1 + rng.next(3);
                let trigger: String = (0..len).map(|_| letters[rng.next(4)]).collect();
                let kind = rng.next(5);
                matches.push(RollingMatch::from_string(
                    id as i32,
                    &trigger,
                    &StringMatchOptions {
                        case_insensitive: rng.next(2) == 0,
                        left_word: kind != 3,
                        right_word: kind != 4,
                    },
                ));
            }
            let tree_only: Vec<_> = matches
                .iter()
                .map(|m| RollingMatch::from_items(m.id, &m.expanded_items()))
                .collect();

            let options = || RollingMatcherOptions {
                char_word_separators: vec![" ".to_string(), ",".to_string()],
                ..Default::default()
            };
            let indexed = RollingMatcher::new(&matches, options());
            let tree = RollingMatcher::new(&tree_only, options());
            assert!(!indexed.words.is_empty() || matches.iter().all(|m| m.items.len() != 3));

            let mut indexed_state = None;
            let mut tree_state = None;
            for _ in 0..300 {
                let event = match rng.next(10) {
                    0 => Event::VirtualSeparator,
                    1 => Event::Key {
                        key: Key::Enter,
                        chars: None,
                    },
                    2 => Event::Key {
                        key: Key::Space,
                        chars: Some(" ".to_string()),
                    },
                    3 => Event::Key {
                        key: Key::Other,
                        chars: Some(",".to_string()),
                    },
                    _ => Event::Key {
                        key: Key::Other,
                        chars: Some(letters[rng.next(4)].to_string()),
                    },
                };
                let (next_indexed, indexed_results) =
                    indexed.process(indexed_state.as_ref(), event.clone());
                let (next_tree, tree_results) = tree.process(tree_state.as_ref(), event.clone());
                assert_eq!(
                    indexed_results, tree_results,
                    "seed {seed}, event {event:?}"
                );
                indexed_state = Some(next_indexed);
                tree_state = Some(next_tree);
                // Sometimes start over, as the engine does when the buffer is invalidated
                if rng.next(40) == 0 {
                    indexed_state = None;
                    tree_state = None;
                }
            }
        }
    }
}
