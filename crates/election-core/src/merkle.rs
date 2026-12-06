//! Merkle root over a session's committed ballots.
//!
//! `docs/implementation-tasks.md` M7 decision 5. The root commits to every
//! ballot's inclusion hash **and** sealed payload, so an edited, removed or
//! added ballot changes it, even when the file triggers were bypassed outside
//! the app. It is computed once after the final batch and recorded in the
//! hash-chained audit log; reconciliation check R3 recomputes it.
//!
//! Rules (the evidence format documents the same text):
//!
//! - Leaf: `SHA-256("evote/leaf/v1" || inclusion_hash || sealed_payload)`.
//! - Leaves are ordered by `inclusion_hash`, ascending, byte-wise.
//! - Node: `SHA-256("evote/node/v1" || left || right)`.
//! - Levels pair neighbours from the left; an odd last node is promoted to the
//!   next level unchanged.
//! - An empty session has the root [`empty_root`].
//!
//! Leaf and node tags differ, so an inner node can never pass as a leaf.
//! Nothing here reads a choice or a voter; it is pure hashing.

use sha2::{Digest, Sha256};

use crate::audit::hex_lower;

/// A 32-byte SHA-256 digest.
pub type Hash = [u8; 32];

const LEAF_DOMAIN: &[u8] = b"evote/leaf/v1";
const NODE_DOMAIN: &[u8] = b"evote/node/v1";
const EMPTY_DOMAIN: &[u8] = b"evote/merkle-empty/v1";

/// The root of a tree with no ballots.
#[must_use]
pub fn empty_root() -> Hash {
    Sha256::digest(EMPTY_DOMAIN).into()
}

/// Leaf hash of one ballot.
#[must_use]
pub fn leaf_hash(inclusion_hash: &Hash, sealed_payload: &[u8]) -> Hash {
    let mut hasher = Sha256::new();
    hasher.update(LEAF_DOMAIN);
    hasher.update(inclusion_hash);
    hasher.update(sealed_payload);
    hasher.finalize().into()
}

fn node_hash(left: &Hash, right: &Hash) -> Hash {
    let mut hasher = Sha256::new();
    hasher.update(NODE_DOMAIN);
    hasher.update(left);
    hasher.update(right);
    hasher.finalize().into()
}

/// Leaf hashes for `ballots`, ordered by inclusion hash. The input order does
/// not matter. Inclusion hashes are unique in a session (`ballots.db` has a
/// `UNIQUE` constraint); a repeated one is kept and hashed like any other, so
/// a duplicate cannot hide.
#[must_use]
pub fn sorted_leaves<'a>(ballots: impl IntoIterator<Item = (&'a Hash, &'a [u8])>) -> Vec<Hash> {
    let mut items: Vec<(&Hash, &[u8])> = ballots.into_iter().collect();
    items.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));
    items
        .into_iter()
        .map(|(inclusion, payload)| leaf_hash(inclusion, payload))
        .collect()
}

/// Root over leaves that are already in order.
#[must_use]
pub fn root_of_leaves(leaves: &[Hash]) -> Hash {
    if leaves.is_empty() {
        return empty_root();
    }
    let mut level: Vec<Hash> = leaves.to_vec();
    while level.len() > 1 {
        level = next_level(&level);
    }
    level[0]
}

/// Root over ballots given as `(inclusion_hash, sealed_payload)` in any order.
#[must_use]
pub fn root_of_ballots<'a>(ballots: impl IntoIterator<Item = (&'a Hash, &'a [u8])>) -> Hash {
    root_of_leaves(&sorted_leaves(ballots))
}

fn next_level(level: &[Hash]) -> Vec<Hash> {
    level
        .chunks(2)
        .map(|pair| match pair {
            [left, right] => node_hash(left, right),
            [odd] => *odd,
            _ => unreachable!("chunks(2) yields one or two items"),
        })
        .collect()
}

/// One step of an inclusion proof.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProofStep {
    /// The neighbour to combine with.
    pub sibling: Hash,
    /// True when the neighbour is the left input of the node hash.
    pub sibling_on_left: bool,
}

