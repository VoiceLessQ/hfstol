//! The transducer itself: the two ordered tables and the lookup entry point.
//!
//! After the alphabet come two arrays:
//!   * the **transition index table** (`size_of_index_table` entries, 6 bytes
//!     each: `u16` input symbol + `u32` target), and
//!   * the **transition table** (`size_of_target_table` entries, 8 bytes each,
//!     plus a trailing `f32` weight when the transducer is weighted: `u16`
//!     input + `u16` output + `u32` target).
//!
//! Lookup walks the input symbol by symbol, following index entries into the
//! transition table, honouring flag diacritics, and collecting the output
//! symbols of every path that reaches a final state.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Reverse;

#[cfg(feature = "std")]
use std::path::Path;

use crate::alphabet::{Alphabet, FlagDiacriticOperation, FlagOp, EPSILON};
use crate::error::{Error, Result};
use crate::header::{Cursor, Header};

/// Sentinel input symbol meaning "no symbol" / empty index slot.
pub(crate) const NO_SYMBOL: u16 = u16::MAX;
/// Sentinel target meaning "no transition".
pub(crate) const NO_TARGET: u32 = u32::MAX;
/// Targets at or above this offset address the transition table; below it they
/// address the index table.
pub(crate) const TARGET_TABLE_START: u32 = 1 << 31;

/// One entry of the transition index table.
#[derive(Debug, Clone, Copy)]
pub(crate) struct IndexEntry {
    pub input: u16,
    pub target: u32,
}

/// One entry of the transition table.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TransitionEntry {
    pub input: u16,
    pub output: u16,
    pub target: u32,
    pub weight: f32,
}

/// A single analysis (or generation) result.
#[derive(Debug, Clone)]
pub struct Analysis {
    /// The concatenated output symbols, e.g. `"inuk+N+Abs+Sg"`.
    pub output: String,
    /// Path weight (always `0.0` for unweighted transducers).
    pub weight: f32,
}

/// A loaded optimized-lookup transducer.
#[derive(Debug, Clone)]
pub struct Transducer {
    pub header: Header,
    pub alphabet: Alphabet,
    pub(crate) index_table: Vec<IndexEntry>,
    pub(crate) transition_table: Vec<TransitionEntry>,
    /// Input symbols eligible for surface tokenisation, ordered longest-string
    /// first so multichar symbols win. Precomputed at load so `lookup` does not
    /// rebuild and re-sort the list on every call.
    tokenizer_order: Vec<u16>,
    /// States on a cycle of input-free transitions, sorted. `lookup` tracks its
    /// path only through these, to cut such cycles short.
    cycle_nodes: Vec<u32>,
}

impl Transducer {
    /// Load a transducer from a `.hfstol` file. Requires the `std` feature.
    #[cfg(feature = "std")]
    pub fn from_path<P: AsRef<Path>>(path: P) -> Result<Transducer> {
        let bytes = std::fs::read(path)?;
        Transducer::from_bytes(&bytes)
    }

    /// Load a transducer from in-memory bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Transducer> {
        let mut c = Cursor::new(bytes);
        let header = Header::parse(&mut c)?;
        let alphabet = Alphabet::parse(&mut c, header.number_of_symbols)?;

        // Check the claimed table sizes against the file before allocating for them.
        let transition_bytes: u64 = if header.weighted { 12 } else { 8 };
        let needed = u64::from(header.size_of_index_table) * 6
            + u64::from(header.size_of_target_table) * transition_bytes;
        if needed > c.remaining().len() as u64 {
            return Err(Error::Format(format!(
                "tables need {needed} bytes but only {} remain in the file",
                c.remaining().len()
            )));
        }

        let mut index_table = Vec::with_capacity(header.size_of_index_table as usize);
        for _ in 0..header.size_of_index_table {
            let input = c.u16()?;
            let target = c.u32()?;
            index_table.push(IndexEntry { input, target });
        }

