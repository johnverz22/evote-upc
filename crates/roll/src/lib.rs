//! Domain and file-format support for the voter roll.
//!
//! Importers and the reception form share [`validate_voter`]. This crate stays
//! independent of SQLite so the same preview rules can be used by either path.

use std::collections::{BTreeMap, HashMap, HashSet};

/// The stable column order used by CSV and Excel roll files.
pub const ROLL_COLUMNS: [&str; 9] = [
    "first_name",
    "middle_name",
    "last_name",
    "license_number",
    "birth_date",
    "sex",
    "district",
    "section",
    "license_level",
];

/// Managed reference data used to validate one roll record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReferenceData {
    /// District names, compared after trimming and case folding.
    pub districts: Vec<String>,
    /// `(district name, section name)` pairs.
    pub sections: Vec<(String, String)>,
    /// Managed license level names.
    pub license_levels: Vec<String>,
}

/// A human-readable voter row. References are names so file rows and form
/// submissions use the same validation path; the store resolves them to IDs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Voter {
    pub first_name: String,
    pub middle_name: Option<String>,
    pub last_name: String,
    pub license_number: String,
    pub birth_date: String,
    pub sex: String,
    pub district: String,
    pub section: String,
    pub license_level: Option<String>,
}

/// A field-specific validation failure suitable for display beside a form row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: &'static str,
    pub reason: &'static str,
}

/// Validate a row from either an import file or the reception form.
pub fn validate_voter(voter: &Voter, references: &ReferenceData) -> Vec<FieldError> {
    let mut errors = Vec::new();
    required(&mut errors, "first_name", &voter.first_name);
    required(&mut errors, "last_name", &voter.last_name);
    required(&mut errors, "license_number", &voter.license_number);
    if !valid_iso_date(&voter.birth_date) {
        errors.push(FieldError {
            field: "birth_date",
            reason: "must be a valid date in YYYY-MM-DD format",
        });
    }
    if !matches!(voter.sex.trim(), "M" | "F") {
        errors.push(FieldError {
            field: "sex",
            reason: "must be M or F",
        });
    }
    if !contains(&references.districts, &voter.district) {
        errors.push(FieldError {
            field: "district",
            reason: "district is not in the managed list",
        });
    }
    if !references
        .sections
        .iter()
        .any(|(district, section)| same(district, &voter.district) && same(section, &voter.section))
    {
        errors.push(FieldError {
            field: "section",
            reason: "section does not belong to the selected district",
        });
    }
    if let Some(level) = voter
        .license_level
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        && !contains(&references.license_levels, level)
    {
        errors.push(FieldError {
            field: "license_level",
            reason: "license level is not in the managed list",
        });
    }
    errors
}

fn required(errors: &mut Vec<FieldError>, field: &'static str, value: &str) {
    if value.trim().is_empty() {
        errors.push(FieldError {
            field,
            reason: "is required",
        });
    }
}

fn same(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}
fn contains(values: &[String], candidate: &str) -> bool {
    values.iter().any(|value| same(value, candidate))
}

pub fn valid_iso_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    if bytes
        .iter()
        .enumerate()
        .any(|(index, byte)| !matches!(index, 4 | 7) && !byte.is_ascii_digit())
    {
        return false;
    }
    let parse = |range: std::ops::Range<usize>| value[range].parse::<u32>().ok();
    let (Some(year), Some(month), Some(day)) = (parse(0..4), parse(5..7), parse(8..10)) else {
        return false;
    };
    if year == 0 || !(1..=12).contains(&month) {
        return false;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (1..=days).contains(&day)
}

/// Current roll values keyed by normalized license number.
pub type ExistingRoll = HashMap<String, Voter>;

/// Classification in an import preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowStatus {
    New,
    Changed,
    Unchanged,
    Rejected,
}

/// One preview result, preserving its source row number (header is row 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewRow {
    pub source_row: usize,
    pub voter: Voter,
    pub status: RowStatus,
    pub reasons: Vec<String>,
}

