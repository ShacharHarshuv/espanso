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

//! A compact format for large sets of plain text matches, one per line:
//!
//! ```text
//! #! word: true
//! #! propagate_case: true
//! # A comment
//! teh<TAB>the
//! adn<TAB>and
//! sig<TAB>Best regards,\nJohn
//! ```
//!
//! Each line is a trigger and its replacement, separated by a tab (`<TAB>` above). In the replacement, `\n`,
//! `\t` and `\\` stand for a newline, a tab and a backslash. Lines starting with `#!` set
//! options for the whole file (`word`, `left_word`, `right_word`, `propagate_case`,
//! `uppercase_style`, and `search`: whether the matches are listed in the search bar), lines
//! starting with `#` are comments.
//!
//! Parsing it is two orders of magnitude faster than parsing the same matches as YAML.

use anyhow::{anyhow, bail, Context, Result};

use crate::{
    counter::next_id,
    error::{ErrorRecord, NonFatalErrorSet},
    matches::{
        group::MatchGroup, Match, MatchCause, MatchEffect, TextEffect, TextFormat, TriggerCause,
        UpperCasingStyle,
    },
};

use super::Importer;

pub struct TSVImporter {}

impl TSVImporter {
    pub fn new() -> Self {
        Self {}
    }
}

impl Importer for TSVImporter {
    fn is_supported(&self, extension: &str) -> bool {
        extension == "tsv"
    }

    fn load_group(&self, path: &std::path::Path) -> Result<(MatchGroup, Option<NonFatalErrorSet>)> {
        let content = std::fs::read_to_string(path).context("failed to read TSV match file")?;
        let (group, errors) = parse(&content)?;
        let error_set = if errors.is_empty() {
            None
        } else {
            Some(NonFatalErrorSet::new(path, errors))
        };
        Ok((group, error_set))
    }
}

fn parse(content: &str) -> Result<(MatchGroup, Vec<ErrorRecord>)> {
    let content = content.trim_start_matches('\u{FEFF}');
    let mut options = Options {
        cause: TriggerCause::default(),
        searchable: true,
    };
    let mut errors = Vec::new();
    let mut matches = Vec::with_capacity(content.len() / 16);

    for (index, line) in content.lines().enumerate() {
        let line_number = index + 1;
        if line.trim().is_empty() {
            continue;
        }

        if let Some(option) = line.strip_prefix("#!") {
            if !matches.is_empty() {
                errors.push(ErrorRecord::warn(anyhow!(
                    "line {line_number}: options must come before the matches, ignoring it"
                )));
                continue;
            }
            if let Err(err) = apply_option(&mut options, option) {
                errors.push(ErrorRecord::error(
                    err.context(format!("line {line_number}: invalid option")),
                ));
            }
            continue;
        }

        if line.starts_with('#') {
            continue;
        }

        let Some((trigger, replace)) = line.split_once('\t') else {
            errors.push(ErrorRecord::error(anyhow!(
                "line {line_number}: expected a trigger and a replacement separated by a tab"
            )));
            continue;
        };

        if trigger.trim().is_empty() {
            errors.push(ErrorRecord::warn(anyhow!(
                "line {line_number}: empty triggers are not allowed and have been ignored"
            )));
            continue;
        }

        matches.push(Match {
            id: next_id(),
            cause: MatchCause::Trigger(TriggerCause {
                triggers: vec![trigger.to_string()],
                ..options.cause.clone()
            }),
            effect: MatchEffect::Text(TextEffect {
                replace: unescape(replace),
                vars: Vec::new(),
                format: TextFormat::Plain,
                force_mode: None,
            }),
            label: None,
            search_terms: Vec::new(),
            searchable: options.searchable,
        });
    }

    matches.shrink_to_fit();
    Ok((
        MatchGroup {
            imports: Vec::new(),
            global_vars: Vec::new(),
            matches,
        },
        errors,
    ))
}

struct Options {
    cause: TriggerCause,
    searchable: bool,
}