        let mut transition_table = Vec::with_capacity(header.size_of_target_table as usize);
        for n in 0..header.size_of_target_table {
            let input = c.u16()?;
            let output = c.u16()?;
            let target = c.u32()?;
            let weight = if header.weighted { c.f32()? } else { 0.0 };
            // Lookup prints the output of every real transition, so it must name a symbol.
            if input != NO_SYMBOL && output >= header.number_of_symbols {
                return Err(Error::Format(format!(
                    "transition {n} has output symbol {output}, but there are only {} symbols",
                    header.number_of_symbols
                )));
            }
            transition_table.push(TransitionEntry {
                input,
                output,
                target,
                weight,
            });
        }

        // The literal, matchable input symbols (surface side) are the first
        // `number_of_input_symbols` entries, excluding epsilon, flags and the
        // identity/unknown markers. Order them longest-string first so
        // multichar symbols win during longest-match tokenisation.
        let n_in = header.number_of_input_symbols as usize;
        let mut tokenizer_order: Vec<u16> = (0..n_in)
            .map(|i| i as u16)
            .filter(|&i| !alphabet.is_epsilon_like(i))
            .filter(|&i| {
                let s = &alphabet.symbols[i as usize];
                !s.is_empty() && Some(i) != alphabet.identity && Some(i) != alphabet.unknown
            })
            .collect();
        tokenizer_order.sort_by_key(|&i| Reverse(alphabet.symbols[i as usize].len()));
        let cycle_nodes = input_free_cycle_nodes(&index_table, &transition_table, &alphabet);

