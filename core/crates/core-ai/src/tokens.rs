//! Token estimates used before the active model's tokenizer is available.
//!
//! `AGT-002` asks for the system prompt to be measured with the active
//! model's tokenizer. Until llama.cpp tokenization is wired in, budgets are
//! checked with [`estimate_tokens_upper`], which over-counts for code and
//! English with common BPE vocabularies, so passing it implies passing the
//! real check.

use crate::message::Message;

/// Typical estimate: about four bytes per token.
pub fn estimate_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

/// Conservative upper bound: three bytes per token, or one per word and
/// punctuation mark, whichever is larger.
pub fn estimate_tokens_upper(text: &str) -> usize {
    let by_bytes = text.len().div_ceil(3);
    let by_pieces = text
        .split_whitespace()
        .map(|w| 1 + w.chars().filter(|c| c.is_ascii_punctuation()).count())
        .sum::<usize>();
    by_bytes.max(by_pieces)
}

pub fn estimate_messages(messages: &[Message]) -> usize {
    messages
        .iter()
        .map(|m| estimate_tokens(&m.text()) + 4)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upper_bound_dominates_estimate() {
        for s in [
            "",
            "hello world",
            "fn main() { println!(\"{}\", x); }",
            "a b c d e f g",
        ] {
            assert!(estimate_tokens_upper(s) >= estimate_tokens(s));
        }
    }
}
