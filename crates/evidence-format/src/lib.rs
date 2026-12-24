//! Evidence package types, shared with the optional verifier.
//!
//! `docs/software-plan.md` section 8 and `docs/implementation-tasks.md` M7
//! decisions 5, 11 and 17, as changed by `docs/react-migration-plan.md`:
//! nothing is signed. This crate is data only: it holds the types, the
//! canonical encoding and a shape check. It does no hashing, and it depends on
//! no other workspace crate, so the verifier can depend on it alone and
//! recompute everything independently.
//!
//! # Encoding
//!
//! JSON from `serde_json`. Struct fields serialize in the order declared here,
//! maps are `BTreeMap` (sorted keys), there are no floats, and every hash,
//! key and payload is lowercase hex. The output is therefore byte-identical
//! for equal values. **Changing a field, its order or its type is a format
//! change and needs a new [`FORMAT_VERSION`].**
//!
//! # Merkle rule (the verifier recomputes `merkle_root` with this)
//!
//! - Leaf: `SHA-256("evote/leaf/v1" || inclusion_hash || sealed_payload)`, the
//!   two fields as raw bytes (not hex).
//! - Leaves ordered by `inclusion_hash`, ascending, byte-wise.
//! - Node: `SHA-256("evote/node/v1" || left || right)`.
//! - Levels pair neighbours from the left; an odd last node is promoted
//!   unchanged. No ballots: `SHA-256("evote/merkle-empty/v1")`.
//!
//! # What is never here
//!
//! No field maps a ballot to a choice. Counts are per nominee only. A receipt
//! code plus a per-ballot choice would let a voter prove how they voted, which
//! the receipt design forbids.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The one format version this crate writes and reads. Version 2 is the
/// unsigned package.
pub const FORMAT_VERSION: u32 = 2;

/// Hex length of a SHA-256 digest.
pub const HASH_HEX_LEN: usize = 64;
/// Hex length of a sealed payload (304 bytes).
pub const SEALED_HEX_LEN: usize = 608;

/// One candidate or nominee on the ballot of a stage.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub nominee_id: u64,
    pub display_name: String,
}

/// The four counts reconciliation compares.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Counts {
    pub participation: u64,
    pub ballots: u64,
    /// Spooled records not yet in `ballots.db` at close. Zero for a session
    /// that passed R2.
    pub spool: u64,
    /// Receipts issued. Equals `participation` by construction (M6.4).
    pub receipts: u64,
}

/// The anonymous tally of one session.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TallyRecord {
    /// Votes per nominee id. A nominee with no votes appears with 0.
    pub votes: BTreeMap<u64, u64>,
    pub abstain: u64,
    pub invalid: u64,
    /// Invalid ballots by reason name. Carries no ballot id.
    pub invalid_reasons: BTreeMap<String, u64>,
}

/// One committed ballot as stored: the pair the Merkle leaf covers.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SealedBallot {
    pub inclusion_hash: String,
    pub sealed_payload: String,
}

/// One audit log row.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub at: String,
    pub actor: String,
    pub action: String,
    pub detail: String,
    pub prev_hash: String,
    pub hash: String,
}

/// A run of consecutive audit entries and the hash it leads to.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AuditSlice {
    /// The `prev_hash` of the first entry.
    pub first_prev_hash: String,
    pub entries: Vec<AuditEntry>,
    /// The hash of the last entry in the slice.
    pub head_hash: String,
}

/// The evidence package of one tallied session.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Evidence {
    pub format_version: u32,
    pub election_id: u64,
    pub election_name: String,
    pub position_id: u64,
    pub position_title: String,
    pub position_session_id: u64,
    /// 1 or 2.
    pub stage: u8,
    pub roll_hash: String,
    /// `R`, fixed when the election opened.
    pub registered_count: u64,
    /// Stage 1: the position's nominees. Stage 2: the approved list.
    pub candidates: Vec<Candidate>,
    pub counts: Counts,
    pub tally: TallyRecord,
    pub merkle_root: String,
    /// Sorted by `inclusion_hash`, ascending.
    pub ballots: Vec<SealedBallot>,
    pub audit: AuditSlice,
    pub binary_hash: String,
    /// SHA-256 of the session's ballot public key.
    pub election_key_fingerprint: String,
}

/// A nominee removed at top-3 review.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Disqualification {
    pub nominee_id: u64,
    pub reason: String,
}