        Ok(Transducer {
            header,
            alphabet,
            index_table,
            transition_table,
            tokenizer_order,
            cycle_nodes,
        })
    }

    /// Apply the transducer to `input`, returning every accepted analysis.
    ///
    /// The input is tokenised into symbol numbers by longest match against the
    /// alphabet (unmatched characters become `@_UNKNOWN_SYMBOL_@`), then the
    /// index and transition tables are walked depth-first. Epsilon and flag
    /// transitions consume no input; flag diacritics gate the path and are
    /// erased from the output. Every path that reaches a final state at the end
    /// of the input yields one [`Analysis`]. For a weighted transducer the
    /// results come lowest weight first, ties in traversal order, which is the
    /// order `hfst-optimized-lookup` prints them in.
    ///
    /// A path that comes back to a state it already stood in, at the same input
    /// position and with the same flag state, goes no further: an input-free
    /// cycle there could repeat without end. The results are those of the paths
    /// without such a repeat, so a transducer with input-free cycles yields a
    /// finite list instead of running out of stack.
    pub fn lookup(&self, input: &str) -> Result<Vec<Analysis>> {
        Ok(self.walk(input, &[]).0)
    }

    /// Like [`Transducer::lookup`], but also report a break-localization
    /// frontier: the byte offset of the longest input prefix the transducer
    /// accepts as a COMPLETE analysis (a final state reached mid-input).
    /// 0 means no prefix stands alone. For a rejected word a nonzero frontier
    /// marks a "valid word + broken tail" split, which lets a speller
    /// underline the tail instead of the whole word. ("Longest prefix with
    /// live states" was tried first and is useless for polysynthetic
    /// languages: nearly every prefix has live continuations, so it always
    /// reaches the end of the word.) A character the transducer cannot
    /// tokenise leaves the word without analyses, but the frontier still
    /// reports the longest complete prefix before it.
    ///
    /// `banned_outputs` prunes every path that would emit one of the given
    /// output symbols. Ban the error-tolerant tags of descriptive analyzers
    /// (`+Err/Orth`, `+Err/Sub`) so that a prefix only accepted as a known
    /// misspelling does not count as valid. Empty slice = no pruning.
    pub fn lookup_with_frontier(
        &self,
        input: &str,
        banned_outputs: &[u16],
    ) -> Result<(Vec<Analysis>, usize)> {
        Ok(self.walk(input, banned_outputs))
    }

    /// Symbol numbers whose name satisfies `pred` (e.g. tags like `+Err/Orth`),
    /// for use as `banned_outputs` in [`Transducer::lookup_with_frontier`].
    pub fn symbols_where(&self, mut pred: impl FnMut(&str) -> bool) -> Vec<u16> {
        self.alphabet
            .symbols
            .iter()
            .enumerate()
            .filter(|(_, s)| pred(s))
            .map(|(i, _)| i as u16)
            .collect()
    }

    /// Whether `node` lies on a cycle of input-free transitions.
    fn on_cycle(&self, node: u32) -> bool {
        self.cycle_nodes.binary_search(&node).is_ok()
    }

    fn walk(&self, input: &str, banned_outputs: &[u16]) -> (Vec<Analysis>, usize) {
        let (tokens, complete) = self.tokenize(input);
        let (mut results, max_final_pos) = if self.cycle_nodes.is_empty() {
            Lookup::<false>::run(self, &tokens, banned_outputs)
        } else {
            Lookup::<true>::run(self, &tokens, banned_outputs)
        };
        if !complete {
            // Only a prefix was walked: its analyses are not the word's, but its frontier is.
            results.clear();
        }
        if self.header.weighted {
            // Best first, as the reference prints; the stable sort keeps traversal order for ties.
            results.sort_by(|a, b| a.weight.total_cmp(&b.weight));
        }
        // Token index -> byte offset: sum the surface text of consumed tokens.
        let frontier = tokens[..max_final_pos.min(tokens.len())]
            .iter()
            .map(|tok| match &tok.orig {
                Some(text) => text.len(),
                None => self.alphabet.symbols[tok.sym as usize].len(),
            })
            .sum();
        (results, frontier)
    }

    /// Split `input` into transducer symbols. Stops at a character that matches
    /// no input symbol when the alphabet has no `@_UNKNOWN_SYMBOL_@` or
    /// `@_IDENTITY_SYMBOL_@` to stand in for it; the flag is then `false` (the
    /// word is unanalysable) and the tokens cover the part before it.
    fn tokenize(&self, input: &str) -> (Vec<Token>, bool) {
        // `tokenizer_order` holds the matchable input symbols, longest string
        // first, precomputed at load (see `from_bytes`).
        let mut tokens = Vec::new();
        let mut rest = input;
        'outer: while !rest.is_empty() {
            for &sym in &self.tokenizer_order {
                let s = self.alphabet.symbols[sym as usize].as_str();
                if rest.starts_with(s) {
                    tokens.push(Token { sym, orig: None });
                    rest = &rest[s.len()..];
                    continue 'outer;
                }
            }
            // No literal matched: consume one character as unknown/identity.
            let Some(sym) = self.alphabet.unknown.or(self.alphabet.identity) else {
                return (tokens, false);
            };
            let ch = rest.chars().next().unwrap();
            tokens.push(Token { sym, orig: Some(ch.to_string()) });
            rest = &rest[ch.len_utf8()..];
        }
        (tokens, true)
    }
}

