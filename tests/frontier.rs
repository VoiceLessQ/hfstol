//! `lookup_with_frontier`: the byte offset of the longest input prefix that is a
//! complete analysis on its own, checked on the committed toy fixtures.
//!
//! Each case states the prefix as a string and slices the word at the reported
//! offset, so an offset off a character boundary fails the test too.

use std::path::PathBuf;

use hfstol::Transducer;

fn load(stem: &str) -> Transducer {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/models")
        .join(format!("{stem}.hfstol"));
    Transducer::from_path(path).expect("load fixture")
}

/// The analyses of `word` and the prefix the frontier marks, `word[..frontier]`.
fn frontier<'w>(t: &Transducer, word: &'w str, banned: &[u16]) -> (Vec<String>, &'w str) {
    let (analyses, at) = t.lookup_with_frontier(word, banned).expect("lookup");
    (analyses.into_iter().map(|a| a.output).collect(), &word[..at])
}

#[test]
fn accepted_word_reaches_the_end() {
    let t = load("toy_nouns");
    for w in ["cat", "cats", "dog", "dogs"] {
        let (analyses, prefix) = frontier(&t, w, &[]);
        assert!(!analyses.is_empty(), "{w:?} should be accepted");
        assert_eq!(prefix, w);
    }
}

#[test]
fn rejected_word_stops_at_longest_complete_prefix() {
    let t = load("toy_nouns");
    for (w, want) in [
        ("catd", "cat"),
        ("catsd", "cats"), // both "cat" and "cats" stand alone: the longer wins
        ("dogcat", "dog"),
        ("ca", ""),       // live states, but no complete word yet
        ("do", ""),
    ] {
        let (analyses, prefix) = frontier(&t, w, &[]);
        assert!(analyses.is_empty(), "{w:?} should be rejected, got {analyses:?}");
        assert_eq!(prefix, want, "frontier of {w:?}");
    }
}

#[test]
fn analyses_match_lookup() {
    let t = load("toy_nouns");
    for w in ["cat", "cats", "dogs", "catd", "catsd", "ca"] {
        let plain: Vec<String> = t.lookup(w).unwrap().into_iter().map(|a| a.output).collect();
        assert_eq!(frontier(&t, w, &[]).0, plain, "{w:?}");
    }
}

/// A banned output symbol prunes every path that emits it, so a prefix only
/// reachable through it does not count. This is how a speller keeps the
/// `+Err/...` sublexica of a descriptive analyzer from passing as valid.
#[test]
fn banned_output_prunes_analyses_and_frontier() {
    let t = load("toy_nouns");
    let banned = t.symbols_where(|s| s == "+Pl");
    assert_eq!(banned.len(), 1);
    assert_eq!(t.alphabet.symbols[banned[0] as usize], "+Pl");

    assert_eq!(frontier(&t, "cats", &banned), (vec![], "cat"));
    assert_eq!(frontier(&t, "cat", &banned), (vec!["cat+N+Sg".to_string()], "cat"));
    // The ban applies to that call only.
    assert_eq!(frontier(&t, "cats", &[]).1, "cats");
}

/// HFST alphabets carry `@_UNKNOWN_SYMBOL_@`, so a character outside the
/// alphabet becomes an unknown token that no transition takes.
#[test]
fn unknown_character_stops_at_the_prefix_before_it() {
    let t = load("toy_nouns");
    for (w, want) in [("catz", "cat"), ("catsz", "cats"), ("cat€", "cat"), ("zcat", ""), ("fish", "")] {
        assert_eq!(frontier(&t, w, &[]), (vec![], want), "{w:?}");
    }
}

/// The hand-built `toy_weighted` has no unknown or identity symbol, so `b` and
/// `€` cannot be tokenised at all: the word gets no analyses, but the prefix
/// before them still counts.
#[test]
fn untokenisable_character_ends_the_walk() {
    let t = load("toy_weighted");
    for (w, want) in [("ab", "a"), ("a€", "a"), ("ba", "")] {
        assert_eq!(frontier(&t, w, &[]), (vec![], want), "{w:?}");
        assert!(t.lookup(w).unwrap().is_empty(), "lookup({w:?}) should be empty");
    }
}

/// Multichar symbols like `+Sg` are one token but several bytes.
#[test]
fn offsets_count_bytes_of_multichar_symbols() {
    let t = load("toy_nouns_gen");
    assert_eq!(frontier(&t, "cat+N+Pl", &[]), (vec!["cats".to_string()], "cat+N+Pl"));
    assert_eq!(frontier(&t, "cat+N+Sg+N", &[]), (vec![], "cat+N+Sg"));
}

/// Flag diacritics gate the frontier like any path: `a+Det+cat+N` reaches no
/// final state because the noun's `@R.CASE.NOM@` is never satisfied.
#[test]
fn flag_blocked_path_is_not_a_prefix() {
    let t = load("toy_flags_gen");
    assert_eq!(frontier(&t, "a+Det+cat+N", &[]), (vec![], ""));
    assert_eq!(frontier(&t, "the+Det+cat+N+N", &[]), (vec![], "the+Det+cat+N"));
}
