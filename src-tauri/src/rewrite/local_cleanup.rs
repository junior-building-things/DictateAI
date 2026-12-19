#[derive(Debug, Clone, Copy)]
pub struct LocalCleanupOptions {
    pub filler: bool,
    pub repeats: bool,
    pub corrections: bool,
    pub preserve: bool,
    pub punctuation: bool,
}

pub fn rewrite(input: &str, options: LocalCleanupOptions) -> String {
    let mut text = input.trim().to_string();
    if text.is_empty() {
        return text;
    }

    if options.corrections {
        text = trim_false_starts(&text);
    }

    let mut tokens = tokenize(&text);
    if options.filler {
        tokens.retain(|token| !is_filler(token));
    }
    if options.repeats {
        tokens = collapse_repeats(tokens);
    }

    text = tokens.join(" ");
    text = normalize_spacing(&text);

    if !options.preserve {
        text = sentence_case(&text);
    }

    if options.punctuation {
        text = normalize_punctuation(&text);
    } else {
        text = text.trim_end_matches(['.', '!', '?']).trim().to_string();
    }

    text
}

fn tokenize(input: &str) -> Vec<String> {
    input
        .split_whitespace()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
        .collect()
}

fn is_filler(token: &str) -> bool {
    matches!(
        normalized_word(token).as_str(),
        "um" | "uh" | "erm" | "hmm" | "like"
    )
}

fn collapse_repeats(tokens: Vec<String>) -> Vec<String> {
    let mut collapsed: Vec<String> = Vec::new();

    for token in tokens {
        let normalized = normalized_word(&token);
        if collapsed
            .last()
            .map(|previous| normalized_word(previous) == normalized)
            .unwrap_or(false)
        {
            continue;
        }

        collapsed.push(token);
    }

    collapsed
}

fn trim_false_starts(input: &str) -> String {
    let lower = input.to_lowercase();
    for marker in [" i mean ", " sorry ", " actually ", " no wait ", " wait "] {
        if let Some(index) = lower.rfind(marker) {
            let candidate = input[index + marker.len()..].trim();
            if !candidate.is_empty() {
                return candidate.to_string();
            }
        }
    }

    input.to_string()
}

fn normalize_spacing(input: &str) -> String {
    input
        .replace(" ,", ",")
        .replace(" .", ".")
        .replace(" !", "!")
        .replace(" ?", "?")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

fn sentence_case(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut capitalized = false;

    for ch in input.chars() {
        if !capitalized && ch.is_alphabetic() {
            for upper in ch.to_uppercase() {
                result.push(upper);
            }
            capitalized = true;
        } else {
            result.push(ch);
        }
    }

    result
}

/// Returns true when the raw transcript contains an explicit spoken period
/// command ("period" or "full stop"), so post-processing preserves periods
/// that the LLM intentionally kept.
pub fn has_spoken_period(raw_text: &str) -> bool {
    let words: Vec<String> = raw_text
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    if words.iter().any(|word| word == "period") {
        return true;
    }
    words
        .windows(2)
        .any(|pair| pair[0] == "full" && pair[1] == "stop")
}

/// Normalize sentence punctuation without changing words or meaningful dots.
pub fn normalize_punctuation(input: &str) -> String {
    normalize_punctuation_with_case(input, |_| true)
}

/// Return candidate capitalized words that immediately follow a sentence-separating
/// period that `normalize_punctuation` would convert to a comma.
pub fn period_followed_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let _ = normalize_punctuation_with_case(input, |word| {
        words.push(word.to_string());
        false
    });
    words
}

/// Normalize sentence punctuation and lowercase the word following each
/// period-to-comma conversion when `should_lowercase` approves it. Acronyms,
/// CamelCase terms, alphanumeric codes, and the pronoun `I` (with contractions)
/// are always preserved.
pub fn normalize_punctuation_with_case<F>(input: &str, mut should_lowercase: F) -> String
where
    F: FnMut(&str) -> bool,
{
    let text = input.trim();
    let mut output = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    let mut lowercase_next = false;
    while let Some((index, ch)) = chars.next() {
        if ch != '.' {
            if lowercase_next {
                if matches!(ch, ' ' | '\t') {
                    output.push(ch);
                    continue;
                }
                lowercase_next = false;
                if let Some(word) = extract_leading_word(&text[index..]) {
                    if is_lowercase_candidate(word) && should_lowercase(word) {
                        for lower in ch.to_lowercase() {
                            output.push(lower);
                        }
                        continue;
                    }
                }
            }
            output.push(ch);
            continue;
        }
        lowercase_next = false;
        let mut end = index + 1;
        while let Some(&(next, '.')) = chars.peek() {
            chars.next();
            end = next + 1;
        }
        // Preserve ellipses ("..." or "..") verbatim instead of turning them
        // into commas or stripping them.
        if end - index >= 2 {
            output.push_str(&text[index..end]);
            continue;
        }
        let closing_end = text[end..]
            .char_indices()
            .take_while(|(_, ch)| {
                matches!(ch, '"' | '\'' | ')' | ']' | '}' | '\u{201D}' | '\u{2019}')
            })
            .last()
            .map_or(end, |(offset, ch)| end + offset + ch.len_utf8());
        let rest = &text[closing_end..];
        // Dots inside numbers, URLs, email addresses, and filenames are not stops.
        if rest.chars().next().is_some_and(|ch| !ch.is_whitespace()) {
            output.push_str(&text[index..end]);
            continue;
        }
        let before = &text[..index];
        let word = before
            .split_whitespace()
            .last()
            .unwrap_or("")
            .trim_start_matches(['(', '[', '{', '"', '\'']);
        let list_marker = !word.is_empty()
            && word.chars().all(|ch| ch.is_ascii_digit())
            && before.rsplit('\n').next().unwrap_or("").trim() == word;
        let name_initial = word != "I"
            && word.len() == 1
            && word.chars().all(|ch| ch.is_ascii_uppercase())
            && rest
                .trim_start()
                .chars()
                .next()
                .is_some_and(|ch| ch.is_uppercase());
        if end == index + 1 && (is_abbreviation(word) || name_initial || list_marker) {
            output.push('.');
            continue;
        }
        while chars
            .peek()
            .is_some_and(|(offset, _)| *offset < closing_end)
        {
            chars.next();
        }
        output.push_str(&text[end..closing_end]);
        // Preserve paragraph boundaries rather than adding a comma before a newline.
        if !rest.trim().is_empty()
            && !rest
                .trim_start_matches([' ', '\t'])
                .starts_with(['\n', '\r'])
        {
            output.push(',');
            lowercase_next = true;
        }
    }
    output
}

