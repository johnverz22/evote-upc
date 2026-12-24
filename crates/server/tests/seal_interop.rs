//! M6.2 interop: ballots sealed by the browser code (the old pages and the
//! React app) open with
//! `crypto_box`, the library the tally uses (M7.1), and decode with
//! `election_core::ballot`.
//!
//! `fixtures/sealed_ballots.txt` is made by
//! `crates/web-assets/vendor/make-seal-fixture.js`, and
//! `fixtures/sealed_ballots_react.txt` by `npm run seal-fixture` in
//! `frontend/`, both from invented keys. Remake the matching one if the
//! sealing code changes.

use crypto_box::{PublicKey, SecretKey, aead::OsRng};
use election_core::ballot::{self, Choice, PADDING_LEN, SEALED_LEN};

const FIXTURES: [&str; 2] = [
    include_str!("fixtures/sealed_ballots.txt"),
    include_str!("fixtures/sealed_ballots_react.txt"),
];

struct Case {
    name: String,
    session: u64,
    choice: u32,
    sealed: Vec<u8>,
}

fn key_line(fixture: &str, prefix: &str) -> [u8; 32] {
    let line = fixture
        .lines()
        .find_map(|l| l.strip_prefix(prefix))
        .unwrap_or_else(|| panic!("fixture has no {prefix} line"));
    hex::decode(line.trim())
        .expect("hex key")
        .try_into()
        .expect("32-byte key")
}

fn cases(fixture: &str) -> Vec<Case> {
    fixture
        .lines()
        .filter_map(|l| l.strip_prefix("case "))
        .map(|rest| {
            let parts: Vec<&str> = rest.split(' ').collect();
            assert_eq!(parts.len(), 4, "bad case line");
            Case {
                name: parts[0].to_owned(),
                session: parts[1].parse().expect("session"),
                choice: parts[2].parse().expect("choice"),
                sealed: hex::decode(parts[3]).expect("sealed hex"),
            }
        })
        .collect()
}

#[test]
fn the_fixture_has_the_cases_the_test_expects() {
    for fixture in FIXTURES {
        let names: Vec<String> = cases(fixture).into_iter().map(|c| c.name).collect();
        assert_eq!(
            names,
            ["abstain", "nominee_one", "nominee_seven", "large_ids"]
        );
    }
}

#[test]
fn the_secret_and_public_fixture_keys_belong_together() {
    for fixture in FIXTURES {
        let secret = SecretKey::from_bytes(key_line(fixture, "secret_key "));
        assert_eq!(
            secret.public_key().to_bytes(),
            key_line(fixture, "public_key ")
        );
    }
}

#[test]
fn every_browser_sealed_payload_is_the_fixed_size() {
    for fixture in FIXTURES {
        for case in cases(fixture) {
            assert_eq!(case.sealed.len(), SEALED_LEN, "{}", case.name);
        }
    }
}

#[test]
fn crypto_box_opens_what_the_browser_sealed_and_the_decoder_reads_it() {
    for fixture in FIXTURES {
        let secret = SecretKey::from_bytes(key_line(fixture, "secret_key "));
        for case in cases(fixture) {
            let plaintext = secret
                .unseal(&case.sealed)
                .unwrap_or_else(|_| panic!("{} did not open", case.name));
            assert_eq!(plaintext.len(), ballot::PLAINTEXT_LEN, "{}", case.name);
            let read = ballot::decode(&plaintext).expect("decodes");
            assert_eq!(read.position_session_id, case.session, "{}", case.name);
            assert_eq!(read.choice.to_wire(), case.choice, "{}", case.name);
        }
    }
}

#[test]
fn a_payload_for_another_election_key_does_not_open() {
    for fixture in FIXTURES {
        let other = SecretKey::generate(&mut OsRng);
        for case in cases(fixture) {
            assert!(other.unseal(&case.sealed).is_err(), "{}", case.name);
        }
    }
}

#[test]
fn a_tampered_payload_does_not_open() {
    for fixture in FIXTURES {
        let secret = SecretKey::from_bytes(key_line(fixture, "secret_key "));
        for case in cases(fixture) {
            let mut bad = case.sealed.clone();
            let last = bad.len() - 1;
            bad[last] ^= 1;
            assert!(secret.unseal(&bad).is_err(), "{}", case.name);
        }
    }
}

#[test]
fn rust_seal_and_unseal_round_trip_at_the_same_size() {
    let secret = SecretKey::generate(&mut OsRng);
    let public: PublicKey = secret.public_key();
    for choice in [
        Choice::Abstain,
        Choice::Nominee(1),
        Choice::Nominee(u32::MAX),
    ] {
        let plaintext = ballot::encode(9, choice, &[0xAB; PADDING_LEN]);
        let sealed = public.seal(&mut OsRng, &plaintext).expect("seals");
        assert_eq!(sealed.len(), SEALED_LEN);
        let opened = secret.unseal(&sealed).expect("opens");
        let read = ballot::decode(&opened).expect("decodes");
        assert_eq!(read.position_session_id, 9);
        assert_eq!(read.choice, choice);
    }
}
