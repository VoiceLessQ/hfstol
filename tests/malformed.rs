//! Broken transducer files must fail to load with `Error::Format`, never panic.
//!
//! Each case is a tiny bare optimized-lookup file assembled in memory, so the
//! test needs no fixture. `well_formed_control` loads the same layout with every
//! value in range, which shows the builder itself is sound and each failure
//! comes from the one field the case breaks.

mod common;

use common::{bare, EPS, NO_SYMBOL, NO_TARGET, TARGET_TABLE};
use hfstol::{Error, Transducer};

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