/// Inclusion proof for the leaf at `index`, or `None` when out of range.
#[must_use]
pub fn proof(leaves: &[Hash], index: usize) -> Option<Vec<ProofStep>> {
    if index >= leaves.len() {
        return None;
    }
    let mut steps = Vec::new();
    let mut level: Vec<Hash> = leaves.to_vec();
    let mut position = index;
    while level.len() > 1 {
        let sibling_index = position ^ 1;
        if let Some(sibling) = level.get(sibling_index) {
            steps.push(ProofStep {
                sibling: *sibling,
                sibling_on_left: sibling_index < position,
            });
        }
        // An odd last node has no sibling and is promoted: no step.
        level = next_level(&level);
        position /= 2;
    }
    Some(steps)
}

/// Checks that `leaf` with `steps` leads to `root`.
#[must_use]
pub fn verify_proof(leaf: &Hash, steps: &[ProofStep], root: &Hash) -> bool {
    let mut current = *leaf;
    for step in steps {
        current = if step.sibling_on_left {
            node_hash(&step.sibling, &current)
        } else {
            node_hash(&current, &step.sibling)
        };
    }
    &current == root
}

/// Lowercase hex of a hash, as stored in audit details and evidence.
#[must_use]
pub fn to_hex(hash: &Hash) -> String {
    hex_lower(hash)
}

/// Parses 64 hex characters (either case) into a hash.
#[must_use]
pub fn from_hex(raw: &str) -> Option<Hash> {
    let raw = raw.as_bytes();
    if raw.len() != 64 {
        return None;
    }
    let mut out = [0_u8; 32];
    for (slot, pair) in out.iter_mut().zip(raw.chunks_exact(2)) {
        let high = nibble(pair[0])?;
        let low = nibble(pair[1])?;
        *slot = (high << 4) | low;
    }
    Some(out)
}

