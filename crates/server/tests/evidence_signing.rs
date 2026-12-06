//! Signing and verifying the evidence package (M7.3), with invented keys.
//!
//! `evidence-format` holds no cryptography (the verifier depends on it with
//! `serde` only), so the signature checks live here. The golden file pins the
//! exact bytes of one signed package: Ed25519 is deterministic, so the same
//! body and key always give the same file. Regenerating it is a reviewed,
//! local act: `EVOTE_BLESS_GOLDEN=1 cargo test -p server --test
//! evidence_signing`, refused when `CI` is set. CI only verifies.

use std::collections::BTreeMap;
use std::path::PathBuf;

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use evidence_format::{
    AuditEntry, AuditSlice, Candidate, Counts, Evidence, EvidenceBody, FORMAT_VERSION,
    HASH_HEX_LEN, SEALED_HEX_LEN, SealedBallot, TallyRecord,
};
use serde_json::Value;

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

fn body() -> EvidenceBody {
    let last_hash = hex_of('e', HASH_HEX_LEN);
    EvidenceBody {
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
        signing_key_fingerprint: hex_of('5', HASH_HEX_LEN),
    }
}

fn key() -> SigningKey {
    SigningKey::from_bytes(&[9_u8; 32])
}

fn sign(body: EvidenceBody) -> Evidence {
    let signature = key().sign(&body.signing_bytes());
    Evidence {
        body,
        signature: hex::encode(signature.to_bytes()),
    }
}

fn verifies(evidence: &Evidence, key: &VerifyingKey) -> bool {
    let Ok(bytes) = hex::decode(&evidence.signature) else {
        return false;
    };
    let Ok(signature) = Signature::from_slice(&bytes) else {
        return false;
    };
    key.verify(&evidence.body.signing_bytes(), &signature)
        .is_ok()
}

#[test]
fn a_signed_package_verifies_and_survives_export_and_import() {
    let verifying = key().verifying_key();
    let signed = sign(body());
    assert!(verifies(&signed, &verifying));
    assert_eq!(signed.body.check_shape(), Ok(()));

    let json = serde_json::to_vec(&signed).unwrap();
    let again: Evidence = serde_json::from_slice(&json).unwrap();
    assert_eq!(again, signed);
    assert!(verifies(&again, &verifying));
    assert_eq!(serde_json::to_vec(&again).unwrap(), json);
}

#[test]
fn another_key_does_not_verify_the_package() {
    let other = SigningKey::from_bytes(&[10_u8; 32]).verifying_key();
    assert!(!verifies(&sign(body()), &other));
}

/// Changes the `target`-th leaf of the JSON tree; returns false when the tree
/// has fewer leaves.
fn change_leaf(value: &mut Value, seen: &mut usize, target: usize) -> bool {
    match value {
        Value::Object(map) => map.values_mut().any(|v| change_leaf(v, seen, target)),
        Value::Array(items) => items.iter_mut().any(|v| change_leaf(v, seen, target)),
        Value::String(text) => {
            let hit = *seen == target;
            *seen += 1;
            if hit {
                text.push('x');
            }
            hit
        }
        Value::Number(number) => {
            let hit = *seen == target;
            *seen += 1;
            let next = number.as_u64().unwrap_or(0) + 1;
            if hit {
                *value = Value::from(next);
            }
            hit
        }
        Value::Bool(_) | Value::Null => false,
    }
}

#[test]
fn changing_any_single_field_breaks_verification() {
    let verifying = key().verifying_key();
    let signed = sign(body());
    let original = serde_json::to_value(&signed.body).unwrap();
    let mut changed_leaves = 0;
    for target in 0.. {
        let mut edited = original.clone();
        if !change_leaf(&mut edited, &mut 0, target) {
            break;
        }
        let Ok(body) = serde_json::from_value::<EvidenceBody>(edited) else {
            continue;
        };
        let forged = Evidence {
            body,
            signature: signed.signature.clone(),
        };
        assert!(
            !verifies(&forged, &verifying),
            "leaf {target} was not covered"
        );
        changed_leaves += 1;
    }
    assert!(
        changed_leaves > 30,
        "only {changed_leaves} leaves were tried"
    );
}

#[test]
fn the_golden_package_is_byte_identical() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(GOLDEN);
    let fresh = serde_json::to_vec_pretty(&sign(body())).unwrap();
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
        "the signed package changed; review before blessing"
    );
    let read: Evidence = serde_json::from_slice(&committed).unwrap();
    assert!(verifies(&read, &key().verifying_key()));
}
