//! Multilingual word tokenizer (goal.md §5bis-B).
//!
//! Tantivy's `SimpleTokenizer` splits on every non alphanumeric char, which
//! cuts Arabic words in pieces at each vowel mark (tashkeel is a combining
//! mark, not a letter). This tokenizer keeps combining marks inside words and
//! emits a *normalized* token text while keeping the byte offsets of the
//! original text, so highlighting stays exact.

use tantivy::tokenizer::{Token, TokenStream, Tokenizer};

use super::normalize::{fold, lowercase_strip_arabic_marks};

/// How token text is normalized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Folding {
    /// Lowercase + remove all diacritics (Latin accents, Arabic tashkeel) +
    /// unify Arabic letter variants. Used by the generic `body` field:
    /// "resume" finds "résumé", "عقد" finds "عَقْد".
    Full,
    /// Lowercase + remove Arabic marks only; Latin accents are kept because the
    /// Snowball stemmers expect them ("contrats" → "contrat").
    StemInput,
}

#[derive(Clone)]
pub struct WordTokenizer {
    folding: Folding,
    /// Also emit the pieces of a word joined by "_" (index side, BUG-082).
    parts: bool,
    token: Token,
}

impl WordTokenizer {
    /// Whole words only: the words of a search, the highlighter.
    pub fn new(folding: Folding) -> Self {
        Self { folding, parts: false, token: Token::default() }
    }

    /// For the index: a word joined by "_" ("Bloons_Supermonkey_2") is kept
    /// whole and its pieces ("bloons", "supermonkey", "2") are added at the
    /// same position, so `supermonkey` finds it and `facture_2024` still
    /// finds the whole word (phrases keep their positions).
    pub fn with_parts(folding: Folding) -> Self {
        Self { folding, parts: true, token: Token::default() }
    }
}

/// Letters, digits, combining marks and connector punctuation ("_") form words.
pub(crate) fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || is_combining_mark(c)
}

/// The pieces of a word joined by "_", as byte ranges in `word`; empty when
/// it has fewer than two (`_init_` has one: "init").
pub fn compound_parts(word: &str) -> Vec<std::ops::Range<usize>> {
    if !word.contains('_') {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, _) in word.match_indices('_').chain(std::iter::once((word.len(), ""))) {
        if i > start {
            parts.push(start..i);
        }
        start = i + 1;
    }
    if parts.len() < 2 {
        parts.clear();
    }
    parts
}

fn is_combining_mark(c: char) -> bool {
    matches!(c,
        '\u{0300}'..='\u{036F}' // Latin combining diacritics
        | '\u{0610}'..='\u{061A}'
        | '\u{064B}'..='\u{065F}' // Arabic tashkeel
        | '\u{0670}'
        | '\u{06D6}'..='\u{06ED}'
    )
}

pub struct WordTokenStream<'a> {
    text: &'a str,
    cursor: usize,
    folding: Folding,
    parts: bool,
    /// Pieces of the last word joined by "_" still to emit (byte ranges in
    /// `text`, last one first).
    pending: Vec<std::ops::Range<usize>>,
    token: &'a mut Token,
}

impl Tokenizer for WordTokenizer {
    type TokenStream<'a> = WordTokenStream<'a>;

    fn token_stream<'a>(&'a mut self, text: &'a str) -> WordTokenStream<'a> {
        self.token.reset();
        WordTokenStream { text, cursor: 0, folding: self.folding, parts: self.parts, pending: Vec::new(), token: &mut self.token }
    }
}

impl WordTokenStream<'_> {
    /// Sets the token to `text[start..end]`, normalized; `false` when it
    /// folds to nothing (a word made only of marks).
    fn set(&mut self, start: usize, end: usize) -> bool {
        let raw = &self.text[start..end];
        self.token.text.clear();
        match self.folding {
            Folding::Full => self.token.text.push_str(&fold(raw)),
            Folding::StemInput => self.token.text.push_str(&lowercase_strip_arabic_marks(raw)),
        }
        self.token.offset_from = start;
        self.token.offset_to = end;
        !self.token.text.is_empty()
    }
}

