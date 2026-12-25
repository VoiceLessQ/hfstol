//! Input-free cycles: a path that comes back to a state at the same input
//! position, in the same flag state, stops there. These transducers used to
//! overflow the stack (as `hfst-optimized-lookup` still crashes on them).

mod common;

use common::{bare, EPS, NO_SYMBOL as NS, NO_TARGET as NT, TARGET_TABLE as TT};
use hfstol::Transducer;

fn outputs(bytes: &[u8], word: &str) -> Vec<String> {
    let t = Transducer::from_bytes(bytes).expect("load");
    let mut out: Vec<String> = t.lookup(word).unwrap().into_iter().map(|a| a.output).collect();
    out.sort();
    out
}

/// `a` reaches a final state that has an epsilon loop emitting `X`. Taken
/// freely, the loop gives a, aX, aXX, ... without end; the walk keeps the
/// one analysis that does not go round it.
#[test]
fn epsilon_loop_with_output() {
    let file = bare(
        2,
        &[EPS, "a", "X"],
        3,
        &[(NS, NT), (NS, NT), (1, TT + 1)],
        &[
            (NS, NS, NT),
            (1, 1, TT + 2), // a:a -> state 2
            (NS, NS, 1),    // state 2: final
            (0, 2, TT + 2), // 0:X back to state 2
            (NS, NS, NT),
        ],
    );
    assert_eq!(outputs(&file, "a"), ["a"]);
}

/// The loop F -@P.F.on@-> G -0-> F sets a flag on its first lap, so its second
/// visit to F is in a new flag state and must go on: only from there does
/// `@R.F.on@` let the path reach `Z`. Pruning on the node alone would lose
/// `aZ`; the second lap repeats G in the same state and stops.
#[test]
fn flag_state_decides_what_repeats() {
    let file = bare(
        4,
        &[EPS, "a", "@P.F.on@", "@R.F.on@", "Z"],
        5,
        &[(NS, NT), (NS, NT), (1, TT + 1), (NS, NT), (NS, NT)],
        &[
            (NS, NS, NT),
            (1, 1, TT + 2), // a:a -> F
            (NS, NS, NT),   // F: not final
            (2, 2, TT + 5), // @P.F.on@ -> G
            (3, 3, TT + 7), // @R.F.on@ -> H
            (NS, NS, NT),   // G
            (0, 0, TT + 2), // 0 -> F
            (NS, NS, NT),   // H
            (0, 4, TT + 9), // 0:Z -> K
            (NS, NS, 1),    // K: final
            (NS, NS, NT),
        ],
    );
    assert_eq!(outputs(&file, "a"), ["aZ"]);
}
