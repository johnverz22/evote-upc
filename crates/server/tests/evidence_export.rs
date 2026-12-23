//! The exported evidence package (M7.3), with invented data. It is not signed
//! (`docs/react-migration-plan.md`); it keeps the ballot hashes and the Merkle
//! root. The golden file pins the exact bytes of one package. Regenerating it
//! is a reviewed, local act: `EVOTE_BLESS_GOLDEN=1 cargo test -p server --test
//! evidence_export`, refused when `CI` is set. CI only verifies.

use std::collections::BTreeMap;
use std::path::PathBuf;

use evidence_format::{
    AuditEntry, AuditSlice, Candidate, Counts, Evidence, FORMAT_VERSION, HASH_HEX_LEN,
    SEALED_HEX_LEN, SealedBallot, TallyRecord,
};

const GOLDEN: &str = "tests/fixtures/evidence_golden.json";

fn hex_of(byte: char, len: usize) -> String {
    std::iter::repeat_n(byte, len).collect()
}

fn ballot(first: char) -> SealedBallot {
    SealedBallot {
        inclusion_hash: hex_of(first, HASH_HEX_LEN),
        sealed_payload: hex_of('a', SEALED_HEX_LEN),
    }
}

fn package() -> Evidence {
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
fn the_golden_package_is_byte_identical() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(GOLDEN);
    let fresh = serde_json::to_vec_pretty(&package()).unwrap();
    if std::env::var_os("EVOTE_BLESS_GOLDEN").is_some() {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI verifies the golden file and never rewrites it"
        );
        std::fs::write(&path, &fresh).unwrap();
        return;
    }
    let committed = std::fs::read(&path).unwrap_or_else(|_| {
        panic!("missing {GOLDEN}: run once with EVOTE_BLESS_GOLDEN=1 and review the file")
    });
    assert_eq!(
        committed, fresh,
        "the package changed; review before blessing"
    );
    let read: Evidence = serde_json::from_slice(&committed).unwrap();
    assert_eq!(read.check_shape(), Ok(()));
}