/// What the operator approved at top-3 review.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Approval {
    pub format_version: u32,
    pub position_id: u64,
    /// The stage 1 session whose tally the review used.
    pub position_session_id: u64,
    /// The frozen list that advances to stage 2.
    pub approved: Vec<Candidate>,
    pub disqualifications: Vec<Disqualification>,
    /// Reason for the third-place tie decision, when there was one.
    pub tie_break_reason: Option<String>,
}

/// What the operator decided when stage 2 ended in a tie for first place.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TieDecision {
    pub format_version: u32,
    pub position_id: u64,
    /// The stage 2 session whose tally was tied.
    pub position_session_id: u64,
    /// The candidates tied for first place.
    pub tied: Vec<Candidate>,
    /// The candidate the operator chose.
    pub winner: Candidate,
    /// The typed reason for the choice.
    pub reason: String,
}

/// Why a package failed the shape check.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ShapeError {
    UnsupportedVersion(u32),
    BadStage(u8),
    /// A field that must be a hash or key fingerprint is not lowercase hex
    /// of the right length. Names the field.
    BadHex(&'static str),
    /// Ballots are not strictly ascending by inclusion hash, or one repeats.
    BallotsNotSorted,
    /// The ballot list length differs from `counts.ballots`.
    BallotCountMismatch,
    /// `votes`, `abstain` and `invalid` do not add up to `counts.ballots`.
    TallyDoesNotAddUp,
    /// A vote is recorded for a nominee that is not a candidate.
    UnknownCandidate(u64),
    /// The slice is empty or its head hash is not the last entry's hash.
    BadAuditSlice,
}

impl std::fmt::Display for ShapeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedVersion(v) => write!(f, "unsupported evidence format version {v}"),
            Self::BadStage(s) => write!(f, "stage {s} is not 1 or 2"),
            Self::BadHex(field) => write!(f, "field {field} is not valid lowercase hex"),
            Self::BallotsNotSorted => write!(f, "ballots are not strictly sorted by hash"),
            Self::BallotCountMismatch => write!(f, "ballot list does not match the ballot count"),
            Self::TallyDoesNotAddUp => write!(f, "tally does not add up to the ballot count"),
            Self::UnknownCandidate(id) => write!(f, "votes recorded for unknown nominee {id}"),
            Self::BadAuditSlice => write!(f, "audit slice is empty or its head does not match"),
        }
    }
}

impl std::error::Error for ShapeError {}