/// The states on a cycle of epsilon and flag transitions, read the way `Lookup`
/// walks them, as sorted node addresses. A real analyzer can have a few (the
/// Giella Greenlandic one loops on `0:#` in its URL lexicon); most states are on
/// none. The header's `cyclic` flags are not trusted: real Giella files leave
/// them unset.
fn input_free_cycle_nodes(
    index: &[IndexEntry],
    trans: &[TransitionEntry],
    alphabet: &Alphabet,
) -> Vec<u32> {
    // Nodes get dense ids: index-table states first, then transition-table states.
    let id = |node: u32| -> Option<usize> {
        if node >= TARGET_TABLE_START {
            let t = (node - TARGET_TABLE_START) as usize;
            (t < trans.len()).then_some(index.len() + t)
        } else {
            let i = node as usize;
            (i < index.len()).then_some(i)
        }
    };
    let node_at = |k: usize| -> u32 {
        if k < index.len() {
            k as u32
        } else {
            TARGET_TABLE_START + (k - index.len()) as u32
        }
    };
    // Where a node's input-free transitions start; `usize::MAX` when it has none.
    let first = |node: u32| -> usize {
        if node >= TARGET_TABLE_START {
            (node - TARGET_TABLE_START) as usize + 1
        } else {
            match index.get(node as usize + 1) {
                Some(e) if e.input == EPSILON && e.target >= TARGET_TABLE_START => {
                    (e.target - TARGET_TABLE_START) as usize
                }
                _ => usize::MAX,
            }
        }
    };
    let input_free = |j: usize| {
        trans.get(j).filter(|tr| tr.input == EPSILON || alphabet.flag(tr.input).is_some())
    };

    // Strongly connected components by Pearce's one-array form of Tarjan's
    // algorithm, iterative so that a long chain cannot overflow the stack.
    // `rindex` is 0 for an unseen node, its visit number while open, and its
    // component number (counting down from `n - 1`) once done.
    let n = index.len() + trans.len();
    let mut rindex = alloc::vec![0u32; n];
    let mut visit = 1u32;
    let mut component = (n as u32).saturating_sub(1);
    let mut waiting: Vec<usize> = Vec::new(); // finished, but not yet in a component
    let mut calls: Vec<(usize, usize, bool, bool)> = Vec::new(); // (id, next transition, root, self-loop)
    let mut cyclic = Vec::new();
    for s in 0..n {
        if rindex[s] != 0 || input_free(first(node_at(s))).is_none() {
            continue;
        }
        rindex[s] = visit;
        visit += 1;
        calls.push((s, first(node_at(s)), true, false));
        while let Some(&(v, j, root, self_loop)) = calls.last() {
            let top = calls.len() - 1;
            if let Some(tr) = input_free(j) {
                calls[top].1 += 1;
                let Some(w) = id(tr.target) else { continue };
                if w == v {
                    calls[top].3 = true;
                }
                if rindex[w] == 0 {
                    rindex[w] = visit;
                    visit += 1;
                    calls.push((w, first(tr.target), true, false));
                } else if rindex[w] < rindex[v] {
                    rindex[v] = rindex[w];
                    calls[top].2 = false;
                }
                continue;
            }
            calls.pop();
            if root {
                // `v` closes a component: it and the waiting nodes visited after it.
                let before = cyclic.len();
                cyclic.push(node_at(v));
                visit -= 1;
                while let Some(&w) = waiting.last() {
                    if rindex[v] > rindex[w] {
                        break;
                    }
                    waiting.pop();
                    rindex[w] = component;
                    visit -= 1;
                    cyclic.push(node_at(w));
                }
                rindex[v] = component;
                component = component.saturating_sub(1);
                if cyclic.len() - before == 1 && !self_loop {
                    cyclic.truncate(before);
                }
            } else {
                waiting.push(v);
            }
            if let Some(&(u, ..)) = calls.last() {
                if rindex[v] < rindex[u] {
                    rindex[u] = rindex[v];
                    let parent = calls.len() - 1;
                    calls[parent].2 = false;
                }
            }
        }
    }
    cyclic.sort_unstable();
    cyclic
}

/// One tokenised input symbol, plus the original text for identity/unknown
/// symbols so it can be copied through to the output.
#[derive(Clone)]
struct Token {
    sym: u16,
    orig: Option<String>,
}

/// One output symbol on the current path, with the original text carried along
/// when the symbol is identity/unknown.
#[derive(Clone)]
struct OutSym {
    sym: u16,
    orig: Option<String>,
}

/// The flag-diacritic feature state along the *current* path: each set feature
/// maps to a value and a sign (`@N...@` records a *negative* setting).
///
/// The traversal keeps one `FlagState` and edits it in place as it descends,
/// undoing each edit on the way back out (exactly like the `output` stack), so a
/// flag transition costs no map clone. The keys and values are borrowed `&str`
/// into the transducer's own flag operations (which outlive the lookup), so the
/// flag path allocates nothing at all. (A `BTreeMap`, not a `HashMap`, so the
/// crate stays `no_std` + `alloc` with no hashing dependency; the map is tiny.)
#[derive(Default)]
struct FlagState<'a> {
    features: BTreeMap<&'a str, (&'a str, bool)>,
}

