//! Differential tests against committed reference output.
//!
//! Two layers:
//!   * `toy_*` fixtures in `tests/models/` — small, redistributable transducers
//!     built from lexc by `build_fixtures.py`, verified against checked-in
//!     expected output. No HFST install or download required. Both directions
//!     are covered: the `toy_*` analyzers (surface -> analysis) and the
//!     `toy_*_gen` generators (analysis -> surface).
//!   * an optional large run against the real Greenlandic analyzer, used only
//!     when `oracle/cases.tsv` has been generated locally (see
//!     `oracle/gen_oracle.py`).
//!
//! Lookup is direction-agnostic: a generator is just a transducer whose input
//! side is the analysis, so the same traversal applies it. A test whose fixture
//! is absent skips, so a fresh checkout stays green.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use hfstol::Transducer;

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Parse an expected `.tsv` (`input<TAB>analysis`, `+?` => no analysis) into
/// `input -> set of analyses`.
fn parse_expected(text: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut m: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in text.lines() {
        let mut f = line.splitn(2, '\t');
        let (Some(inp), Some(out)) = (f.next(), f.next()) else {
            continue;
        };
        let entry = m.entry(inp.to_string()).or_default();
        if out != "+?" {
            entry.insert(out.to_string());
        }
    }
    m
}