impl TokenStream for WordTokenStream<'_> {
    fn advance(&mut self) -> bool {
        // The pieces of the previous word, at its position.
        while let Some(part) = self.pending.pop() {
            if self.set(part.start, part.end) {
                return true;
            }
        }
        loop {
            let rest = &self.text[self.cursor..];
            let Some(start_rel) = rest.find(is_word_char) else {
                self.cursor = self.text.len();
                return false;
            };
            let start = self.cursor + start_rel;
            let end = self.text[start..]
                .find(|c: char| !is_word_char(c))
                .map_or(self.text.len(), |e| start + e);
            self.cursor = end;
            self.token.position = self.token.position.wrapping_add(1);
            if self.parts {
                self.pending = compound_parts(&self.text[start..end]).into_iter().rev().map(|r| start + r.start..start + r.end).collect();
            }
            // A word made only of marks folds to nothing: skip it.
            if self.set(start, end) {
                return true;
            }
            self.pending.clear();
        }
    }

    fn token(&self) -> &Token {
        self.token
    }

    fn token_mut(&mut self) -> &mut Token {
        self.token
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(folding: Folding, text: &str) -> Vec<(String, usize, usize)> {
        let mut tokenizer = WordTokenizer::new(folding);
        let mut stream = tokenizer.token_stream(text);
        let mut out = Vec::new();
        while stream.advance() {
            let t = stream.token();
            out.push((t.text.clone(), t.offset_from, t.offset_to));
        }
        out
    }

    #[test]
    fn folds_latin_accents_and_keeps_offsets() {
        let t = tokens(Folding::Full, "Le Résumé, l’été");
        assert_eq!(t[0].0, "le");
        assert_eq!(t[1].0, "resume");
        assert_eq!(&"Le Résumé, l’été"[t[1].1..t[1].2], "Résumé");
        assert_eq!(t.last().unwrap().0, "ete");
    }

    #[test]
    fn keeps_arabic_word_with_tashkeel_whole() {
        let text = "هذا العَقْدُ مُهِمّ";
        let t = tokens(Folding::Full, text);
        assert_eq!(t.len(), 3);
        assert_eq!(t[1].0, "العقد");
        assert_eq!(&text[t[1].1..t[1].2], "العَقْدُ");
    }

    #[test]
    fn stem_input_keeps_latin_accents() {
        let t = tokens(Folding::StemInput, "Contrats Signés");
        assert_eq!(t[0].0, "contrats");
        assert_eq!(t[1].0, "signés");
    }

    #[test]
    fn underscores_and_digits_stay_in_words() {
        let t = tokens(Folding::Full, "facture_2024-117.xlsx");
        let words: Vec<_> = t.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(words, ["facture_2024", "117", "xlsx"]);
    }

    /// BUG-082: "supermonkey" must find "Bloons_Supermonkey_2_v1.8.3.apks".
    #[test]
    fn the_index_also_keeps_the_pieces_of_words_joined_by_underscores() {
        let text = "Bloons_Supermonkey_2_v1.8.3";
        let mut tokenizer = WordTokenizer::with_parts(Folding::Full);
        let mut stream = tokenizer.token_stream(text);
        let mut out = Vec::new();
        while stream.advance() {
            let t = stream.token();
            out.push((t.text.clone(), &text[t.offset_from..t.offset_to], t.position));
        }
        assert_eq!(
            out,
            [
                ("bloons_supermonkey_2_v1".to_owned(), "Bloons_Supermonkey_2_v1", 0),
                ("bloons".to_owned(), "Bloons", 0),
                ("supermonkey".to_owned(), "Supermonkey", 0),
                ("2".to_owned(), "2", 0),
                ("v1".to_owned(), "v1", 0),
                ("8".to_owned(), "8", 1),
                ("3".to_owned(), "3", 2),
            ]
        );
        // Searches keep whole words: "facture_2024" stays one word.
        assert_eq!(tokens(Folding::Full, "facture_2024").len(), 1);
        assert!(compound_parts("_init_").is_empty(), "one piece only: nothing more to index");
        assert_eq!(compound_parts("a__b"), [0..1, 3..4]);
    }
}
