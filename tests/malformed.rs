//! Broken transducer files must fail to load with `Error::Format`, never panic.
//!
//! Each case is a tiny bare optimized-lookup file assembled in memory, so the
//! test needs no fixture. `well_formed_control` loads the same layout with every
//! value in range, which shows the builder itself is sound and each failure
//! comes from the one field the case breaks.

use hfstol::{Error, Transducer};

const NO_SYMBOL: u16 = u16::MAX;
const NO_TARGET: u32 = u32::MAX;
const TARGET_TABLE: u32 = 1 << 31;
const EPS: &str = "@_EPSILON_SYMBOL_@";

/// A bare unweighted file. `index_len` is the index-table size the header
/// claims, which may differ from `index.len()`.
fn bare(
    input_symbols: u16,
    symbols: &[&str],
    index_len: u32,
    index: &[(u16, u32)],
    transitions: &[(u16, u16, u32)],
) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(input_symbols.to_le_bytes());
    b.extend((symbols.len() as u16).to_le_bytes());
    b.extend(index_len.to_le_bytes());
    b.extend((transitions.len() as u32).to_le_bytes());
    b.extend(2u32.to_le_bytes()); // states
    b.extend(1u32.to_le_bytes()); // transitions
    for _ in 0..9 {
        b.extend(0u32.to_le_bytes()); // properties, weighted first: all off
    }
    for s in symbols {
        b.extend(s.as_bytes());
        b.push(0);
    }
    for &(input, target) in index {
        b.extend(input.to_le_bytes());
        b.extend(target.to_le_bytes());
    }
    for &(input, output, target) in transitions {
        b.extend(input.to_le_bytes());
        b.extend(output.to_le_bytes());
        b.extend(target.to_le_bytes());
    }
    b
}

/// `a` maps to the symbol numbered `output`, then ends in a final state.
fn a_to(output: u16) -> Vec<u8> {
    bare(
        2,
        &[EPS, "a"],
        3,
        &[(NO_SYMBOL, NO_TARGET), (NO_SYMBOL, NO_TARGET), (1, TARGET_TABLE + 1)],
        &[
            (NO_SYMBOL, NO_SYMBOL, NO_TARGET),
            (1, output, TARGET_TABLE + 2),
            (NO_SYMBOL, NO_SYMBOL, 1),
        ],
    )
}

fn format_error(bytes: &[u8]) -> String {
    match Transducer::from_bytes(bytes) {
        Err(Error::Format(m)) => m,
        Err(e) => panic!("expected a format error, got {e}"),
        Ok(_) => panic!("expected a format error, but the file loaded"),
    }
}

#[test]
fn well_formed_control() {
    let t = Transducer::from_bytes(&a_to(1)).expect("load");
    let out: Vec<String> = t.lookup("a").unwrap().into_iter().map(|a| a.output).collect();
    assert_eq!(out, ["a"]);
}

/// Used to panic in `from_bytes` while building the tokenizer.
#[test]
fn more_input_symbols_than_symbols() {
    let m = format_error(&bare(3, &[EPS, "a"], 0, &[], &[]));
    assert!(m.contains("input symbols"), "{m}");
}

/// Used to load, then panic in `lookup` when printing the analysis.
#[test]
fn output_symbol_out_of_range() {
    let m = format_error(&a_to(99));
    assert!(m.contains("output symbol 99"), "{m}");
}

/// Used to reserve memory for 2^32 - 1 entries before reading any of them,
/// which overflows the allocator on 32-bit targets such as wasm32.
#[test]
fn table_larger_than_file() {
    let m = format_error(&bare(1, &[EPS], u32::MAX, &[], &[]));
    assert!(m.contains("tables need"), "{m}");
}
