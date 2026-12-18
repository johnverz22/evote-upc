//! Pure rules for the guided setup flow (`docs/ui-revision-plan.md`, section 4).
//!
//! The common positions offered in step 2, the two editable stage names, the
//! readiness list shown on the launch step, and the session plan. Nothing here
//! touches I/O. The server and the store call these functions so the setup
//! pages and the console cannot disagree.

use thiserror::Error;

use crate::domain::{
    Geography, PositionId, Scope, SexRule, VoterAttributes, registered_voter_count,
};
use crate::session::Stage;

/// The event scopes a preset is offered for. A preset is ticked in setup step 2
/// only when the election's scope is one of these.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PresetScope {
    National,
    District,
    Section,
}

/// A common position and the requirements it seeds. A ticked preset is copied into
/// an ordinary position that the operator can edit, so changing this list later
/// affects no existing election. Every requirement is optional and advisory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PositionPreset {
    pub title: &'static str,
    /// The event scopes the preset is offered for.
    pub scopes: &'static [PresetScope],
    /// Name of the minimum license level. It is looked up in the managed list when
    /// the position is created and left blank when the name is not there.
    pub min_license_level: Option<&'static str>,
    pub min_age: Option<u32>,
    pub max_age: Option<u32>,
    pub sex: SexRule,
}

/// Offered for every event scope.
const EVERYWHERE: &[PresetScope] = &[
    PresetScope::National,
    PresetScope::District,
    PresetScope::Section,
];
/// District and section events only; never offered for a national event.
const DISTRICT_AND_SECTION: &[PresetScope] = &[PresetScope::District, PresetScope::Section];
/// National events only.
const NATIONAL_ONLY: &[PresetScope] = &[PresetScope::National];

impl PositionPreset {
    /// The code the store keeps for the sex requirement: `any`, `F` or `M`.
    #[must_use]
    pub fn sex_rule_code(&self) -> &'static str {
        match self.sex {
            SexRule::Any => "any",
            SexRule::FemaleOnly => "F",
            SexRule::MaleOnly => "M",
        }
    }

    /// Whether the preset is offered for an event of `scope`.
    #[must_use]
    pub fn offered_in(&self, scope: PresetScope) -> bool {
        self.scopes.contains(&scope)
    }
}