/// How to reverse one applied flag operation when the path backtracks.
#[derive(Clone, Copy)]
enum FlagUndo<'a> {
    /// A gating op (`@R@` / `@D@`, an already-satisfied `@U@`, or a valueless
    /// set): nothing changed.
    Nothing,
    /// `feature` was set or cleared; restore its previous binding, or remove it
    /// again if it had none.
    Restore(&'a str, Option<(&'a str, bool)>),
}

impl<'a> FlagState<'a> {
    /// Apply `op` in place. Returns the undo token if the operation is permitted
    /// on this path, or `None` if it blocks (the path is then pruned).
    fn apply(&mut self, op: &'a FlagDiacriticOperation) -> Option<FlagUndo<'a>> {
        let feat = op.feature.as_str();
        let val = op.value.as_deref();
        match op.op {
            // Positive/negative set: always succeed, record the value.
            FlagOp::P | FlagOp::N => {
                let Some(v) = val else { return Some(FlagUndo::Nothing) };
                let prev = self.features.insert(feat, (v, op.op == FlagOp::P));
                Some(FlagUndo::Restore(feat, prev))
            }
            // Clear: always succeed.
            FlagOp::C => {
                let prev = self.features.remove(feat);
                Some(FlagUndo::Restore(feat, prev))
            }
            // Require: feature must be set (to `v`, positively, if given).
            FlagOp::R => match (self.features.get(feat).copied(), val) {
                (Some((cv, true)), Some(v)) if cv == v => Some(FlagUndo::Nothing),
                (Some(_), None) => Some(FlagUndo::Nothing),
                _ => None,
            },
            // Disallow: feature must not be set (to `v`, if given).
            FlagOp::D => match (self.features.get(feat).copied(), val) {
                (None, _) => Some(FlagUndo::Nothing),
                (Some((cv, true)), Some(v)) if cv == v => None,
                (Some(_), Some(_)) => Some(FlagUndo::Nothing),
                (Some(_), None) => None,
            },
            // Unify: succeed if unset or already compatibly set, then set
            // positively to `v`. The read decides; the mutation happens after.
            FlagOp::U => {
                let v = val?;
                match self.features.get(feat).copied() {
                    Some((cv, true)) if cv == v => return Some(FlagUndo::Nothing),
                    Some((cv, false)) if cv != v => {}
                    None => {}
                    _ => return None,
                }
                let prev = self.features.insert(feat, (v, true));
                Some(FlagUndo::Restore(feat, prev))
            }
        }
    }

    /// Reverse the edit recorded by [`FlagState::apply`].
    fn undo(&mut self, undo: FlagUndo<'a>) {
        match undo {
            FlagUndo::Nothing => {}
            FlagUndo::Restore(feature, Some(prev)) => {
                self.features.insert(feature, prev);
            }
            FlagUndo::Restore(feature, None) => {
                self.features.remove(feature);
            }
        }
    }
}

/// Depth-first traversal state for one `lookup` call. `CYCLES` says whether the
/// transducer has input-free cycles to watch for; without them the checks
/// compile away.
struct Lookup<'a, const CYCLES: bool> {
    t: &'a Transducer,
    input: &'a [Token],
    /// Output symbols accumulated on the current path (a stack).
    output: Vec<OutSym>,
    /// Flag-diacritic state on the current path, edited in place and undone on
    /// backtrack.
    flags: FlagState<'a>,
    results: Vec<Analysis>,
    /// Deepest input position at which some path stood in a final state
    /// (i.e. the longest prefix accepted as a complete analysis).
    max_final_pos: usize,
    /// Output symbols that prune a path (error-tolerant sublexica etc.).
    banned_outputs: &'a [u16],
    /// The nodes on the current path, for spotting input-free cycles.
    path: Vec<Visit>,
    /// The prior value of each flag edit in effect on the current path, oldest
    /// first: `(feature, binding before the edit)`.
    flag_log: Vec<(&'a str, Option<(&'a str, bool)>)>,
}

/// One node on the current path.
struct Visit {
    node: u32,
    pos: usize,
    /// Length of `Lookup::flag_log` when the node was entered.
    flag_mark: usize,
}

