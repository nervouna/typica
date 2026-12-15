struct TextSegment {
    text: String,
    is_cjk: bool,
}

pub fn is_cjk_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x1100..=0x11FF
            | 0x2E80..=0x2E99
            | 0x2E9B..=0x2EF3
            | 0x2F00..=0x2FD5
            | 0x3005
            | 0x3007
            | 0x3021..=0x3029
            | 0x3038..=0x303B
            | 0x3041..=0x3096
            | 0x309D..=0x309F
            | 0x30A1..=0x30FA
            | 0x30FD..=0x30FF
            | 0x3131..=0x318E
            | 0x31F0..=0x31FF
            | 0x32D0..=0x32FE
            | 0x3300..=0x3357
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA960..=0xA97C
            | 0xAC00..=0xD7A3
            | 0xD7B0..=0xD7C6
            | 0xD7CB..=0xD7FB
            | 0xF900..=0xFA6D
            | 0xFA70..=0xFAD9
            | 0xFF66..=0xFF6F
            | 0xFF71..=0xFF9D
            | 0xFFA0..=0xFFBE
            | 0xFFC2..=0xFFC7
            | 0xFFCA..=0xFFCF
            | 0xFFD2..=0xFFD7
            | 0xFFDA..=0xFFDC
            | 0x1AFF0..=0x1AFF3
            | 0x1AFF5..=0x1AFFB
            | 0x1AFFD..=0x1AFFE
            | 0x1B000..=0x1B11F
            | 0x1B120..=0x1B122
            | 0x1B132
            | 0x1B150..=0x1B152
            | 0x1B155
            | 0x1B164..=0x1B167
            | 0x1F200
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B739
            | 0x2B740..=0x2B81D
            | 0x2B820..=0x2CEA1
            | 0x2CEB0..=0x2EBE0
            | 0x2EBF0..=0x2EE5D
            | 0x2F800..=0x2FA1D
            | 0x30000..=0x3134A
            | 0x31350..=0x323AF
    )
}

fn segment_cjk_runs(input: &str) -> Vec<TextSegment> {
    let mut segments = Vec::new();
    let mut current_text = String::new();
    let mut current_is_cjk: Option<bool> = None;

    for ch in input.chars() {
        let is_cjk = is_cjk_char(ch);
        match current_is_cjk {
            None => {
                current_text.push(ch);
                current_is_cjk = Some(is_cjk);
            }
            Some(prev) if prev == is_cjk => {
                current_text.push(ch);
            }
            Some(prev) => {
                segments.push(TextSegment {
                    text: std::mem::take(&mut current_text),
                    is_cjk: prev,
                });
                current_text.push(ch);
                current_is_cjk = Some(is_cjk);
            }
        }
    }

    if !current_text.is_empty()
        && let Some(is_cjk) = current_is_cjk
    {
        segments.push(TextSegment {
            text: current_text,
            is_cjk,
        });
    }

    segments
}

fn push_cjk_bigrams(chars: &[char], out: &mut Vec<String>) {
    for pair in chars.windows(2) {
        let mut bigram = String::with_capacity(pair[0].len_utf8() + pair[1].len_utf8());
        bigram.push(pair[0]);
        bigram.push(pair[1]);
        out.push(bigram);
    }
}

fn join_augmented_text(input: &str, tokens: Vec<String>) -> String {
    if input.is_empty() {
        return String::new();
    }
    if tokens.is_empty() {
        return input.to_owned();
    }
    format!("{input} {}", tokens.join(" "))
}

pub fn extract_cjk_bigrams(input: &str) -> Vec<String> {
    if input.is_empty() {
        return Vec::new();
    }
    let mut bigrams = Vec::new();
    for seg in segment_cjk_runs(input) {
        if !seg.is_cjk {
            continue;
        }
        let chars: Vec<char> = seg.text.chars().collect();
        if chars.len() < 2 {
            continue;
        }
        push_cjk_bigrams(&chars, &mut bigrams);
    }
    bigrams
}

pub fn augment_text_with_cjk_bigrams(input: &str) -> String {
    join_augmented_text(input, extract_cjk_bigrams(input))
}

