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

/// Normalize sentence punctuation without changing words or meaningful dots.
pub fn normalize_punctuation(input: &str) -> String {
    let text = input.trim();
    let mut output = String::with_capacity(text.len());
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if ch != '.' {
            output.push(ch);
            continue;
        }
        let mut end = index + 1;
        while let Some(&(next, '.')) = chars.peek() {
            chars.next();
            end = next + 1;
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
        }
    }
    output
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
                "Then the name in the model selector is also wrong, Fix it",
            ),
            ("Already clean", "Already clean"),
            ("Is it ready?", "Is it ready?"),
            ("Ship it!", "Ship it!"),
            ("So did I. Then we left.", "So did I, Then we left"),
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
            "Use v1.0.34, Restart"
        );
    }

    #[test]
    fn punctuation_handles_quotes_paragraphs_and_repeated_periods() {
        for (input, expected) in [
            ("", ""),
            ("   ", ""),
            ("Wait... Next...", "Wait, Next"),
            (
                "He said \"hello.\" Then left.",
                "He said \"hello\", Then left",
            ),
            (
                "First paragraph.\nNext paragraph.",
                "First paragraph\nNext paragraph",
            ),
            (
                "Use (the server.) Then restart.",
                "Use (the server), Then restart",
            ),
        ] {
            assert_eq!(normalize_punctuation(input), expected);
        }
    }
}