/// The common positions, in display order. Departmental positions are offered at
/// every scope with no license minimum; the ordained presbyter and secretary are
/// district and section events only; the national offices are national events
/// only. No preset carries an age range: ages are not supplied, so they stay
/// "no requirement" for the operator to fill in.
pub const COMMON_POSITIONS: [PositionPreset; 18] = [
    // Departmental positions: every event scope, any license level.
    PositionPreset {
        title: "Apostolic Men's Department President",
        scopes: EVERYWHERE,
        min_license_level: None,
        min_age: None,
        max_age: None,
        sex: SexRule::MaleOnly,
    },
    PositionPreset {
        title: "Apostolic Men's Department Secretary",
        scopes: EVERYWHERE,
        min_license_level: None,
        min_age: None,
        max_age: None,
        sex: SexRule::MaleOnly,
    },
    PositionPreset {
        title: "Ladies Ministries Department President",
        scopes: EVERYWHERE,
        min_license_level: None,
        min_age: None,
        max_age: None,
        sex: SexRule::FemaleOnly,
    },
    PositionPreset {
        title: "Ladies Ministries Department Secretary",
        scopes: EVERYWHERE,
        min_license_level: None,
        min_age: None,
        max_age: None,
        sex: SexRule::FemaleOnly,
    },
    PositionPreset {
        title: "Youth Ministries Department President",
        scopes: EVERYWHERE,
        min_license_level: None,
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    PositionPreset {
        title: "Youth Ministries Department Secretary",
        scopes: EVERYWHERE,
        min_license_level: None,
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    PositionPreset {
        title: "Sunday School Department Director",
        scopes: EVERYWHERE,
        min_license_level: None,
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    PositionPreset {
        title: "Sunday School Department Secretary",
        scopes: EVERYWHERE,
        min_license_level: None,
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    PositionPreset {
        title: "Home Mission Department Director",
        scopes: EVERYWHERE,
        min_license_level: None,
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    PositionPreset {
        title: "Home Mission Department Secretary",
        scopes: EVERYWHERE,
        min_license_level: None,
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    // District and section events only, and the candidate must be ordained.
    PositionPreset {
        title: "Presbyter",
        scopes: DISTRICT_AND_SECTION,
        min_license_level: Some("Ordained"),
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    PositionPreset {
        title: "Secretary",
        scopes: DISTRICT_AND_SECTION,
        min_license_level: Some("Ordained"),
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    // National events only, in addition to the departmental positions.
    PositionPreset {
        title: "General Superintendent",
        scopes: NATIONAL_ONLY,
        min_license_level: Some("Ordained"),
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    PositionPreset {
        title: "General Secretary",
        scopes: NATIONAL_ONLY,
        min_license_level: Some("Ordained"),
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    PositionPreset {
        title: "General Treasurer",
        scopes: NATIONAL_ONLY,
        min_license_level: Some("Ordained"),
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    PositionPreset {
        title: "Region 1 Assistant Superintendent",
        scopes: NATIONAL_ONLY,
        min_license_level: Some("Ordained"),
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    PositionPreset {
        title: "Region 2 Assistant Superintendent",
        scopes: NATIONAL_ONLY,
        min_license_level: Some("Ordained"),
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
    PositionPreset {
        title: "Region 3 Assistant Superintendent",
        scopes: NATIONAL_ONLY,
        min_license_level: Some("Ordained"),
        min_age: None,
        max_age: None,
        sex: SexRule::Any,
    },
];

/// License levels loaded into the managed list when it is empty (a fresh install),
/// lowest to highest (decision 16). The managed list stays the source of truth:
/// the operator can still rename, reorder and remove levels there.
pub const COMMON_LICENSE_LEVELS: &[&str] = &["Local", "General", "Ordained"];

/// How an election's scope is named when a common title is prefilled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScopeLabel<'a> {
    National,
    District(&'a str),
    Section(&'a str),
}

/// The title prefilled for a ticked common position. A district or section event
/// puts the scope in front ("Section Alpha Presbyter"). The operator can edit the
/// text before saving, so this is a suggestion and never a rule.
#[must_use]
pub fn suggested_title(scope: ScopeLabel<'_>, common_title: &str) -> String {
    let (prefix, name) = match scope {
        ScopeLabel::National => return common_title.to_owned(),
        ScopeLabel::District(name) => ("District", name.trim()),
        ScopeLabel::Section(name) => ("Section", name.trim()),
    };
    if name.is_empty() {
        return common_title.to_owned();
    }
    if names_its_own_kind(name, prefix) {
        return format!("{name} {common_title}");
    }
    format!("{prefix} {name} {common_title}")
}

/// Whether `name` already begins with the kind word, as a whole word and in any
/// letter case ("Section 3" for a section, "District North" for a district).
/// Prefixing it again would read "Section Section 3".
fn names_its_own_kind(name: &str, kind: &str) -> bool {
    let mut words = name.split_whitespace();
    words.next().is_some_and(|first| first.eq_ignore_ascii_case(kind)) && words.next().is_some()
}

/// Longest stage name, in characters. The error text in [`StageNameError`] repeats
/// this number, and a test keeps the two together.
pub const STAGE_NAME_MAX_CHARS: usize = 40;
/// Default label for stage 1, the nomination vote.
pub const DEFAULT_STAGE1_NAME: &str = "Nomination";
/// Default label for stage 2, the election among the top three.
pub const DEFAULT_STAGE2_NAME: &str = "Election";

/// Why a stage name was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum StageNameError {
    #[error("a stage name must not be empty")]
    Empty,
    #[error("a stage name must be at most 40 characters")]
    TooLong,
    #[error("a stage name must not contain control characters")]
    ControlCharacter,
}

/// Validates one stage name and returns it trimmed.
///
/// # Errors
///
/// [`StageNameError`] when the trimmed name is empty, longer than
/// [`STAGE_NAME_MAX_CHARS`] characters, or contains a control character
/// (including a line break).
pub fn validate_stage_name(raw: &str) -> Result<String, StageNameError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(StageNameError::Empty);
    }
    if trimmed.chars().any(char::is_control) {
        return Err(StageNameError::ControlCharacter);
    }
    if trimmed.chars().count() > STAGE_NAME_MAX_CHARS {
        return Err(StageNameError::TooLong);
    }
    Ok(trimmed.to_owned())
}

/// The two display labels of an election. Stage numbers 1 and 2 stay the identity
/// everywhere that is signed, stored or counted; these names change presentation
/// only.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StageNames {
    stage1: String,
    stage2: String,
}

impl Default for StageNames {
    fn default() -> Self {
        Self::defaults()
    }
}

impl StageNames {
    /// Builds a validated pair.
    ///
    /// # Errors
    ///
    /// The first [`StageNameError`] found, checking stage 1 before stage 2.
    pub fn new(stage1: &str, stage2: &str) -> Result<Self, StageNameError> {
        Ok(Self {
            stage1: validate_stage_name(stage1)?,
            stage2: validate_stage_name(stage2)?,
        })
    }

    /// "Nomination" and "Election".
    #[must_use]
    pub fn defaults() -> Self {
        Self {
            stage1: DEFAULT_STAGE1_NAME.to_owned(),
            stage2: DEFAULT_STAGE2_NAME.to_owned(),
        }
    }

    #[must_use]
    pub fn stage1(&self) -> &str {
        &self.stage1
    }

    #[must_use]
    pub fn stage2(&self) -> &str {
        &self.stage2
    }

    /// The label of a stage, for example "Stage 2: Election". Every page that names
    /// a stage uses this, so the number and the name always appear together.
    #[must_use]
    pub fn label_for(&self, stage: Stage) -> String {
        match stage {
            Stage::One => format!("Stage 1: {}", self.stage1),
            Stage::Two => format!("Stage 2: {}", self.stage2),
        }
    }

    /// The name shown with its number, for example "Stage 1: Nomination". A
    /// stage other than 1 or 2 has no label.
    #[must_use]
    pub fn label(&self, stage: u8) -> Option<String> {
        match stage {
            1 => Some(format!("Stage 1: {}", self.stage1)),
            2 => Some(format!("Stage 2: {}", self.stage2)),
            _ => None,
        }
    }
}

/// Shortest stage duration the setup accepts, in seconds. [`PlanError`] repeats
/// both bounds in its message, and a test keeps them together.
pub const MIN_STAGE_SECONDS: u32 = 10;
/// Longest stage duration the setup accepts, in seconds.
pub const MAX_STAGE_SECONDS: u32 = 3600;

/// One uniform duration applies to both stages of every position.
///
/// # Errors
///
/// [`PlanError::DurationOutOfRange`] outside `MIN_STAGE_SECONDS..=MAX_STAGE_SECONDS`.
pub fn validate_stage_seconds(seconds: u32) -> Result<u32, PlanError> {
    if (MIN_STAGE_SECONDS..=MAX_STAGE_SECONDS).contains(&seconds) {
        Ok(seconds)
    } else {
        Err(PlanError::DurationOutOfRange)
    }
}

/// Why a session plan could not be built.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
pub enum PlanError {
    #[error("the stage duration must be between 10 and 3600 seconds")]
    DurationOutOfRange,
}

/// A position as the session plan needs it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlanPosition {
    pub id: PositionId,
    pub title: String,
    pub scope: Scope,
    pub sort_order: i64,
}

/// One row of the launch step's session plan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlannedSession {
    pub position_id: PositionId,
    pub title: String,
    pub scope: Scope,
    /// Registered voters in the position's scope: those with an active device.
    /// Counted from the voters passed in, so before opening it is the count so
    /// far and at opening it is frozen as `R`.
    pub registered: u64,
    pub stage1_seconds: u32,
    pub stage2_seconds: u32,
}

/// The running order of position sessions, one after the other. Positions are
/// ordered by `sort_order`, then by id. Both stages of every position get the same
/// duration. `registered_voters` holds only voters with an active device.
///
/// # Errors
///
/// [`PlanError::DurationOutOfRange`] when `stage_seconds` is outside the accepted
/// range.
pub fn plan_sessions(
    positions: &[PlanPosition],
    registered_voters: &[VoterAttributes],
    geography: &Geography,
    stage_seconds: u32,
) -> Result<Vec<PlannedSession>, PlanError> {
    let seconds = validate_stage_seconds(stage_seconds)?;
    let mut ordered: Vec<&PlanPosition> = positions.iter().collect();
    ordered.sort_by_key(|position| (position.sort_order, position.id));
    Ok(ordered
        .into_iter()
        .map(|position| PlannedSession {
            position_id: position.id,
            title: position.title.clone(),
            scope: position.scope,
            registered: registered_voter_count(position.scope, registered_voters, geography),
            stage1_seconds: seconds,
            stage2_seconds: seconds,
        })
        .collect())
}

/// What the launch step needs to know about an election.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReadinessInput {
    pub position_count: u64,
    pub roll_voters: u64,
    /// Voters with an active device.
    pub enrolled_voters: u64,
    /// Devices waiting for operator approval. They do not count as registered.
    pub pending_approvals: u64,
    pub has_public_key: bool,
    pub has_signing_key: bool,
    pub has_backup_recipient: bool,
    pub startup_checks_ok: bool,
}

/// One thing that stops voting from opening. The server maps each to the page
/// that fixes it.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum MissingItem {
    NoPositions,
    EmptyRoll,
    NoEnrolledVoters,
    PendingApprovals,
    NoPublicKey,
    NoSigningKey,
    NoBackupRecipient,
    StartupChecksFailing,
}

impl MissingItem {
    /// A stable code for tests and logs.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoPositions => "no_positions",
            Self::EmptyRoll => "empty_roll",
            Self::NoEnrolledVoters => "no_enrolled_voters",
            Self::PendingApprovals => "pending_approvals",
            Self::NoPublicKey => "no_public_key",
            Self::NoSigningKey => "no_signing_key",
            Self::NoBackupRecipient => "no_backup_recipient",
            Self::StartupChecksFailing => "startup_checks_failing",
        }
    }

    /// The line shown in the readiness checklist.
    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::NoPositions => "Add at least one position.",
            Self::EmptyRoll => "Add voters to the roll.",
            Self::NoEnrolledVoters => "At least one voter must enroll a phone.",
            Self::PendingApprovals => "Approve or revoke the enrollments that are waiting.",
            Self::NoPublicKey => "Import the tally public key.",
            Self::NoSigningKey => "Import the signing key.",
            Self::NoBackupRecipient => "Set the backup recipient.",
            Self::StartupChecksFailing => "Fix the failing start-up checks.",
        }
    }
}

/// The items that still block opening, in checklist order. Empty means ready.
/// Nominees are not listed: they are confirmed on the console before each
/// position starts.
#[must_use]
pub fn missing_items(input: &ReadinessInput) -> Vec<MissingItem> {
    let mut missing = Vec::new();
    if input.position_count == 0 {
        missing.push(MissingItem::NoPositions);
    }
    if input.roll_voters == 0 {
        missing.push(MissingItem::EmptyRoll);
    } else if input.enrolled_voters == 0 {
        missing.push(MissingItem::NoEnrolledVoters);
    }
    if input.pending_approvals > 0 {
        missing.push(MissingItem::PendingApprovals);
    }
    if !input.has_public_key {
        missing.push(MissingItem::NoPublicKey);
    }
    if !input.has_signing_key {
        missing.push(MissingItem::NoSigningKey);
    }
    if !input.has_backup_recipient {
        missing.push(MissingItem::NoBackupRecipient);
    }
    if !input.startup_checks_ok {
        missing.push(MissingItem::StartupChecksFailing);
    }
    missing
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::domain::{CivilDate, DistrictId, Section, SectionId, Sex, VoterId};

    #[test]
    fn common_positions_are_unique_and_not_empty() {
        let mut seen = BTreeSet::new();
        for preset in COMMON_POSITIONS {
            let title = preset.title;
            assert!(!title.trim().is_empty());
            assert_eq!(title, title.trim());
            assert!(seen.insert(title.to_lowercase()), "duplicate {title}");
        }
        assert_eq!(seen.len(), COMMON_POSITIONS.len());
    }

    #[test]
    fn preset_ages_are_not_inverted_and_levels_are_in_the_list() {
        for preset in COMMON_POSITIONS {
            if let (Some(min), Some(max)) = (preset.min_age, preset.max_age) {
                assert!(min <= max, "{} has an inverted age range", preset.title);
            }
            if let Some(level) = preset.min_license_level {
                assert!(
                    COMMON_LICENSE_LEVELS
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(level)),
                    "{} names a level that is not in the list: {level}",
                    preset.title
                );
            }
        }
    }

    #[test]
    fn common_license_levels_are_unique_trimmed_and_not_empty() {
        let mut seen = BTreeSet::new();
        for name in COMMON_LICENSE_LEVELS {
            assert!(!name.trim().is_empty());
            assert_eq!(*name, name.trim());
            assert!(seen.insert(name.to_lowercase()), "duplicate {name}");
        }
    }

    #[test]
    fn preset_sex_rule_codes_match_the_store() {
        let code = |title: &str| {
            COMMON_POSITIONS
                .iter()
                .find(|preset| preset.title == title)
                .unwrap_or_else(|| panic!("no preset {title}"))
                .sex_rule_code()
        };
        assert_eq!(code("Apostolic Men's Department President"), "M");
        assert_eq!(code("Apostolic Men's Department Secretary"), "M");
        assert_eq!(code("Ladies Ministries Department President"), "F");
        assert_eq!(code("Ladies Ministries Department Secretary"), "F");
        assert_eq!(code("Presbyter"), "any");
        assert_eq!(code("General Superintendent"), "any");
    }

    #[test]
    fn presets_are_offered_only_in_their_scopes() {
        let offered = |scope| {
            COMMON_POSITIONS
                .iter()
                .filter(|preset| preset.offered_in(scope))
                .count()
        };
        assert_eq!(offered(PresetScope::National), 16);
        assert_eq!(offered(PresetScope::District), 12);
        assert_eq!(offered(PresetScope::Section), 12);
        assert!(
            COMMON_POSITIONS
                .iter()
                .all(|preset| !preset.scopes.is_empty())
        );
        let presbyter = COMMON_POSITIONS
            .iter()
            .find(|preset| preset.title == "Presbyter")
            .unwrap();
        assert!(!presbyter.offered_in(PresetScope::National));
        assert!(presbyter.offered_in(PresetScope::District));
        assert!(presbyter.offered_in(PresetScope::Section));
    }

    #[test]
    fn suggested_title_puts_the_scope_name_in_front() {
        assert_eq!(
            suggested_title(ScopeLabel::National, "Presbyter"),
            "Presbyter"
        );
        assert_eq!(
            suggested_title(ScopeLabel::District(" North "), "Secretary"),
            "District North Secretary"
        );
        assert_eq!(
            suggested_title(ScopeLabel::Section("Alpha"), "Presbyter"),
            "Section Alpha Presbyter"
        );
        assert_eq!(
            suggested_title(ScopeLabel::Section("  "), "Presbyter"),
            "Presbyter"
        );
    }

    #[test]
    fn suggested_title_does_not_repeat_the_kind_word_a_scope_name_already_has() {
        assert_eq!(
            suggested_title(
                ScopeLabel::Section("Section 3"),
                "Apostolic Men's Department President"
            ),
            "Section 3 Apostolic Men's Department President"
        );
        assert_eq!(
            suggested_title(ScopeLabel::Section(" section 3 "), "President"),
            "section 3 President"
        );
        assert_eq!(
            suggested_title(ScopeLabel::District("District North"), "Secretary"),
            "District North Secretary"
        );
        // A name that merely starts with the letters is not the kind word, and a
        // lone "Section" is a name, not a prefix.
        assert_eq!(
            suggested_title(ScopeLabel::Section("Sectional"), "President"),
            "Section Sectional President"
        );
        assert_eq!(
            suggested_title(ScopeLabel::Section("Section"), "President"),
            "Section Section President"
        );
    }

    #[test]
    fn stage_names_are_trimmed_and_bounded() {
        assert_eq!(
            validate_stage_name("  Nomination "),
            Ok("Nomination".into())
        );
        assert_eq!(validate_stage_name("   "), Err(StageNameError::Empty));
        assert_eq!(validate_stage_name(""), Err(StageNameError::Empty));
        assert_eq!(
            validate_stage_name("line\nbreak"),
            Err(StageNameError::ControlCharacter)
        );
        assert_eq!(
            validate_stage_name("tab\there"),
            Err(StageNameError::ControlCharacter)
        );
        let longest = "a".repeat(STAGE_NAME_MAX_CHARS);
        assert_eq!(validate_stage_name(&longest), Ok(longest));
        let too_long = "a".repeat(STAGE_NAME_MAX_CHARS + 1);
        assert_eq!(validate_stage_name(&too_long), Err(StageNameError::TooLong));
    }

    #[test]
    fn error_messages_repeat_the_limits() {
        assert!(
            StageNameError::TooLong
                .to_string()
                .contains(&STAGE_NAME_MAX_CHARS.to_string())
        );
        let message = PlanError::DurationOutOfRange.to_string();
        assert!(message.contains(&MIN_STAGE_SECONDS.to_string()));
        assert!(message.contains(&MAX_STAGE_SECONDS.to_string()));
    }

    #[test]
    fn stage_name_length_counts_characters_not_bytes() {
        let name = "é".repeat(STAGE_NAME_MAX_CHARS);
        assert!(name.len() > STAGE_NAME_MAX_CHARS);
        assert_eq!(validate_stage_name(&name), Ok(name));
    }

    #[test]
    fn stage_names_default_and_label_with_the_number() {
        let defaults = StageNames::defaults();
        assert_eq!(defaults.stage1(), "Nomination");
        assert_eq!(defaults.stage2(), "Election");
        assert_eq!(defaults.label(1).as_deref(), Some("Stage 1: Nomination"));
        assert_eq!(defaults.label(2).as_deref(), Some("Stage 2: Election"));
        assert_eq!(defaults.label(3), None);
        let custom = StageNames::new(" Nominate ", "Final vote").unwrap();
        assert_eq!(custom.label(1).as_deref(), Some("Stage 1: Nominate"));
        assert_eq!(custom.label(2).as_deref(), Some("Stage 2: Final vote"));
        assert_eq!(StageNames::new("", "x"), Err(StageNameError::Empty));
        assert_eq!(StageNames::new("x", "  "), Err(StageNameError::Empty));
    }

    fn geography() -> Geography {
        Geography::new([
            Section {
                id: SectionId(10),
                district_id: DistrictId(1),
            },
            Section {
                id: SectionId(20),
                district_id: DistrictId(2),
            },
        ])
        .unwrap()
    }

    fn voter(id: u64, section: u64, district: u64) -> VoterAttributes {
        VoterAttributes {
            id: VoterId(id),
            birth_date: CivilDate::new(1990, 1, 1).unwrap(),
            sex: Sex::Male,
            district_id: DistrictId(district),
            section_id: SectionId(section),
            license_rank: None,
        }
    }

    fn position(id: u64, title: &str, scope: Scope, sort_order: i64) -> PlanPosition {
        PlanPosition {
            id: PositionId(id),
            title: title.to_owned(),
            scope,
            sort_order,
        }
    }

    #[test]
    fn plan_orders_positions_counts_registered_voters_and_uses_one_duration() {
        let voters = [voter(1, 10, 1), voter(2, 20, 2), voter(3, 10, 1)];
        let positions = [
            position(3, "Third", Scope::Section(SectionId(20)), 2),
            position(2, "Second", Scope::District(DistrictId(1)), 1),
            position(1, "First", Scope::National, 1),
        ];
        let plan = plan_sessions(&positions, &voters, &geography(), 90).unwrap();
        let titles: Vec<&str> = plan.iter().map(|row| row.title.as_str()).collect();
        assert_eq!(titles, ["First", "Second", "Third"]);
        let registered: Vec<u64> = plan.iter().map(|row| row.registered).collect();
        assert_eq!(registered, [3, 2, 1]);
        assert!(
            plan.iter()
                .all(|row| row.stage1_seconds == 90 && row.stage2_seconds == 90)
        );
    }

    #[test]
    fn plan_with_no_registered_voters_counts_zero() {
        let positions = [position(1, "Only", Scope::National, 0)];
        let plan = plan_sessions(&positions, &[], &geography(), 60).unwrap();
        assert_eq!(plan.len(), 1);
        assert_eq!(plan[0].registered, 0);
    }

    #[test]
    fn plan_refuses_a_duration_outside_the_range() {
        let positions = [position(1, "Only", Scope::National, 0)];
        for bad in [0, MIN_STAGE_SECONDS - 1, MAX_STAGE_SECONDS + 1] {
            assert_eq!(
                plan_sessions(&positions, &[], &geography(), bad),
                Err(PlanError::DurationOutOfRange)
            );
        }
        for good in [MIN_STAGE_SECONDS, MAX_STAGE_SECONDS] {
            assert!(plan_sessions(&positions, &[], &geography(), good).is_ok());
        }
    }

    fn ready_input() -> ReadinessInput {
        ReadinessInput {
            position_count: 2,
            roll_voters: 100,
            enrolled_voters: 80,
            pending_approvals: 0,
            has_public_key: true,
            has_signing_key: true,
            has_backup_recipient: true,
            startup_checks_ok: true,
        }
    }

    #[test]
    fn a_complete_election_has_nothing_missing() {
        assert!(missing_items(&ready_input()).is_empty());
    }

    #[test]
    fn each_gap_is_reported_once_in_checklist_order() {
        let nothing = ReadinessInput {
            position_count: 0,
            roll_voters: 0,
            enrolled_voters: 0,
            pending_approvals: 0,
            has_public_key: false,
            has_signing_key: false,
            has_backup_recipient: false,
            startup_checks_ok: false,
        };
        assert_eq!(
            missing_items(&nothing),
            [
                MissingItem::NoPositions,
                MissingItem::EmptyRoll,
                MissingItem::NoPublicKey,
                MissingItem::NoSigningKey,
                MissingItem::NoBackupRecipient,
                MissingItem::StartupChecksFailing,
            ]
        );
    }

    #[test]
    fn a_roll_without_enrollments_asks_for_enrollments() {
        let input = ReadinessInput {
            enrolled_voters: 0,
            ..ready_input()
        };
        assert_eq!(missing_items(&input), [MissingItem::NoEnrolledVoters]);
    }

    #[test]
    fn waiting_approvals_block_opening() {
        let input = ReadinessInput {
            pending_approvals: 3,
            ..ready_input()
        };
        assert_eq!(missing_items(&input), [MissingItem::PendingApprovals]);
    }

    #[test]
    fn missing_item_codes_and_descriptions_are_unique_and_not_empty() {
        let all = [
            MissingItem::NoPositions,
            MissingItem::EmptyRoll,
            MissingItem::NoEnrolledVoters,
            MissingItem::PendingApprovals,
            MissingItem::NoPublicKey,
            MissingItem::NoSigningKey,
            MissingItem::NoBackupRecipient,
            MissingItem::StartupChecksFailing,
        ];
        let codes: BTreeSet<&str> = all.iter().map(|item| item.as_str()).collect();
        let texts: BTreeSet<&str> = all.iter().map(|item| item.description()).collect();
        assert_eq!(codes.len(), all.len());
        assert_eq!(texts.len(), all.len());
        assert!(texts.iter().all(|text| !text.is_empty()));
    }
}
