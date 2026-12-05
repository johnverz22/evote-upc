//! Election domain values and pure scope/qualification rules.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DistrictId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SectionId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct VoterId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct PositionId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct NomineeId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DepartmentId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ElectionId(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Section {
    pub id: SectionId,
    pub district_id: DistrictId,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Geography {
    sections: BTreeMap<SectionId, DistrictId>,
}

impl Geography {
    pub fn new(sections: impl IntoIterator<Item = Section>) -> Result<Self, GeographyError> {
        let mut by_id = BTreeMap::new();
        for section in sections {
            if by_id.insert(section.id, section.district_id).is_some() {
                return Err(GeographyError::DuplicateSection(section.id));
            }
        }
        Ok(Self { sections: by_id })
    }

    pub fn district_for(&self, section_id: SectionId) -> Option<DistrictId> {
        self.sections.get(&section_id).copied()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GeographyError {
    DuplicateSection(SectionId),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    National,
    District(DistrictId),
    Section(SectionId),
}

impl Scope {
    /// Whether `child` is contained by this scope. Section membership is
    /// resolved through the election's immutable section-to-district map.
    pub fn contains_scope(self, child: Scope, geography: &Geography) -> bool {
        match (self, child) {
            (Scope::National, Scope::Section(section)) => geography.district_for(section).is_some(),
            (Scope::National, _) => true,
            (Scope::District(parent), Scope::District(child)) => parent == child,
            (Scope::District(_), Scope::National) => false,
            (Scope::District(parent), Scope::Section(section)) => {
                geography.district_for(section) == Some(parent)
            }
            (Scope::Section(parent), Scope::Section(child)) => parent == child,
            (Scope::Section(_), Scope::National | Scope::District(_)) => false,
        }
    }

    pub fn contains_voter(self, voter: &VoterAttributes, geography: &Geography) -> bool {
        let section_district = geography.district_for(voter.section_id);
        if section_district != Some(voter.district_id) {
            return false;
        }
        match self {
            Scope::National => true,
            Scope::District(district) => voter.district_id == district,
            Scope::Section(section) => voter.section_id == section,
        }
    }
}

pub fn registered_voter_count(
    scope: Scope,
    voters: &[VoterAttributes],
    geography: &Geography,
) -> u64 {
    voters
        .iter()
        .filter(|voter| scope.contains_voter(voter, geography))
        .count()
        .try_into()
        .expect("voter count fits in u64")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CivilDate {
    year: u16,
    month: u8,
    day: u8,
}

impl CivilDate {
    pub fn new(year: u16, month: u8, day: u8) -> Option<Self> {
        if year == 0 || year > 9999 {
            return None;
        }
        let max_day = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if is_leap_year(year) => 29,
            2 => 28,
            _ => return None,
        };
        (day != 0 && day <= max_day).then_some(Self { year, month, day })
    }

    pub fn age_on(self, election_date: Self) -> Option<u16> {
        if self > election_date {
            return None;
        }
        let birthday = if self.month == 2 && self.day == 29 && !is_leap_year(election_date.year) {
            (2, 28)
        } else {
            (self.month, self.day)
        };
        let had_birthday = (election_date.month, election_date.day) >= birthday;
        Some(election_date.year - self.year - u16::from(!had_birthday))
    }

    pub fn year(self) -> u16 {
        self.year
    }
    pub fn month(self) -> u8 {
        self.month
    }
    pub fn day(self) -> u8 {
        self.day
    }
}

fn is_leap_year(year: u16) -> bool {
    year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400))
}

impl Ord for CivilDate {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.year, self.month, self.day).cmp(&(other.year, other.month, other.day))
    }
}