impl<'a, const CYCLES: bool> Lookup<'a, CYCLES> {
    /// Walk `input` from the start state: the analyses and `max_final_pos`.
    fn run(
        t: &'a Transducer,
        input: &'a [Token],
        banned_outputs: &'a [u16],
    ) -> (Vec<Analysis>, usize) {
        let mut walk = Lookup::<CYCLES> {
            t,
            input,
            output: Vec::new(),
            flags: FlagState::default(),
            results: Vec::new(),
            max_final_pos: 0,
            banned_outputs,
            path: Vec::new(),
            flag_log: Vec::new(),
        };
        walk.step(0, 0, 0.0);
        (walk.results, walk.max_final_pos)
    }

    fn on_cycle(&self, node: u32) -> bool {
        CYCLES && self.t.on_cycle(node)
    }

    /// Visit the state addressed by `node` with the input cursor at `pos`,
    /// unless the current path already stood there in the same flag state.
    fn step(&mut self, node: u32, pos: usize, weight: f32) {
        if !self.on_cycle(node) {
            return self.visit(node, pos, weight);
        }
        if self.revisits(node, pos) {
            return;
        }
        self.path.push(Visit { node, pos, flag_mark: self.flag_log.len() });
        self.visit(node, pos, weight);
        self.path.pop();
    }

    /// Whether the current path already stood at `node`, at this input
    /// position, in the flag state it has now. Going on could only repeat an
    /// input-free cycle (each lap adding its output again, without end), so the
    /// walk stops there. Only states on such a cycle can repeat; `step` checks
    /// no others.
    fn revisits(&self, node: u32, pos: usize) -> bool {
        self.path
            .iter()
            .rev()
            .take_while(|v| v.pos == pos)
            .any(|v| v.node == node && self.flags_unchanged_since(v.flag_mark))
    }

    /// Whether the flag state equals the one before the edits from `mark` on:
    /// every feature edited since holds the value it had before its first edit.
    fn flags_unchanged_since(&self, mark: usize) -> bool {
        let edits = &self.flag_log[mark..];
        edits.iter().enumerate().all(|(i, &(feature, before))| {
            edits[..i].iter().any(|&(f, _)| f == feature)
                || self.flags.features.get(feature).copied() == before
        })
    }

    fn visit(&mut self, node: u32, pos: usize, weight: f32) {
        if pos > self.max_final_pos && self.is_final(node) {
            self.max_final_pos = pos;
        }
        if node >= TARGET_TABLE_START {
            let t = (node - TARGET_TABLE_START) as usize;
            // Epsilon/flag transitions of this state begin right after its
            // finality marker at `t`.
            self.epsilon_transitions(t + 1, pos, weight);
            if pos == self.input.len() {
                if let Some(tr) = self.t.transition_table.get(t) {
                    if tr.input == NO_SYMBOL && tr.output == NO_SYMBOL && tr.target == 1 {
                        self.emit(weight + tr.weight);
                    }
                }
                return;
            }
            let tok = self.input[pos].clone();
            self.transitions(t + 1, &tok, pos, weight);
        } else {
            let i = node as usize;
            // The epsilon slot is the first entry of the index state (symbol 0).
            if let Some(e) = self.t.index_table.get(i + 1) {
                if e.input == EPSILON && e.target >= TARGET_TABLE_START {
                    let start = (e.target - TARGET_TABLE_START) as usize;
                    self.epsilon_transitions(start, pos, weight);
                }
            }
            if pos == self.input.len() {
                if let Some(e) = self.t.index_table.get(i) {
                    if e.input == NO_SYMBOL && e.target != NO_TARGET {
                        let fw = if self.t.header.weighted {
                            f32::from_bits(e.target)
                        } else {
                            0.0
                        };
                        self.emit(weight + fw);
                    }
                }
                return;
            }
            let tok = self.input[pos].clone();
            self.find_index(i + 1, &tok, pos, weight);
        }
    }