/// Compare a transducer's analyses against expected output. Skips if either
/// file is absent.
fn check(transducer: PathBuf, expected_tsv: PathBuf, label: &str) {
    if !transducer.exists() || !expected_tsv.exists() {
        eprintln!("skip {label}: fixture not present");
        return;
    }
    let t = Transducer::from_path(&transducer).expect("load transducer");
    let expected = parse_expected(&std::fs::read_to_string(&expected_tsv).expect("read expected"));

    let mut mismatches = Vec::new();
    for (inp, exp) in &expected {
        let got: BTreeSet<String> = match t.lookup(inp) {
            Ok(rs) => rs.into_iter().map(|a| a.output).collect(),
            Err(e) => panic!("{label}: lookup({inp:?}) errored: {e}"),
        };
        if &got != exp {
            mismatches.push(format!("  {inp:?}: expected {exp:?}, got {got:?}"));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{label}: {} input(s) disagree with the oracle:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}

fn toy(stem: &str) {
    let dir = manifest().join("tests/models");
    check(
        dir.join(format!("{stem}.hfstol")),
        dir.join(format!("{stem}.expected.tsv")),
        stem,
    );
}

#[test]
fn toy_nouns() {
    toy("toy_nouns");
}

#[test]
fn toy_flags() {
    toy("toy_flags");
}

#[test]
fn toy_nouns_gen() {
    toy("toy_nouns_gen");
}

/// Generation direction with flag gating: `the+Det+cat+N` generates `thecat`
/// (the `@P.CASE.NOM@` path satisfies the noun's `@R.CASE.NOM@`), while
/// `a+Det+cat+N` generates nothing (the flag is never set).
#[test]
fn toy_flags_gen() {
    toy("toy_flags_gen");
}

/// Weighted lookup, checked in order and with weights: the reference prints
/// lowest weight first, ties in traversal order. The fixture is hand-assembled
/// by `build_weighted.py` to cover both final-weight encodings.
#[test]
fn toy_weighted() {
    let dir = manifest().join("tests/models");
    let (path, tsv) = (dir.join("toy_weighted.hfstol"), dir.join("toy_weighted.expected.tsv"));
    if !path.exists() || !tsv.exists() {
        eprintln!("skip toy_weighted: fixture not present");
        return;
    }
    let t = Transducer::from_path(&path).expect("load toy_weighted");
    assert!(t.header.weighted, "toy_weighted must load as weighted");

    // `input<TAB>output<TAB>weight` rows in reference order; `input<TAB>+?` = none.
    let mut expected: BTreeMap<String, Vec<(String, f32)>> = BTreeMap::new();
    for line in std::fs::read_to_string(&tsv).expect("read expected").lines() {
        let f: Vec<&str> = line.split('\t').collect();
        let entry = expected.entry(f[0].to_string()).or_default();
        if f.get(1) != Some(&"+?") {
            entry.push((f[1].to_string(), f[2].parse().expect("weight")));
        }
    }
    assert!(!expected.is_empty(), "toy_weighted.expected.tsv is empty");
    for (inp, exp) in &expected {
        let got: Vec<(String, f32)> = t
            .lookup(inp)
            .expect("lookup")
            .into_iter()
            .map(|a| (a.output, a.weight))
            .collect();
        assert_eq!(&got, exp, "toy_weighted: {inp:?} disagrees with the reference");
    }
}

/// A bare optimized-lookup file (no `HFST` wrapper) must load and apply
/// identically to the wrapped one. We strip the wrapper from a committed toy
/// fixture in memory rather than ship a second binary; the weighted flag then
/// has to come from the OL header instead of the wrapper's `type`.
#[test]
fn bare_ol_header() {
    let path = manifest().join("tests/models/toy_nouns.hfstol");
    if !path.exists() {
        eprintln!("skip bare_ol_header: fixture not present");
        return;
    }
    let bytes = std::fs::read(&path).expect("read toy_nouns.hfstol");
    assert_eq!(&bytes[..4], b"HFST", "fixture should be HFST-wrapped");
    // Wrapper = "HFST"(4) + \0(1) + u16 len(2) + \0(1) + len bytes.
    let len = u16::from_le_bytes([bytes[5], bytes[6]]) as usize;
    let bare = &bytes[8 + len..];

    let wrapped = Transducer::from_bytes(&bytes).expect("load wrapped");
    let raw = Transducer::from_bytes(bare).expect("load bare");
    assert!(!raw.header.weighted, "toy_nouns is unweighted (read from OL header)");
    for w in ["cat", "cats", "dog", "dogs", "fish"] {
        let a: Vec<String> = wrapped.lookup(w).unwrap().into_iter().map(|x| x.output).collect();
        let b: Vec<String> = raw.lookup(w).unwrap().into_iter().map(|x| x.output).collect();
        assert_eq!(a, b, "bare vs wrapped disagree on {w:?}");
    }
}

/// Locate a real Greenlandic transducer automatically: `HFSTOL_KAL_DIR` wins if
/// set, otherwise walk up from the crate looking for a sibling `Oqaatsit`
/// checkout (`Oqaatsit/sources/kal/<file>`). Returns `None` when nothing is
/// found, so the big runs self-skip with no machine-specific path in the source.
fn kal(file: &str) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("HFSTOL_KAL_DIR") {
        return Some(PathBuf::from(dir).join(file));
    }
    manifest()
        .ancestors()
        .map(|base| base.join("Oqaatsit/sources/kal").join(file))
        .find(|p| p.exists())
}

/// Large local-only run against the real Greenlandic analyzer. Self-skips when
/// the transducer can't be found (see `kal`) or `oracle/gen_oracle.py` hasn't
/// produced `oracle/cases.tsv`.
#[test]
fn greenlandic_oracle() {
    let Some(transducer) = kal("analyser-gt-desc.hfstol") else {
        eprintln!("skip greenlandic: no transducer found (set HFSTOL_KAL_DIR)");
        return;
    };
    check(transducer, manifest().join("oracle/cases.tsv"), "greenlandic");
}

/// Large local-only run against the real Greenlandic *generator* (analysis ->
/// surface). Self-skips when the transducer can't be found or
/// `oracle/gen_oracle.py` hasn't produced `oracle/cases_gen.tsv`.
#[test]
fn greenlandic_generator_oracle() {
    let Some(transducer) = kal("generator-gt-norm.hfstol") else {
        eprintln!("skip greenlandic-gen: no transducer found (set HFSTOL_KAL_DIR)");
        return;
    };
    check(transducer, manifest().join("oracle/cases_gen.tsv"), "greenlandic-gen");
}

/// The analyzer's URL lexicon has `0:#` self-loops, which used to overflow the
/// stack on input such as `www.knr.gl/`. No oracle here: the reference prints
/// `#` without end.
#[test]
fn greenlandic_url_cycles_terminate() {
    let Some(path) = kal("analyser-gt-desc.hfstol").filter(|p| p.exists()) else {
        eprintln!("skip greenlandic-url: no transducer found (set HFSTOL_KAL_DIR)");
        return;
    };
    let t = Transducer::from_path(&path).expect("load analyzer");
    for word in ["www.knr.gl/", "knr.gl/nyheder", "00.ac/"] {
        let outputs: Vec<String> = t.lookup(word).unwrap().into_iter().map(|a| a.output).collect();
        assert!(!outputs.is_empty(), "{word:?} has no analyses");
        let echoes = |o: &String| o.replace('#', "").starts_with(word);
        assert!(outputs.iter().all(echoes), "{word:?}: {outputs:?}");
    }
}