impl PartialOrd for CivilDate {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sex {
    Male,
    Female,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VoterAttributes {
    pub id: VoterId,
    pub birth_date: CivilDate,
    pub sex: Sex,
    pub district_id: DistrictId,
    pub section_id: SectionId,
    /// Rank from the election's ordered license-level list; `None` means no
    /// license level is recorded.
    pub license_rank: Option<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SexRule {
    Any,
    FemaleOnly,
    MaleOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NomineeRules {
    pub minimum_license_rank: Option<u32>,
    pub minimum_age: Option<u16>,
    pub maximum_age: Option<u16>,
    pub sex: SexRule,
}

impl Default for NomineeRules {
    fn default() -> Self {
        Self {
            minimum_license_rank: None,
            minimum_age: None,
            maximum_age: None,
            sex: SexRule::Any,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QualificationReason {
    InvalidAgeRange { minimum: u16, maximum: u16 },
    MissingLicenseLevel,
    LicenseRankTooLow { required: u32, actual: u32 },
    BirthDateAfterElection,
    YoungerThanMinimum { required: u16, actual: u16 },
    OlderThanMaximum { maximum: u16, actual: u16 },
    SexDoesNotMatch,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Qualification {
    pub qualified: bool,
    pub reasons: Vec<QualificationReason>,
}

pub fn qualify_voter(
    voter: &VoterAttributes,
    rules: NomineeRules,
    election_date: CivilDate,
) -> Qualification {
    let mut reasons = Vec::new();

    if let Some(required) = rules.minimum_license_rank {
        match voter.license_rank {
            None => reasons.push(QualificationReason::MissingLicenseLevel),
            Some(actual) if actual < required => {
                reasons.push(QualificationReason::LicenseRankTooLow { required, actual });
            }
            Some(_) => {}
        }
    }

    let valid_age_range = !matches!(
        (rules.minimum_age, rules.maximum_age),
        (Some(minimum), Some(maximum)) if minimum > maximum
    );
    if let (Some(minimum), Some(maximum)) = (rules.minimum_age, rules.maximum_age)
        && minimum > maximum
    {
        reasons.push(QualificationReason::InvalidAgeRange { minimum, maximum });
    }
    if valid_age_range {
        match voter.birth_date.age_on(election_date) {
            None => reasons.push(QualificationReason::BirthDateAfterElection),
            Some(actual) => {
                if let Some(required) = rules.minimum_age
                    && actual < required
                {
                    reasons.push(QualificationReason::YoungerThanMinimum { required, actual });
                }
                if let Some(maximum) = rules.maximum_age
                    && actual > maximum
                {
                    reasons.push(QualificationReason::OlderThanMaximum { maximum, actual });
                }
            }
        }
    }

    if !matches!(
        (rules.sex, voter.sex),
        (SexRule::Any, _) | (SexRule::FemaleOnly, Sex::Female) | (SexRule::MaleOnly, Sex::Male)
    ) {
        reasons.push(QualificationReason::SexDoesNotMatch);
    }

    Qualification {
        qualified: reasons.is_empty(),
        reasons,
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NomineePerson {
    RollVoter(VoterAttributes),
    OutsidePerson { name: String, note: Option<String> },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Nominee {
    pub id: NomineeId,
    pub person: NomineePerson,
}

impl Nominee {
    /// Outside people are explicitly exempt from roll-voter qualification.
    pub fn qualification(
        &self,
        rules: NomineeRules,
        election_date: CivilDate,
    ) -> Option<Qualification> {
        match &self.person {
            NomineePerson::RollVoter(voter) => Some(qualify_voter(voter, rules, election_date)),
            NomineePerson::OutsidePerson { .. } => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Position {
    pub id: PositionId,
    pub department_id: DepartmentId,
    pub title: String,
    pub scope: Scope,
    pub election_date: CivilDate,
    pub nominee_rules: NomineeRules,
    pub round: u32,
    pub vacated_from: Option<PositionId>,
    pub excluded_previous_holder: Option<NomineeId>,
}

impl Position {
    pub fn allows_nominee(&self, nominee_id: NomineeId) -> bool {
        self.excluded_previous_holder != Some(nominee_id)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ElectionEvent {
    pub id: ElectionId,
    pub date: CivilDate,
    pub scope: Scope,
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn date(year: u16, month: u8, day: u8) -> CivilDate {
        CivilDate::new(year, month, day).unwrap()
    }

    fn voter(id: u64, section: u64, district: u64) -> VoterAttributes {
        VoterAttributes {
            id: VoterId(id),
            birth_date: date(2000, 1, 1),
            sex: Sex::Female,
            district_id: DistrictId(district),
            section_id: SectionId(section),
            license_rank: Some(2),
        }
    }

    #[test]
    fn scope_containment_handles_national_district_and_section() {
        let geo = Geography::new([
            Section {
                id: SectionId(10),
                district_id: DistrictId(1),
            },
            Section {
                id: SectionId(20),
                district_id: DistrictId(2),
            },
        ])
        .unwrap();
        assert!(Scope::National.contains_scope(Scope::Section(SectionId(20)), &geo));
        assert!(Scope::District(DistrictId(1)).contains_scope(Scope::Section(SectionId(10)), &geo));
        assert!(
            !Scope::District(DistrictId(1)).contains_scope(Scope::District(DistrictId(2)), &geo)
        );
        assert!(!Scope::Section(SectionId(10)).contains_scope(Scope::National, &geo));
    }

    proptest! {
        #[test]
        fn district_scope_contains_only_sections_in_that_district(
            district in 1u64..1000,
            section in 1u64..1000,
            other_district in 1001u64..2000,
        ) {
            let geo = Geography::new([Section { id: SectionId(section), district_id: DistrictId(district) }]).unwrap();
            prop_assert!(Scope::District(DistrictId(district)).contains_scope(Scope::Section(SectionId(section)), &geo));
            let other_geo = Geography::new([Section { id: SectionId(section), district_id: DistrictId(other_district) }]).unwrap();
            prop_assert!(!Scope::District(DistrictId(district)).contains_scope(Scope::Section(SectionId(section)), &other_geo));
        }
    }

    #[test]
    fn voter_scope_filters_by_location_and_rejects_inconsistent_roll_rows() {
        let geo = Geography::new([
            Section {
                id: SectionId(10),
                district_id: DistrictId(1),
            },
            Section {
                id: SectionId(20),
                district_id: DistrictId(2),
            },
        ])
        .unwrap();
        let voters = [voter(1, 10, 1), voter(2, 20, 2), voter(3, 10, 2)];
        assert_eq!(registered_voter_count(Scope::National, &voters, &geo), 2);
        assert_eq!(
            registered_voter_count(Scope::District(DistrictId(2)), &voters, &geo),
            1
        );
        assert_eq!(
            registered_voter_count(Scope::Section(SectionId(10)), &voters, &geo),
            1
        );
    }

    #[test]
    fn age_uses_election_date_and_validates_leap_days() {
        let born = date(2004, 2, 29);
        assert_eq!(born.age_on(date(2024, 2, 28)), Some(19));
        assert_eq!(born.age_on(date(2024, 2, 29)), Some(20));
        assert_eq!(born.age_on(date(2024, 3, 1)), Some(20));
        assert_eq!(born.age_on(date(2023, 2, 27)), Some(18));
        assert_eq!(born.age_on(date(2023, 2, 28)), Some(19));
        assert_eq!(CivilDate::new(2023, 2, 29), None);
        assert_eq!(CivilDate::new(10000, 1, 1), None);
        assert_eq!(born.age_on(date(2000, 1, 1)), None);
    }

    #[test]
    fn qualification_reports_each_failed_requirement() {
        let candidate = VoterAttributes {
            id: VoterId(1),
            birth_date: date(2005, 12, 5),
            sex: Sex::Male,
            district_id: DistrictId(1),
            section_id: SectionId(1),
            license_rank: None,
        };
        let result = qualify_voter(
            &candidate,
            NomineeRules {
                minimum_license_rank: Some(3),
                minimum_age: Some(21),
                maximum_age: Some(30),
                sex: SexRule::FemaleOnly,
            },
            date(2026, 12, 4),
        );
        assert_eq!(
            result.reasons,
            vec![
                QualificationReason::MissingLicenseLevel,
                QualificationReason::YoungerThanMinimum {
                    required: 21,
                    actual: 20
                },
                QualificationReason::SexDoesNotMatch,
            ]
        );
    }

    #[test]
    fn qualification_fails_closed_for_invalid_age_range() {
        let candidate = voter(1, 1, 1);
        let result = qualify_voter(
            &candidate,
            NomineeRules {
                minimum_license_rank: None,
                minimum_age: Some(40),
                maximum_age: Some(30),
                sex: SexRule::Any,
            },
            date(2026, 12, 4),
        );
        assert_eq!(
            result.reasons,
            vec![QualificationReason::InvalidAgeRange {
                minimum: 40,
                maximum: 30,
            }]
        );
    }

    #[test]
    fn outside_nominees_have_no_roll_qualification() {
        let nominee = Nominee {
            id: NomineeId(8),
            person: NomineePerson::OutsidePerson {
                name: "Outside nominee".into(),
                note: None,
            },
        };
        assert_eq!(
            nominee.qualification(NomineeRules::default(), date(2026, 1, 1)),
            None
        );
    }
}