    /// Follow the epsilon and flag-diacritic transitions of a transition-table
    /// state, starting at `start`. These consume no input.
    fn epsilon_transitions(&mut self, start: usize, pos: usize, weight: f32) {
        let mut j = start;
        while let Some(tr) = self.t.transition_table.get(j) {
            let (input, output, target, w) = (tr.input, tr.output, tr.target, tr.weight);
            if input == NO_SYMBOL {
                break; // start of the next state / end of this block
            }
            if input == EPSILON {
                if self.banned_outputs.contains(&output) {
                    j += 1;
                    continue;
                }
                self.output.push(self.out_sym(output, None));
                self.step(target, pos, weight + w);
                self.output.pop();
            } else if let Some(op) = self.t.alphabet.flag(input) {
                // Flag symbols are erased; record nothing on the output. Edit the
                // flag state in place and undo it when this branch returns.
                if let Some(undo) = self.flags.apply(op) {
                    // Between two visits of a cycle state every edit lands on a cycle state.
                    let logged = match undo {
                        FlagUndo::Restore(feature, before) if self.on_cycle(target) => {
                            self.flag_log.push((feature, before));
                            true
                        }
                        _ => false,
                    };
                    self.step(target, pos, weight + w);
                    if logged {
                        self.flag_log.pop();
                    }
                    self.flags.undo(undo);
                }
            } else {
                break; // reached the ordinary-symbol transitions
            }
            j += 1;
        }
    }

    /// Take every transition out of a transition-table state (from `start`) that
    /// consumes the input symbol `tok`.
    fn transitions(&mut self, start: usize, tok: &Token, pos: usize, weight: f32) {
        let mut j = start;
        while let Some(tr) = self.t.transition_table.get(j) {
            if tr.input == NO_SYMBOL {
                break;
            }
            if tr.input == tok.sym {
                let (output, target, w) = (tr.output, tr.target, tr.weight);
                if self.banned_outputs.contains(&output) {
                    j += 1;
                    continue;
                }
                self.output.push(self.out_sym(output, tok.orig.clone()));
                self.step(target, pos + 1, weight + w);
                self.output.pop();
            }
            j += 1;
        }
    }

    /// Take the indexed transition for symbol `tok` out of an index-table state
    /// whose symbol slots begin at `base` (= state index + 1).
    fn find_index(&mut self, base: usize, tok: &Token, pos: usize, weight: f32) {
        let slot = base + tok.sym as usize;
        if let Some(e) = self.t.index_table.get(slot) {
            if e.input == tok.sym && e.target >= TARGET_TABLE_START {
                let start = (e.target - TARGET_TABLE_START) as usize;
                self.transitions(start, tok, pos, weight);
            }
        }
    }

    /// Is `node` a final state? (Finality in this format is unconditional:
    /// flag state gates transitions, not acceptance.)
    fn is_final(&self, node: u32) -> bool {
        if node >= TARGET_TABLE_START {
            let t = (node - TARGET_TABLE_START) as usize;
            matches!(self.t.transition_table.get(t),
                Some(tr) if tr.input == NO_SYMBOL && tr.output == NO_SYMBOL && tr.target == 1)
        } else {
            matches!(self.t.index_table.get(node as usize),
                Some(e) if e.input == NO_SYMBOL && e.target != NO_TARGET)
        }
    }

    /// Build an output symbol, carrying the original text for identity/unknown.
    fn out_sym(&self, sym: u16, orig: Option<String>) -> OutSym {
        let orig = if Some(sym) == self.t.alphabet.identity || Some(sym) == self.t.alphabet.unknown {
            orig
        } else {
            None
        };
        OutSym { sym, orig }
    }

    /// Record the current output path as one analysis. Epsilon and flag symbols
    /// are dropped; identity/unknown symbols print their original text.
    fn emit(&mut self, weight: f32) {
        let mut output = String::new();
        for o in &self.output {
            if self.t.alphabet.is_epsilon_like(o.sym) {
                continue;
            }
            match &o.orig {
                Some(text) => output.push_str(text),
                None => output.push_str(&self.t.alphabet.symbols[o.sym as usize]),
            }
        }
        self.results.push(Analysis { output, weight });
    }
}