/// Classify imported rows without changing the roll. Duplicate licenses in a
/// single file reject every occurrence, avoiding order-dependent outcomes.
pub fn preview_import(
    rows: impl IntoIterator<Item = (usize, Voter)>,
    existing: &ExistingRoll,
    references: &ReferenceData,
    update_matches: bool,
) -> Vec<PreviewRow> {
    let rows: Vec<_> = rows.into_iter().collect();
    let mut counts = HashMap::<String, usize>::new();
    for (_, voter) in &rows {
        *counts
            .entry(normalize_license(&voter.license_number))
            .or_default() += 1;
    }
    rows.into_iter()
        .map(|(source_row, voter)| {
            let key = normalize_license(&voter.license_number);
            let mut reasons: Vec<String> = validate_voter(&voter, references)
                .into_iter()
                .map(|error| format!("{}: {}", error.field, error.reason))
                .collect();
            if counts.get(&key).copied().unwrap_or_default() > 1 {
                reasons.push("license_number: duplicated within this file".into());
            }
            let current = existing.get(&key);
            let status = if !reasons.is_empty() {
                RowStatus::Rejected
            } else if let Some(current) = current {
                if current == &voter {
                    RowStatus::Unchanged
                } else if update_matches {
                    RowStatus::Changed
                } else {
                    reasons.push(
                        "license_number: already exists; enable update matches to replace it"
                            .into(),
                    );
                    RowStatus::Rejected
                }
            } else {
                RowStatus::New
            };
            PreviewRow {
                source_row,
                voter,
                status,
                reasons,
            }
        })
        .collect()
}

/// A deterministic license key for duplicate detection and lookup.
pub fn normalize_license(value: &str) -> String {
    value.trim().to_ascii_uppercase()
}

/// The key used to match what a voter types against the roll: upper case with
/// dashes and white space removed, so "ab-123", "AB123" and "AB 123" are one
/// license. Stored license numbers keep their dashes; only matching uses this.
pub fn license_match_key(value: &str) -> String {
    value
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .collect::<String>()
        .to_ascii_uppercase()
}

/// Reads a birth date typed as `YYYYMMDD` or `YYYY-MM-DD` (white space ignored)
/// and returns it as `YYYY-MM-DD`, or `None` when it is not a real date.
pub fn parse_birth_date_input(value: &str) -> Option<String> {
    let digits: String = value
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .collect();
    if digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let iso = format!("{}-{}-{}", &digits[0..4], &digits[4..6], &digits[6..8]);
    valid_iso_date(&iso).then_some(iso)
}

/// Result of validating a proposed reference-data edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReferenceEditError {
    EmptyName,
    DuplicateName,
    InUse,
}

/// Validate a license-level removal. Callers must provide the authoritative
/// usage count from voters and positions; any use prevents removal.
pub fn validate_level_removal(name: &str, usage_count: usize) -> Result<(), ReferenceEditError> {
    if name.trim().is_empty() {
        return Err(ReferenceEditError::EmptyName);
    }
    if usage_count > 0 {
        return Err(ReferenceEditError::InUse);
    }
    Ok(())
}

/// Validate uniqueness when adding or renaming a managed name.
pub fn validate_managed_name(name: &str, other_names: &[String]) -> Result<(), ReferenceEditError> {
    if name.trim().is_empty() {
        return Err(ReferenceEditError::EmptyName);
    }
    if contains(other_names, name) {
        return Err(ReferenceEditError::DuplicateName);
    }
    Ok(())
}

/// Serialize rows to the project CSV format, including the header.
pub fn export_csv(rows: &[Voter]) -> String {
    let mut output = String::from(
        "first_name,middle_name,last_name,license_number,birth_date,sex,district,section,license_level\n",
    );
    for voter in rows {
        let values = [
            voter.first_name.as_str(),
            voter.middle_name.as_deref().unwrap_or(""),
            voter.last_name.as_str(),
            voter.license_number.as_str(),
            voter.birth_date.as_str(),
            voter.sex.as_str(),
            voter.district.as_str(),
            voter.section.as_str(),
            voter.license_level.as_deref().unwrap_or(""),
        ];
        output.push_str(&values.map(csv_cell).join(","));
        output.push('\n');
    }
    output
}

