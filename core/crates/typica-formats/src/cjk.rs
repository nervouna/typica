fn is_cjk_char(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EBEF
            | 0x30000..=0x3134F
            | 0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x31F0..=0x31FF
            | 0xAC00..=0xD7AF
            | 0x1100..=0x11FF
            | 0x3130..=0x318F
    )
}

struct TextSegment {
    text: String,
    is_cjk: bool,
}

fn segment_cjk_runs(input: &str) -> Vec<TextSegment> {
    let mut segments = Vec::new();
    let mut current_text = String::new();
    let mut current_is_cjk: Option<bool> = None;

    for ch in input.chars() {
        let cjk = is_cjk_char(ch);
        match current_is_cjk {
            None => {
                current_text.push(ch);
                current_is_cjk = Some(cjk);
            }
            Some(prev) if prev == cjk => {
                current_text.push(ch);
            }
            Some(prev) => {
                segments.push(TextSegment {
                    text: std::mem::take(&mut current_text),
                    is_cjk: prev,
                });
                current_text.push(ch);
                current_is_cjk = Some(cjk);
            }
        }
    }

    if let Some(is_cjk) = current_is_cjk
        && !current_text.is_empty()
    {
        segments.push(TextSegment {
            text: current_text,
            is_cjk,
        });
    }

    segments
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
        for pair in chars.windows(2) {
            let mut bigram = String::with_capacity(8);
            bigram.push(pair[0]);
            bigram.push(pair[1]);
            bigrams.push(bigram);
        }
    }
    bigrams
}

pub fn augment_text_with_cjk_bigrams(input: &str) -> String {
    if input.is_empty() {
        return String::new();
    }
    let bigrams = extract_cjk_bigrams(input);
    if bigrams.is_empty() {
        return input.to_owned();
    }
    format!("{input} {}", bigrams.join(" "))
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