fn extract_leading_word(s: &str) -> Option<&str> {
    let mut end = 0;
    let mut chars = s.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch.is_alphabetic() {
            end = idx + ch.len_utf8();
        } else if matches!(ch, '\'' | '\u{2019}')
            && end > 0
            && chars.peek().is_some_and(|(_, next)| next.is_alphabetic())
        {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    // Skip alphanumeric codes like H5, Q1, P0, V2.
    if s[end..].chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        return None;
    }
    Some(&s[..end])
}

fn is_lowercase_candidate(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_uppercase() {
        return false;
    }
    // Preserve acronyms and CamelCase (OK, PV, TTADK, ModelArk, McDonald).
    if chars.any(|ch| ch.is_uppercase()) {
        return false;
    }
    // Preserve the English pronoun "I" and its contractions.
    let normalized = word.replace('\u{2019}', "'");
    !matches!(normalized.as_str(), "I" | "I'm" | "I've" | "I'll" | "I'd")
}

fn is_abbreviation(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "mr" | "mrs"
            | "ms"
            | "dr"
            | "prof"
            | "sr"
            | "jr"
            | "st"
            | "vs"
            | "etc"
            | "e.g"
            | "i.e"
            | "a.m"
            | "p.m"
    ) || (word.contains('.')
        && word
            .split('.')
            .all(|part| part.chars().count() == 1 && part.chars().all(|ch| ch.is_alphabetic())))
}

fn normalized_word(token: &str) -> String {
    token
        .chars()
        .filter(|ch| ch.is_alphanumeric() || *ch == '\'')
        .collect::<String>()
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_uses_commas_without_a_terminal_period() {
        let options = LocalCleanupOptions {
            filler: false,
            repeats: false,
            corrections: false,
            preserve: true,
            punctuation: true,
        };
        for (input, expected) in [
            (
                "This is not a client entrance, it's configured by server.",
                "This is not a client entrance, it's configured by server",
            ),
            (
                "Then the name in the model selector is also wrong. Fix it.",
                "Then the name in the model selector is also wrong, fix it",
            ),
            ("Already clean", "Already clean"),
            ("Is it ready?", "Is it ready?"),
            ("Ship it!", "Ship it!"),
            ("So did I. Then we left.", "So did I, then we left"),
            ("So did I.", "So did I"),
        ] {
            assert_eq!(rewrite(input, options), expected);
        }
    }

    #[test]
    fn punctuation_preserves_technical_dots_and_abbreviations() {
        for input in [
            "Use 3.14 and v1.0.34",
            "Open example.com, email user@example.com, and read config.json",
            "Ask Dr. Chen and J. Smith in the U.S.",
            "1. Download\n2. Select",
        ] {
            assert_eq!(normalize_punctuation(input), input);
        }
        assert_eq!(
            normalize_punctuation("Use v1.0.34. Restart."),
            "Use v1.0.34, restart"
        );
    }

    #[test]
    fn punctuation_handles_quotes_paragraphs_and_repeated_periods() {
        for (input, expected) in [
            ("", ""),
            ("   ", ""),
            ("Wait... Next...", "Wait... Next..."),
            ("Write listening...", "Write listening..."),
            (
                "The L from listening... is still there.",
                "The L from listening... is still there",
            ),
            (
                "He said \"hello.\" Then left.",
                "He said \"hello\", then left",
            ),
            (
                "First paragraph.\nNext paragraph.",
                "First paragraph\nNext paragraph",
            ),
            (
                "Use (the server.) Then restart.",
                "Use (the server), then restart",
            ),
        ] {
            assert_eq!(normalize_punctuation(input), expected);
        }
    }

    #[test]
    fn punctuation_lowercases_ordinary_words_and_preserves_i_acronyms_and_approved_names() {
        assert_eq!(
            normalize_punctuation(
                "Read it. What's your thoughts? I'm ready. I left. OK then. ModelArk works. H5 too."
            ),
            "Read it, what's your thoughts? I'm ready, I left, OK then, ModelArk works, H5 too"
        );
        let input = "Makes sense. Sunsticker PV is negative. What's next.";
        assert_eq!(
            period_followed_words(input),
            vec!["Sunsticker".to_string(), "What's".to_string()]
        );
        assert_eq!(
            normalize_punctuation_with_case(input, |word| word != "Sunsticker"),
            "Makes sense, Sunsticker PV is negative, what's next"
        );
    }

    #[test]
    fn detects_explicit_spoken_period_commands() {
        assert!(has_spoken_period("Send it now period."));
        assert!(has_spoken_period("First part, PERIOD, second part"));
        assert!(has_spoken_period("End here full stop."));
        assert!(!has_spoken_period("Periodic check on it."));
        assert!(!has_spoken_period("Show me the mock."));
    }
}
