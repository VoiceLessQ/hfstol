//! Tiny bare optimized-lookup files assembled in memory, for tests that need a
//! table layout no lexc fixture has.

pub const NO_SYMBOL: u16 = u16::MAX;
pub const NO_TARGET: u32 = u32::MAX;
/// Targets at or above this offset address the transition table.
pub const TARGET_TABLE: u32 = 1 << 31;
pub const EPS: &str = "@_EPSILON_SYMBOL_@";

/// A bare unweighted file. `index_len` is the index-table size the header
/// claims, which may differ from `index.len()`.
pub fn bare(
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