pub fn extract_cjk_fts_tokens(input: &str) -> Vec<String> {
    if input.is_empty() {
        return Vec::new();
    }
    let segments = segment_cjk_runs(input);
    let mut tokens = Vec::new();
    for (idx, seg) in segments.iter().enumerate() {
        if !seg.is_cjk {
            continue;
        }
        let chars: Vec<char> = seg.text.chars().collect();
        if chars.len() >= 2 {
            push_cjk_bigrams(&chars, &mut tokens);
        }
        let prev_alnum = idx > 0
            && segments[idx - 1]
                .text
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
        let next_alnum = idx + 1 < segments.len()
            && segments[idx + 1]
                .text
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric);
        if (chars.len() >= 2 || prev_alnum || next_alnum)
            && let Some(&trailing) = chars.last()
        {
            tokens.push(trailing.to_string());
        }
    }
    tokens
}

pub fn augment_text_for_fts(input: &str) -> String {
    join_augmented_text(input, extract_cjk_fts_tokens(input))
}

pub fn build_fts_match_query(raw: &str) -> Option<String> {
    let raw_tokens: Vec<String> = raw
        .split_whitespace()
        .map(|token| token.replace(['"', '*'], "").trim().to_owned())
        .filter(|token| !token.is_empty())
        .collect();

    if raw_tokens.is_empty() {
        return None;
    }

    let mut fts_terms = Vec::new();
    for token in raw_tokens {
        for seg in segment_cjk_runs(&token) {
            if seg.is_cjk {
                let chars: Vec<char> = seg.text.chars().collect();
                if chars.len() == 1 {
                    fts_terms.push(format!("\"{}\"*", chars[0]));
                } else {
                    let bigrams: Vec<String> = chars
                        .windows(2)
                        .map(|pair| format!("\"{}{}\"", pair[0], pair[1]))
                        .collect();
                    fts_terms.push(format!(
                        "(({}) OR \"{}\"*)",
                        bigrams.join(" AND "),
                        seg.text
                    ));
                }
            } else if seg.text.chars().any(char::is_alphanumeric) {
                fts_terms.push(format!("\"{}\"", seg.text));
            }
        }
    }

    if fts_terms.is_empty() {
        None
    } else {
        Some(fts_terms.join(" AND "))
    }
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn build_search_snippet(
    title: &str,
    content_inline: Option<&str>,
    extracted_text: Option<&str>,
    query: &str,
) -> String {
    let sources: Vec<String> = [content_inline, extracted_text, Some(title)]
        .into_iter()
        .flatten()
        .map(collapse_whitespace)
        .filter(|s| !s.is_empty())
        .collect();

    if sources.is_empty() {
        return String::new();
    }

    let mut needles = Vec::new();
    let trimmed = query.trim();
    if !trimmed.is_empty() {
        needles.push(trimmed.to_owned());
        for part in trimmed.split_whitespace() {
            if !part.is_empty() {
                needles.push(part.to_owned());
            }
        }
        needles.extend(extract_cjk_bigrams(trimmed));
    }

    for source in &sources {
        let lower = source.to_lowercase();
        for needle in &needles {
            let needle_lower = needle.to_lowercase();
            if let Some(byte_idx) = lower.find(&needle_lower) {
                let char_idx = lower[..byte_idx].chars().count();
                let chars: Vec<char> = source.chars().collect();
                if chars.len() <= 180 {
                    return source.clone();
                }
                let start = char_idx.saturating_sub(60);
                let end = (start + 180).min(chars.len());
                let slice: String = chars[start..end].iter().collect();
                let prefix = if start > 0 { "..." } else { "" };
                let suffix = if end < chars.len() { "..." } else { "" };
                return format!("{prefix}{slice}{suffix}");
            }
        }
    }

    let fallback_chars: Vec<char> = sources[0].chars().collect();
    if fallback_chars.len() <= 180 {
        sources[0].clone()
    } else {
        let prefix: String = fallback_chars[..180].iter().collect();
        format!("{prefix}...")
    }
}
