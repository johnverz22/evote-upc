//! Request and response bodies of the JSON API.
//!
//! `frontend/src/lib/types.ts` mirrors this file. The two are held together by
//! `frontend/src/lib/api-samples.json`: a test here reads every sample into its
//! type and writes it back unchanged, and `tsc` checks the same file against the
//! TypeScript types.

use serde::{Deserialize, Serialize};

/// Declares wire types: serialized, readable back, and strict about fields.
macro_rules! wire {
    ($($(#[$meta:meta])* struct $name:ident { $($(#[$fmeta:meta])* $field:ident: $ty:ty,)* })*) => {
        $(
            $(#[$meta])*
            #[derive(Debug, Deserialize, Serialize)]
            #[serde(deny_unknown_fields)]
            pub(crate) struct $name {
                $($(#[$fmeta])* pub(crate) $field: $ty,)*
            }
        )*
    };
}

wire! {
    struct OkBody { ok: bool, }

    struct Created { id: i64, }

    // Sign-in.
    struct Account { username: String, }

    // Voter and public.
    struct VoterStatus {
        election: Option<String>,
        enrollment_open: bool,
        device: String,
        unlocked: bool,
    }

    struct VoterFields {
        first_name: String,
        middle_name: Option<String>,
        last_name: String,
        license_number: String,
        birth_date: String,
        sex: String,
        district: String,
        section: String,
    }

    struct SectionRef { district: String, section: String, }

    struct EnrollRecord {
        voter: VoterFields,
        pending: Vec<String>,
        districts: Vec<String>,
        sections: Vec<SectionRef>,
    }

    struct Candidate { id: i64, name: String, }

    struct Ballot {
        session_id: i64,
        position_title: String,
        stage: i64,
        stage_label: String,
        public_key: String,
        candidates: Vec<Candidate>,
    }

    struct PublishedList {
        session_id: i64,
        count: u64,
        merkle_root: String,
        hashes: Vec<String>,
    }

    // Setup.
    struct ElectionRow {
        id: i64,
        name: String,
        date: String,
        scope: String,
        status: String,
    }

    struct ElectionList { elections: Vec<ElectionRow>, }

    struct ElectionBody {
        name: String,
        date: String,
        scope: String,
        district: Option<String>,
        new_district: Option<String>,
        section: Option<String>,
        new_section: Option<String>,
    }

    struct Position {
        id: i64,
        title: String,
        scope_kind: String,
        scope_district: Option<String>,
        scope_section: Option<String>,
        scope_label: String,
        min_license_rank: Option<i64>,
        min_age: Option<i64>,
        max_age: Option<i64>,
        sex_rule: String,
        s1_seconds: i64,
        s2_seconds: i64,
        state: String,
        nominee_count: i64,
        /// Editing is locked once the position has run a session.
        has_session: bool,
    }

    struct Preset { preset: String, title: String, }

    struct ElectionDetail {
        election: ElectionRow,
        stage1_name: String,
        stage2_name: String,
        stage_seconds: u32,
        roll_voters: u64,
        enrolled_voters: u64,
        pending_approvals: u64,
        /// What still blocks opening, as sentences.
        missing: Vec<String>,
        positions: Vec<Position>,
        presets: Vec<Preset>,
    }

    struct StagesBody {
        stage1_name: String,
        stage2_name: String,
        seconds: u32,
    }

    struct PositionBody {
        title: String,
        scope: String,
        district: Option<String>,
        section: Option<String>,
        min_license_rank: Option<i64>,
        min_age: Option<i64>,
        max_age: Option<i64>,
        sex_rule: String,
        s1_seconds: i64,
        s2_seconds: i64,
    }

    struct PresetBody { preset: String, }

    struct OrderBody { ids: Vec<i64>, }

    struct Nominee {
        id: i64,
        voter_id: Option<i64>,
        name: String,
        outside_person: bool,
        qualified: bool,
        qualification_reason: Option<String>,
        exception_reason: Option<String>,
    }

    struct EligibleVoter {
        id: i64,
        name: String,
        license_number: String,
        qualified: bool,
        qualification_reason: Option<String>,
    }

    struct Nominees {
        nominees: Vec<Nominee>,
        voters: Vec<EligibleVoter>,
    }

    struct RollNomineeBody {
        voter_id: i64,
        confirm_exception: bool,
    }

    struct OutsideNomineeBody {
        name: String,
        note: Option<String>,
    }

    struct RollVoter {
        first_name: String,
        middle_name: Option<String>,
        last_name: String,
        license_number: String,
        birth_date: String,
        sex: String,
        district: String,
        section: String,
        license_level: Option<String>,
    }

    struct Roll { voters: Vec<RollVoter>, }

    struct ImportRow {
        row: usize,
        status: String,
        reasons: Vec<String>,
        voter: RollVoter,
    }

    struct ImportPreview { rows: Vec<ImportRow>, }

    struct ImportDone { new: usize, changed: usize, }

    struct References {
        districts: Vec<String>,
        sections: Vec<SectionRef>,
        license_levels: Vec<String>,
    }

    struct ReferenceBody {
        action: String,
        name: Option<String>,
        district: Option<String>,
        old_name: Option<String>,
        levels: Option<Vec<String>>,
    }

    struct Correction {
        id: i64,
        voter_name: String,
        field: String,
        old_value: Option<String>,
        new_value: Option<String>,
        status: String,
        decided_at: Option<String>,
        high_risk: bool,
        post_opening_r_warning: bool,
    }

    struct Corrections { corrections: Vec<Correction>, }

    struct ReasonBody { reason: String, }

    struct Enrollment {
        device_id: i64,
        voter_name: String,
        section: String,
        enrolled_at: String,
        label: String,
        status: String,
        locked: bool,
        revoked_reason: Option<String>,
    }

    struct Enrollments {
        enrolled: usize,
        roll: usize,
        voter_url: String,
        rows: Vec<Enrollment>,
    }

    struct Settings {
        s1_default_seconds: i64,
        s2_default_seconds: i64,
        approve_enrollments: bool,
        voter_address: String,
    }

    // Live.
    struct Clock {
        now_utc: String,
        ok: bool,
        confirmed: bool,
        jumped: bool,
    }

    struct LiveSession {
        id: i64,
        position_id: i64,
        stage: i64,
        stage_label: String,
        phase: String,
        remaining_ms: u64,
        suspended: bool,
        turnout: i64,
        registered: i64,
    }

    struct ConsolePosition {
        id: i64,
        title: String,
        state: String,
        state_label: String,
        registered: Option<i64>,
        nominee_count: i64,
        unopposed: bool,
        /// Why **Start** is unavailable; `null` when it can be pressed.
        start_block: Option<String>,
        /// The latest closed session, while it still waits for the operator.
        closed_session: Option<i64>,
        counted: bool,
    }

    struct AuditRow {
        at: String,
        actor: String,
        action: String,
    }

    /// The Live screen. It never holds a vote count.
    struct Console {
        election: ElectionRow,
        clock: Clock,
        session: Option<LiveSession>,
        positions: Vec<ConsolePosition>,
        audit: Vec<AuditRow>,
    }

    struct AuditEntry {
        id: i64,
        at: String,
        actor: String,
        action: String,
        detail: String,
    }

    /// One page of the audit log. `chain` is `verified` or `broken`.
    struct AuditView {
        chain: String,
        entries: u64,
        head_hash: String,
        broken_at: Option<i64>,
        actions: Vec<String>,
        rows: Vec<AuditEntry>,
        has_older: bool,
    }

    struct SecondsBody { seconds: i64, }

    struct VacateBody {
        reason: String,
        allow_previous_holder: bool,
    }

    struct Started {
        /// `null` when the position has one nominee and no vote is needed.
        session_id: Option<i64>,
        unopposed: bool,
    }

    struct Check {
        pass: bool,
        detail: String,
    }

    struct Flag {
        voter_id: u64,
        reason: String,
    }

    struct Reconciliation {
        r1: Check,
        r2: Check,
        r3: Check,
        flags: Vec<Flag>,
        acknowledged: bool,
        allows_tally: bool,
        allows_publish: bool,
        notes: Vec<String>,
    }

    struct NoteBody { note: String, }

    struct Acknowledged { published: bool, }

    struct CountRow {
        nominee_id: u64,
        name: String,
        votes: u64,
    }

    struct Top3 {
        /// Most votes first.
        ranked: Vec<CountRow>,
        /// Nominees tied at the third-place cutoff.
        tied: Vec<u64>,
        preselected: Vec<u64>,
    }

    /// A counted session. Only the server laptop may read it.
    struct Review {
        stage: i64,
        published: bool,
        registered: Option<u64>,
        counts: Vec<CountRow>,
        abstain: u64,
        invalid: u64,
        top3: Option<Top3>,
        /// The nominees tied for first place, when that needs a decision.
        tie: Option<Vec<CountRow>>,
    }

    struct Top3Body {
        advance: Vec<u64>,
        disqualify: Vec<u64>,
    }

    struct TieBody { winner: u64, }

    // Verify.
    struct VerifyBody { code: String, }

    /// `status` is `counted`, `recorded` or `not_found`.
    struct Verification {
        status: String,
        position_title: Option<String>,
        stage: Option<i64>,
        stage_label: Option<String>,
    }
}

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;
    use serde_json::Value;

    use super::*;

    const SAMPLES: &str = include_str!("../../../../frontend/src/lib/api-samples.json");

    fn round_trip<T: DeserializeOwned + Serialize>(samples: &Value, name: &str) {
        let sample = samples.get(name).unwrap_or_else(|| panic!("no {name}"));
        let typed: T = serde_json::from_value(sample.clone())
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(&serde_json::to_value(typed).unwrap(), sample, "{name}");
    }

    #[test]
    fn the_typescript_samples_match_the_wire_types() {
        let samples: Value = serde_json::from_str(SAMPLES).unwrap();
        let mut checked = 0;
        macro_rules! check {
            ($($name:ident),* $(,)?) => {
                $(
                    round_trip::<$name>(&samples, stringify!($name));
                    checked += 1;
                )*
            };
        }
        check!(
            OkBody,
            Created,
            Account,
            VoterStatus,
            EnrollRecord,
            Ballot,
            PublishedList,
            ElectionList,
            ElectionBody,
            ElectionDetail,
            StagesBody,
            PositionBody,
            PresetBody,
            OrderBody,
            Nominees,
            RollNomineeBody,
            OutsideNomineeBody,
            Roll,
            ImportPreview,
            ImportDone,
            References,
            ReferenceBody,
            Corrections,
            ReasonBody,
            Enrollments,
            Settings,
            Console,
            AuditView,
            SecondsBody,
            VacateBody,
            Started,
            Reconciliation,
            NoteBody,
            Acknowledged,
            Review,
            Top3Body,
            TieBody,
            VerifyBody,
            Verification,
        );
        assert_eq!(
            checked,
            samples.as_object().unwrap().len(),
            "a sample has no type"
        );
    }
}