fn nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use proptest::prelude::*;

    use super::*;

    fn hash_of(n: u8) -> Hash {
        Sha256::digest([n]).into()
    }

    fn ballots_of(map: &BTreeMap<Hash, Vec<u8>>) -> Vec<(&Hash, &[u8])> {
        map.iter().map(|(h, p)| (h, p.as_slice())).collect()
    }

    #[test]
    fn empty_tree_has_the_defined_root() {
        assert_eq!(root_of_leaves(&[]), empty_root());
        assert_eq!(root_of_ballots(std::iter::empty()), empty_root());
    }

    #[test]
    fn one_leaf_is_its_own_root() {
        let leaf = leaf_hash(&hash_of(1), b"payload");
        assert_eq!(root_of_leaves(&[leaf]), leaf);
        assert_eq!(proof(&[leaf], 0), Some(Vec::new()));
        assert!(verify_proof(&leaf, &[], &leaf));
    }

    #[test]
    fn two_leaves_use_the_node_tag() {
        let a = leaf_hash(&hash_of(1), b"a");
        let b = leaf_hash(&hash_of(2), b"b");
        assert_eq!(root_of_leaves(&[a, b]), node_hash(&a, &b));
        assert_ne!(node_hash(&a, &b), node_hash(&b, &a));
    }

    #[test]
    fn odd_node_is_promoted_not_duplicated() {
        let a = leaf_hash(&hash_of(1), b"a");
        let b = leaf_hash(&hash_of(2), b"b");
        let c = leaf_hash(&hash_of(3), b"c");
        let expected = node_hash(&node_hash(&a, &b), &c);
        assert_eq!(root_of_leaves(&[a, b, c]), expected);
        // Repeating the last leaf is a different tree.
        assert_ne!(root_of_leaves(&[a, b, c]), root_of_leaves(&[a, b, c, c]));
    }

    #[test]
    fn leaf_covers_the_payload_and_the_inclusion_hash() {
        let base = leaf_hash(&hash_of(1), b"payload");
        assert_ne!(base, leaf_hash(&hash_of(1), b"payloae"));
        assert_ne!(base, leaf_hash(&hash_of(2), b"payload"));
    }

    #[test]
    fn leaf_and_node_domains_are_separate() {
        let a = hash_of(1);
        let b = hash_of(2);
        // A leaf over the same bytes as a node's inputs does not equal the node.
        assert_ne!(leaf_hash(&a, &b), node_hash(&a, &b));
    }

    #[test]
    fn input_order_does_not_matter() {
        let h1 = hash_of(1);
        let h2 = hash_of(2);
        let h3 = hash_of(3);
        let forward = root_of_ballots([(&h1, &b"a"[..]), (&h2, &b"b"[..]), (&h3, &b"c"[..])]);
        let shuffled = root_of_ballots([(&h3, &b"c"[..]), (&h1, &b"a"[..]), (&h2, &b"b"[..])]);
        assert_eq!(forward, shuffled);
    }

    #[test]
    fn hex_round_trip_and_rejections() {
        let hash = hash_of(7);
        let text = to_hex(&hash);
        assert_eq!(text.len(), 64);
        assert_eq!(from_hex(&text), Some(hash));
        assert_eq!(from_hex(&text.to_uppercase()), Some(hash));
        assert_eq!(from_hex(&text[..63]), None);
        assert_eq!(from_hex(&format!("{}g", &text[..63])), None);
        assert_eq!(from_hex(""), None);
    }

    #[test]
    fn proof_out_of_range_is_none() {
        let leaves = [leaf_hash(&hash_of(1), b"a")];
        assert_eq!(proof(&leaves, 1), None);
        assert_eq!(proof(&[], 0), None);
    }

    proptest! {
        #[test]
        fn every_proof_verifies_and_a_wrong_leaf_does_not(
            map in prop::collection::btree_map(
                any::<[u8; 32]>(),
                prop::collection::vec(any::<u8>(), 0..8),
                1..40,
            ),
        ) {
            let leaves = sorted_leaves(ballots_of(&map));
            let root = root_of_leaves(&leaves);
            for (index, leaf) in leaves.iter().enumerate() {
                let steps = proof(&leaves, index).expect("index in range");
                prop_assert!(verify_proof(leaf, &steps, &root));
                let wrong = leaf_hash(&hash_of(250), b"not a ballot");
                prop_assert!(!verify_proof(&wrong, &steps, &root));
            }
        }

        #[test]
        fn changing_a_payload_changes_the_root(
            map in prop::collection::btree_map(
                any::<[u8; 32]>(),
                prop::collection::vec(any::<u8>(), 1..8),
                1..30,
            ),
            pick in any::<prop::sample::Index>(),
        ) {
            let before = root_of_ballots(ballots_of(&map));
            let mut edited = map.clone();
            let key = *edited.keys().nth(pick.index(edited.len())).expect("non-empty");
            let payload = edited.get_mut(&key).expect("key exists");
            payload[0] ^= 0x01;
            prop_assert_ne!(before, root_of_ballots(ballots_of(&edited)));
        }

        #[test]
        fn removing_a_ballot_changes_the_root(
            map in prop::collection::btree_map(
                any::<[u8; 32]>(),
                prop::collection::vec(any::<u8>(), 0..8),
                1..30,
            ),
            pick in any::<prop::sample::Index>(),
        ) {
            let before = root_of_ballots(ballots_of(&map));
            let mut smaller = map.clone();
            let key = *smaller.keys().nth(pick.index(smaller.len())).expect("non-empty");
            smaller.remove(&key);
            prop_assert_ne!(before, root_of_ballots(ballots_of(&smaller)));
        }

        #[test]
        fn adding_a_ballot_changes_the_root(
            map in prop::collection::btree_map(
                any::<[u8; 32]>(),
                prop::collection::vec(any::<u8>(), 0..8),
                0..30,
            ),
            extra_hash in any::<[u8; 32]>(),
            extra_payload in prop::collection::vec(any::<u8>(), 0..8),
        ) {
            prop_assume!(!map.contains_key(&extra_hash));
            let before = root_of_ballots(ballots_of(&map));
            let mut bigger = map.clone();
            bigger.insert(extra_hash, extra_payload);
            prop_assert_ne!(before, root_of_ballots(ballots_of(&bigger)));
        }

        #[test]
        fn hex_round_trips(bytes in any::<[u8; 32]>()) {
            prop_assert_eq!(from_hex(&to_hex(&bytes)), Some(bytes));
        }
    }
}