fn csv_cell(value: &str) -> String {
    if value
        .chars()
        .any(|ch| matches!(ch, ',' | '"' | '\n' | '\r'))
    {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

/// Parse CSV rows with quoted fields and escaped quotes. The returned row
/// numbers are one-based physical line numbers, including the header.
pub fn read_csv(input: &str) -> Result<Vec<(usize, Voter)>, CsvError> {
    let records = parse_csv(input)?;
    let Some((_, header)) = records.first() else {
        return Err(CsvError::MissingHeader);
    };
    let normalized: Vec<_> = header
        .iter()
        .map(|value| value.trim().to_ascii_lowercase())
        .collect();
    if normalized != ROLL_COLUMNS {
        return Err(CsvError::InvalidHeader);
    }
    let mut rows = Vec::new();
    for (row_number, cells) in records.into_iter().skip(1) {
        if cells.len() != ROLL_COLUMNS.len() {
            return Err(CsvError::ColumnCount { row: row_number });
        }
        rows.push((
            row_number,
            Voter {
                first_name: cells[0].clone(),
                middle_name: optional(&cells[1]),
                last_name: cells[2].clone(),
                license_number: cells[3].clone(),
                birth_date: cells[4].clone(),
                sex: cells[5].clone(),
                district: cells[6].clone(),
                section: cells[7].clone(),
                license_level: optional(&cells[8]),
            },
        ));
    }
    Ok(rows)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CsvError {
    MissingHeader,
    InvalidHeader,
    ColumnCount { row: usize },
    Malformed,
}
fn optional(value: &str) -> Option<String> {
    (!value.trim().is_empty()).then(|| value.trim().to_owned())
}

/// Produce a workbook containing the project roll template. Cell values are
/// written as text so ISO birth dates and license numbers survive Excel's
/// automatic number and date coercions.
pub fn excel_template() -> Result<Vec<u8>, ExcelError> {
    use rust_xlsxwriter::Workbook;

    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.set_name("Roll").map_err(|_| ExcelError::Workbook)?;
    for (column, name) in ROLL_COLUMNS.iter().enumerate() {
        sheet
            .write_string(0, column as u16, *name)
            .map_err(|_| ExcelError::Workbook)?;
    }
    workbook.save_to_buffer().map_err(|_| ExcelError::Workbook)
}

/// Read the first worksheet of a roll workbook. The first row must match the
/// same exact header used by CSV files.
pub fn read_excel(input: &[u8]) -> Result<Vec<(usize, Voter)>, ExcelError> {
    use calamine::{Reader, Xlsx, open_workbook_from_rs};
    use std::io::Cursor;

    let mut workbook: Xlsx<_> =
        open_workbook_from_rs(Cursor::new(input)).map_err(|_| ExcelError::Malformed)?;
    let range = workbook
        .worksheet_range_at(0)
        .ok_or(ExcelError::MissingSheet)?
        .map_err(|_| ExcelError::Malformed)?;
    let mut rows = range.rows();
    let header = rows.next().ok_or(ExcelError::MissingHeader)?;
    let normalized: Vec<String> = header
        .iter()
        .map(|cell| cell.to_string().trim().to_ascii_lowercase())
        .collect();
    if normalized.iter().map(String::as_str).collect::<Vec<_>>() != ROLL_COLUMNS {
        return Err(ExcelError::InvalidHeader);
    }

    let mut result = Vec::new();
    for (index, row) in rows.enumerate() {
        let row_number = index + 2;
        if row.iter().all(|cell| cell.to_string().trim().is_empty()) {
            continue;
        }
        if row.len() > ROLL_COLUMNS.len() {
            return Err(ExcelError::ColumnCount { row: row_number });
        }
        let cells: Vec<String> = (0..ROLL_COLUMNS.len())
            .map(|column| row.get(column).map(ToString::to_string).unwrap_or_default())
            .collect();
        result.push((
            row_number,
            Voter {
                first_name: cells[0].clone(),
                middle_name: optional(&cells[1]),
                last_name: cells[2].clone(),
                license_number: cells[3].clone(),
                birth_date: cells[4].clone(),
                sex: cells[5].clone(),
                district: cells[6].clone(),
                section: cells[7].clone(),
                license_level: optional(&cells[8]),
            },
        ));
    }
    Ok(result)
}

/// Export a roll as an Excel workbook using the same template columns.
pub fn export_excel(rows: &[Voter]) -> Result<Vec<u8>, ExcelError> {
    use rust_xlsxwriter::Workbook;

    let mut workbook = Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.set_name("Roll").map_err(|_| ExcelError::Workbook)?;
    for (column, name) in ROLL_COLUMNS.iter().enumerate() {
        sheet
            .write_string(0, column as u16, *name)
            .map_err(|_| ExcelError::Workbook)?;
    }
    for (row, voter) in rows.iter().enumerate() {
        let values = [
            voter.first_name.as_str(),
            voter.middle_name.as_deref().unwrap_or(""),
            voter.last_name.as_str(),
            voter.license_number.as_str(),
            voter.birth_date.as_str(),
            voter.sex.as_str(),
            voter.district.as_str(),
            voter.section.as_str(),
            voter.license_level.as_deref().unwrap_or(""),
        ];
        for (column, value) in values.iter().enumerate() {
            sheet
                .write_string((row + 1) as u32, column as u16, *value)
                .map_err(|_| ExcelError::Workbook)?;
        }
    }
    workbook.save_to_buffer().map_err(|_| ExcelError::Workbook)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExcelError {
    Malformed,
    MissingSheet,
    MissingHeader,
    InvalidHeader,
    ColumnCount { row: usize },
    Workbook,
}

fn parse_csv(input: &str) -> Result<Vec<(usize, Vec<String>)>, CsvError> {
    #[derive(Clone, Copy)]
    enum State {
        Start,
        Unquoted,
        Quoted,
        AfterQuote,
    }

    let mut records = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut chars = input.chars().peekable();
    let mut state = State::Start;
    let mut physical_line = 1usize;
    let mut record_line = 1usize;
    while let Some(ch) = chars.next() {
        match (state, ch) {
            (State::Start, '"') => state = State::Quoted,
            (State::Quoted, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            (State::Quoted, '"') => state = State::AfterQuote,
            (State::Start | State::Unquoted, ',') | (State::AfterQuote, ',') => {
                row.push(std::mem::take(&mut cell));
                state = State::Start;
            }
            (State::Start | State::Unquoted | State::AfterQuote, '\n') => {
                row.push(std::mem::take(&mut cell));
                if !(row.len() == 1 && row[0].is_empty()) {
                    records.push((record_line, std::mem::take(&mut row)));
                } else {
                    row.clear();
                }
                physical_line += 1;
                record_line = physical_line;
                state = State::Start;
            }
            (State::Start | State::Unquoted | State::AfterQuote, '\r')
                if chars.peek() == Some(&'\n') => {}
            (State::Start | State::Unquoted | State::AfterQuote, '\r') => {
                row.push(std::mem::take(&mut cell));
                records.push((record_line, std::mem::take(&mut row)));
                physical_line += 1;
                record_line = physical_line;
                state = State::Start;
            }
            (State::Start, ch) => {
                cell.push(ch);
                state = State::Unquoted;
            }
            (State::Unquoted, '"') => return Err(CsvError::Malformed),
            (State::Unquoted, ch) => cell.push(ch),
            (State::Quoted, '\n') => {
                cell.push(ch);
                physical_line += 1;
            }
            (State::Quoted, ch) => cell.push(ch),
            (State::AfterQuote, _) => return Err(CsvError::Malformed),
        }
    }
    if matches!(state, State::Quoted) {
        return Err(CsvError::Malformed);
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        records.push((record_line, row));
    }
    Ok(records)
}

/// Build a stable SHA-256 digest of the canonical exported roll bytes.
/// Call only while the writer owns a consistent snapshot during election opening.
pub fn roll_hash(rows: &[Voter]) -> String {
    // Domain-separated deterministic FNV-free hash is deliberately not used:
    // a real cryptographic hash comes from the project's established crate.
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"evote-roll-v1\0");
    let mut canonical_rows = rows.to_vec();
    canonical_rows.sort_by_key(|voter| normalize_license(&voter.license_number));
    hash.update(export_csv(&canonical_rows).as_bytes());
    format!("{:x}", hash.finalize())
}

/// Ensure reference names have no duplicates after normalization.
pub fn duplicate_names(values: &[String]) -> BTreeMap<String, usize> {
    let mut seen = HashSet::new();
    let mut duplicates = BTreeMap::new();
    for value in values {
        let key = value.trim().to_ascii_lowercase();
        if !seen.insert(key.clone()) {
            *duplicates.entry(key).or_insert(1) += 1;
        }
    }
    duplicates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn license_match_key_ignores_dashes_spaces_and_case() {
        for typed in ["ab-123", "AB123", " ab 123 ", "A-B-1-2-3"] {
            assert_eq!(license_match_key(typed), "AB123");
        }
        assert_eq!(license_match_key("- -"), "");
    }

    #[test]
    fn birth_date_input_accepts_both_forms_and_rejects_the_rest() {
        assert_eq!(
            parse_birth_date_input("19900115"),
            Some("1990-01-15".into())
        );
        assert_eq!(
            parse_birth_date_input(" 1990-01-15 "),
            Some("1990-01-15".into())
        );
        assert_eq!(
            parse_birth_date_input("1990 01 15"),
            Some("1990-01-15".into())
        );
        for bad in [
            "",
            "1990115",
            "199001155",
            "19901301",
            "19900230",
            "abcdefgh",
            "1990/01/15",
        ] {
            assert_eq!(parse_birth_date_input(bad), None, "{bad}");
        }
    }
    fn refs() -> ReferenceData {
        ReferenceData {
            districts: vec!["North".into()],
            sections: vec![("North".into(), "One".into())],
            license_levels: vec!["Local".into()],
        }
    }
    fn voter() -> Voter {
        Voter {
            first_name: "Ada".into(),
            middle_name: None,
            last_name: "Lovelace".into(),
            license_number: "A-1".into(),
            birth_date: "1980-02-29".into(),
            sex: "F".into(),
            district: "north".into(),
            section: "ONE".into(),
            license_level: None,
        }
    }

    #[test]
    fn validates_calendar_date_and_references() {
        assert!(validate_voter(&voter(), &refs()).is_empty());
        let mut bad = voter();
        bad.birth_date = "1900-02-29".into();
        assert_eq!(validate_voter(&bad, &refs())[0].field, "birth_date");
    }
    #[test]
    fn import_preview_classifies_and_rejects_duplicates() {
        let existing = ExistingRoll::from([(normalize_license("a-1"), voter())]);
        let mut changed = voter();
        changed.first_name = "Grace".into();
        let unchanged = preview_import([(2, voter())], &existing, &refs(), true);
        assert_eq!(unchanged[0].status, RowStatus::Unchanged);

        let duplicates = preview_import(
            [(3, changed.clone()), (4, changed)],
            &existing,
            &refs(),
            true,
        );
        assert_eq!(duplicates[0].status, RowStatus::Rejected);
        assert_eq!(duplicates[1].status, RowStatus::Rejected);

        let mut bad = voter();
        bad.birth_date = "1900-02-29".into();
        let invalid = preview_import([(5, bad)], &ExistingRoll::new(), &refs(), false);
        assert_eq!(invalid[0].status, RowStatus::Rejected);
        assert!(invalid[0].reasons[0].contains("birth_date:"));
    }
    #[test]
    fn csv_round_trip_escapes_fields() {
        let mut source = voter();
        source.first_name = "Ada, \"Countess\"".into();
        let bytes = export_csv(&[source.clone()]);
        assert_eq!(read_csv(&bytes).unwrap()[0].1, source);
    }

    #[test]
    fn csv_parser_rejects_quotes_inside_unquoted_cells() {
        assert_eq!(parse_csv("a\"b,c\n"), Err(CsvError::Malformed));
    }
    #[test]
    fn hash_is_stable_and_order_independent() {
        let a = voter();
        let mut b = a.clone();
        b.license_number = "B-2".into();
        let single = roll_hash(std::slice::from_ref(&a));
        assert_eq!(single, roll_hash(std::slice::from_ref(&a)));
        assert_eq!(
            roll_hash(&[a.clone(), b.clone()]),
            roll_hash(&[b.clone(), a])
        );
        assert_ne!(roll_hash(&[voter(), b.clone()]), roll_hash(&[b]));
    }
    #[test]
    fn managed_levels_cannot_be_removed_when_referenced() {
        assert_eq!(
            validate_level_removal("Local", 1),
            Err(ReferenceEditError::InUse)
        );
    }

    #[test]
    fn excel_template_round_trips_rows_as_text() {
        let bytes = export_excel(&[voter()]).unwrap();
        assert_eq!(read_excel(&bytes).unwrap(), vec![(2, voter())]);
        assert!(read_excel(&excel_template().unwrap()).unwrap().is_empty());
    }
}