fn is_lower_hex(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl Evidence {
    /// Checks structure only: version, stage, hex lengths, ordering and that
    /// the counts agree with each other. It recomputes no hash; the verifier
    /// and the server do that.
    ///
    /// # Errors
    ///
    /// Returns the first problem found.
    pub fn check_shape(&self) -> Result<(), ShapeError> {
        if self.format_version != FORMAT_VERSION {
            return Err(ShapeError::UnsupportedVersion(self.format_version));
        }
        if !(1..=2).contains(&self.stage) {
            return Err(ShapeError::BadStage(self.stage));
        }
        for (name, value) in [
            ("roll_hash", &self.roll_hash),
            ("merkle_root", &self.merkle_root),
            ("binary_hash", &self.binary_hash),
            ("election_key_fingerprint", &self.election_key_fingerprint),
        ] {
            if !is_lower_hex(value, HASH_HEX_LEN) {
                return Err(ShapeError::BadHex(name));
            }
        }
        for ballot in &self.ballots {
            if !is_lower_hex(&ballot.inclusion_hash, HASH_HEX_LEN) {
                return Err(ShapeError::BadHex("ballots.inclusion_hash"));
            }
            if !is_lower_hex(&ballot.sealed_payload, SEALED_HEX_LEN) {
                return Err(ShapeError::BadHex("ballots.sealed_payload"));
            }
        }
        // Lowercase hex of equal length orders the same as the bytes.
        if self
            .ballots
            .windows(2)
            .any(|pair| pair[0].inclusion_hash >= pair[1].inclusion_hash)
        {
            return Err(ShapeError::BallotsNotSorted);
        }
        if self.ballots.len() as u64 != self.counts.ballots {
            return Err(ShapeError::BallotCountMismatch);
        }
        for nominee in self.tally.votes.keys() {
            if !self.candidates.iter().any(|c| c.nominee_id == *nominee) {
                return Err(ShapeError::UnknownCandidate(*nominee));
            }
        }
        let valid: u64 = self.tally.votes.values().sum();
        let reasons: u64 = self.tally.invalid_reasons.values().sum();
        if valid + self.tally.abstain + self.tally.invalid != self.counts.ballots
            || reasons != self.tally.invalid
        {
            return Err(ShapeError::TallyDoesNotAddUp);
        }
        match self.audit.entries.last() {
            Some(last) if last.hash == self.audit.head_hash => {}
            _ => return Err(ShapeError::BadAuditSlice),
        }
        for (name, value) in [
            ("audit.first_prev_hash", &self.audit.first_prev_hash),
            ("audit.head_hash", &self.audit.head_hash),
        ] {
            if !is_lower_hex(value, HASH_HEX_LEN) {
                return Err(ShapeError::BadHex(name));
            }
        }
        Ok(())
    }

    /// Canonical JSON of the whole package, for export.
    #[must_use]
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("evidence types always serialize")
    }

    /// Reads a package from JSON.
    ///
    /// # Errors
    ///
    /// Returns the parse error when the bytes are not a package.
    pub fn from_json(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn hex_of(byte: char, len: usize) -> String {
        std::iter::repeat_n(byte, len).collect()
    }

    fn ballot(first: char) -> SealedBallot {
        SealedBallot {
            inclusion_hash: hex_of(first, HASH_HEX_LEN),
            sealed_payload: hex_of('a', SEALED_HEX_LEN),
        }
    }

    fn sample() -> Evidence {
        let last_hash = hex_of('e', HASH_HEX_LEN);
        Evidence {
            format_version: FORMAT_VERSION,
            election_id: 1,
            election_name: "Invented Election".to_owned(),
            position_id: 4,
            position_title: "Youth President".to_owned(),
            position_session_id: 9,
            stage: 1,
            roll_hash: hex_of('1', HASH_HEX_LEN),
            registered_count: 10,
            candidates: vec![
                Candidate {
                    nominee_id: 7,
                    display_name: "Ana Invented".to_owned(),
                },
                Candidate {
                    nominee_id: 8,
                    display_name: "Ben Invented".to_owned(),
                },
            ],
            counts: Counts {
                participation: 4,
                ballots: 4,
                spool: 0,
                receipts: 4,
            },
            tally: TallyRecord {
                votes: BTreeMap::from([(7, 2), (8, 0)]),
                abstain: 1,
                invalid: 1,
                invalid_reasons: BTreeMap::from([("does_not_open".to_owned(), 1)]),
            },
            merkle_root: hex_of('2', HASH_HEX_LEN),
            ballots: vec![ballot('1'), ballot('2'), ballot('3'), ballot('4')],
            audit: AuditSlice {
                first_prev_hash: hex_of('0', HASH_HEX_LEN),
                entries: vec![AuditEntry {
                    id: 1,
                    at: "2026-12-06T08:00:00Z".to_owned(),
                    actor: "operator".to_owned(),
                    action: "session_started".to_owned(),
                    detail: "session 9".to_owned(),
                    prev_hash: hex_of('0', HASH_HEX_LEN),
                    hash: last_hash.clone(),
                }],
                head_hash: last_hash,
            },
            binary_hash: hex_of('3', HASH_HEX_LEN),
            election_key_fingerprint: hex_of('4', HASH_HEX_LEN),
        }
    }

    #[test]
    fn sample_passes_the_shape_check() {
        assert_eq!(sample().check_shape(), Ok(()));
    }

    #[test]
    fn encoding_is_identical_across_runs_and_round_trips() {
        let package = sample();
        assert_eq!(package.to_json(), sample().to_json());
        let parsed = Evidence::from_json(&package.to_json()).expect("parses");
        assert_eq!(parsed, package);
        assert_eq!(parsed.to_json(), package.to_json());
    }

    #[test]
    fn shape_check_catches_each_structural_fault() {
        let mut body = sample();
        body.format_version = FORMAT_VERSION + 1;
        assert_eq!(
            body.check_shape(),
            Err(ShapeError::UnsupportedVersion(FORMAT_VERSION + 1))
        );

        let mut body = sample();
        body.stage = 3;
        assert_eq!(body.check_shape(), Err(ShapeError::BadStage(3)));

        let mut body = sample();
        body.merkle_root = hex_of('A', 64);
        assert_eq!(body.check_shape(), Err(ShapeError::BadHex("merkle_root")));

        let mut body = sample();
        body.ballots[1].sealed_payload.pop();
        assert_eq!(
            body.check_shape(),
            Err(ShapeError::BadHex("ballots.sealed_payload"))
        );

        let mut body = sample();
        body.ballots.swap(0, 1);
        assert_eq!(body.check_shape(), Err(ShapeError::BallotsNotSorted));

        let mut body = sample();
        body.ballots[1] = body.ballots[0].clone();
        assert_eq!(body.check_shape(), Err(ShapeError::BallotsNotSorted));

        let mut body = sample();
        body.counts.ballots = 5;
        assert_eq!(body.check_shape(), Err(ShapeError::BallotCountMismatch));

        let mut body = sample();
        body.tally.abstain = 2;
        assert_eq!(body.check_shape(), Err(ShapeError::TallyDoesNotAddUp));

        let mut body = sample();
        body.tally.invalid_reasons.clear();
        assert_eq!(body.check_shape(), Err(ShapeError::TallyDoesNotAddUp));

        let mut body = sample();
        body.tally.votes.insert(99, 0);
        assert_eq!(body.check_shape(), Err(ShapeError::UnknownCandidate(99)));

        let mut body = sample();
        body.audit.entries.clear();
        assert_eq!(body.check_shape(), Err(ShapeError::BadAuditSlice));
    }

    fn collect_keys(
        value: &serde_json::Value,
        skip_children_of: &[&str],
        out: &mut BTreeSet<String>,
    ) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    out.insert(key.clone());
                    if !skip_children_of.contains(&key.as_str()) {
                        collect_keys(child, skip_children_of, out);
                    }
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    collect_keys(item, skip_children_of, out);
                }
            }
            _ => {}
        }
    }

    /// Decision 7: no field may map a ballot to a choice. The set of field
    /// names is pinned; adding one is a deliberate act that must pass review
    /// against the secrecy rule.
    #[test]
    fn field_names_are_an_exact_allow_list() {
        let json = serde_json::to_value(sample()).expect("serializes");
        let mut keys = BTreeSet::new();
        // The children of `votes` and `invalid_reasons` are data keys
        // (nominee ids, reason names), not field names.
        collect_keys(&json, &["votes", "invalid_reasons"], &mut keys);
        let allowed: BTreeSet<String> = [
            "abstain",
            "action",
            "actor",
            "at",
            "audit",
            "ballots",
            "binary_hash",
            "candidates",
            "counts",
            "detail",
            "display_name",
            "election_id",
            "election_key_fingerprint",
            "election_name",
            "entries",
            "first_prev_hash",
            "format_version",
            "hash",
            "head_hash",
            "id",
            "inclusion_hash",
            "invalid",
            "invalid_reasons",
            "merkle_root",
            "nominee_id",
            "participation",
            "position_id",
            "position_session_id",
            "position_title",
            "prev_hash",
            "receipts",
            "registered_count",
            "roll_hash",
            "sealed_payload",
            "spool",
            "stage",
            "tally",
            "votes",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        assert_eq!(keys, allowed);
    }

    #[test]
    fn a_ballot_carries_exactly_two_fields() {
        let json = serde_json::to_value(ballot('1')).expect("serializes");
        let mut keys = BTreeSet::new();
        collect_keys(&json, &[], &mut keys);
        assert_eq!(
            keys,
            BTreeSet::from(["inclusion_hash".to_owned(), "sealed_payload".to_owned()])
        );
    }

    #[test]
    fn approval_and_tie_records_round_trip_without_a_signature() {
        let ana = Candidate {
            nominee_id: 7,
            display_name: "Ana Invented".to_owned(),
        };
        let approval = Approval {
            format_version: FORMAT_VERSION,
            position_id: 4,
            position_session_id: 9,
            approved: vec![ana.clone()],
            disqualifications: vec![Disqualification {
                nominee_id: 8,
                reason: "ineligible".to_owned(),
            }],
            tie_break_reason: None,
        };
        let json = serde_json::to_string(&approval).expect("serializes");
        assert!(!json.contains("signature"));
        let back: Approval = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, approval);

        let decision = TieDecision {
            format_version: FORMAT_VERSION,
            position_id: 4,
            position_session_id: 12,
            tied: vec![ana.clone()],
            winner: ana,
            reason: "drew lots in front of the board".to_owned(),
        };
        let json = serde_json::to_string(&decision).expect("serializes");
        assert!(!json.contains("signature"));
        let back: TieDecision = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, decision);
    }
}