fn apply_option(options: &mut Options, option: &str) -> Result<()> {
    let cause = &mut options.cause;
    let Some((key, value)) = option.split_once(':') else {
        bail!("expected 'key: value', got {:?}", option.trim());
    };
    let (key, value) = (key.trim(), value.trim());
    let flag = || -> Result<bool> {
        match value {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => bail!("expected true or false for {key}, got {value:?}"),
        }
    };

    match key {
        "word" => {
            let word = flag()?;
            cause.left_word = word;
            cause.right_word = word;
        }
        "left_word" => cause.left_word = flag()?,
        "right_word" => cause.right_word = flag()?,
        "propagate_case" => cause.propagate_case = flag()?,
        "search" => options.searchable = flag()?,
        "uppercase_style" => {
            cause.uppercase_style = match value.to_lowercase().as_str() {
                "uppercase" => UpperCasingStyle::Uppercase,
                "capitalize" => UpperCasingStyle::Capitalize,
                "capitalize_words" => UpperCasingStyle::CapitalizeWords,
                _ => bail!("unrecognized uppercase_style: {value:?}"),
            }
        }
        _ => bail!("unknown option: {key:?}"),
    }
    Ok(())
}

fn unescape(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_string();
    }

    let mut output = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            output.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => output.push('\n'),
            Some('t') => output.push('\t'),
            Some('\\') => output.push('\\'),
            // Not an escape sequence: keep it as it is
            Some(other) => {
                output.push('\\');
                output.push(other);
            }
            None => output.push('\\'),
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorLevel;

    fn trigger_cause(m: &Match) -> &TriggerCause {
        m.cause.as_trigger().unwrap()
    }

    fn replace(m: &Match) -> &str {
        &m.effect.as_text().unwrap().replace
    }

    #[test]
    fn parses_matches_and_options() {
        let (group, errors) = parse(
            "\u{FEFF}#! word: true\n#! propagate_case: true\n#! uppercase_style: capitalize\n\n# comment\nteh\tthe\r\nsig\tBest,\\nJohn\\t\\\\ \\x\n",
        )
        .unwrap();
        assert!(errors.is_empty());
        assert_eq!(group.matches.len(), 2);

        let cause = trigger_cause(&group.matches[0]);
        assert_eq!(cause.triggers, vec!["teh".to_string()]);
        assert!(cause.left_word && cause.right_word && cause.propagate_case);
        assert_eq!(cause.uppercase_style, UpperCasingStyle::Capitalize);
        assert_eq!(replace(&group.matches[0]), "the");
        assert_eq!(replace(&group.matches[1]), "Best,\nJohn\t\\ \\x");
        assert_ne!(group.matches[0].id, group.matches[1].id);
    }

    #[test]
    fn defaults_without_options() {
        let (group, _) = parse("a\tb\n").unwrap();
        let cause = trigger_cause(&group.matches[0]);
        assert!(!cause.left_word && !cause.right_word && !cause.propagate_case);
        assert!(group.matches[0].searchable);
    }

    #[test]
    fn search_option() {
        let (group, errors) = parse("#! search: false\na\tb\n").unwrap();
        assert!(errors.is_empty());
        assert!(!group.matches[0].searchable);
    }

    #[test]
    fn replacement_can_contain_tabs_and_be_empty() {
        let (group, errors) = parse("a\tb\tc\nd\t\n").unwrap();
        assert!(errors.is_empty());
        assert_eq!(replace(&group.matches[0]), "b\tc");
        assert_eq!(replace(&group.matches[1]), "");
    }

    #[test]
    fn reports_invalid_lines() {
        let (group, errors) =
            parse("#! word: maybe\n#! color: red\nno tab here\n\tempty\nok\tfine\n#! word: true\n")
                .unwrap();
        assert_eq!(group.matches.len(), 1);
        let levels: Vec<_> = errors.iter().map(|e| &e.level).collect();
        assert_eq!(
            levels,
            vec![
                &ErrorLevel::Error,
                &ErrorLevel::Error,
                &ErrorLevel::Error,
                &ErrorLevel::Warning,
                &ErrorLevel::Warning
            ]
        );
    }
}
