//! Published results as the public sees them (`docs/implementation-tasks.md`
//! M7.5, M7 decision 13).
//!
//! Everything here is built from [`store::PublishedResult`], which only
//! exists for a tally the operator has published. Nothing in this file reads
//! a tally that is unpublished, and nothing holds a ballot, a voter or a key:
//! only candidate names, counts and the winner. The same value feeds the
//! `result` block of the live state and `/api/results`.

use election_core::domain::NomineeId;
use election_core::session::Stage;
use store::PublishedResult;

use crate::publish::parse_counts;

/// One published position session, ready to show.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublicResult {
    /// The position session; the display reloads when this changes.
    pub session_id: i64,
    pub position_id: i64,
    pub election: String,
    pub title: String,
    pub stage: Stage,
    /// Candidate name and votes, most votes first, ties in nominee id order.
    pub rows: Vec<(String, u64)>,
    pub abstain: u64,
    pub invalid: u64,
    /// Private operator context; never serialized into public state or markup.
    pub registered: Option<u64>,
    /// The winner this session decided, if any.
    pub winner: Option<String>,
    /// The election's stage names, for the label shown with the stage number.
    pub stage_names: election_core::setup::StageNames,
}

impl PublicResult {
    /// Builds the public view of a published tally. `None` when the stored
    /// counts cannot be read: a result that cannot be shown whole is not shown.
    #[must_use]
    pub fn from_published(published: &PublishedResult) -> Option<Self> {
        let counts = parse_counts(&published.counts_json).ok()?;
        let mut rows: Vec<(String, u64)> = Vec::new();
        for (id, name) in &published.nominees {
            let Ok(id) = u64::try_from(*id) else {
                continue;
            };
            // A stage 2 tally lists only the approved candidates.
            if let Some(votes) = counts.votes.get(&NomineeId(id)) {
                rows.push((name.clone(), *votes));
            }
        }
        // Stable: equal votes keep nominee id order.
        rows.sort_by_key(|row| std::cmp::Reverse(row.1));
        Some(Self {
            session_id: published.session_id,
            position_id: published.position_id,
            election: published.election_name.clone(),
            title: published.position_title.clone(),
            stage: published.stage,
            rows,
            abstain: counts.abstain,
            invalid: counts.invalid,
            registered: None,
            winner: published.winner.as_ref().map(|(_, name, _)| name.clone()),
            stage_names: election_core::setup::StageNames::defaults(),
        })
    }

    /// The same result with the election's own stage names.
    #[must_use]
    pub fn with_stage_names(mut self, stage_names: election_core::setup::StageNames) -> Self {
        self.stage_names = stage_names;
        self
    }

    /// This result's stage with its name, for example "Stage 1: Nomination".
    fn stage_label(&self) -> String {
        self.stage_names.label_for(self.stage)
    }

    fn stage_number(&self) -> u8 {
        match self.stage {
            Stage::One => 1,
            Stage::Two => 2,
        }
    }
}

/// Reads every published tally as a public result, oldest first. A tally
/// whose counts cannot be read is left out.
///
/// # Errors
///
/// Fails if the database cannot be read.
pub async fn load_all(store: &store::Store) -> Result<Vec<PublicResult>, store::StoreError> {
    let published = store.published_results().await?;
    let mut names: std::collections::BTreeMap<i64, election_core::setup::StageNames> =
        std::collections::BTreeMap::new();
    let mut results = Vec::with_capacity(published.len());
    for item in &published {
        let Some(result) = PublicResult::from_published(item) else {
            continue;
        };
        let stage_names = match names.entry(item.election_id) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.get().clone(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let found = store
                    .stage_names(item.election_id)
                    .await?
                    .unwrap_or_default();
                entry.insert(found).clone()
            }
        };
        results.push(result.with_stage_names(stage_names));
    }
    Ok(results)
}

fn json_string(text: &str) -> String {
    crate::live::json_string(text)
}

/// The `result` block of the public state: an exact allow-list of keys.
#[must_use]
pub fn result_json(result: &PublicResult) -> String {
    let winner = result
        .winner
        .as_deref()
        .map_or_else(|| "null".to_owned(), json_string);
    let rows = result
        .rows
        .iter()
        .map(|(name, votes)| format!("{{\"name\":{},\"votes\":{votes}}}", json_string(name)))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"id\":{},\"position_title\":{},\"stage\":{},\"stage_label\":{},\"winner\":{winner},\
         \"candidates\":[{rows}],\"abstain\":{},\"invalid\":{}}}",
        result.session_id,
        json_string(&result.title),
        result.stage_number(),
        json_string(&result.stage_label()),
        result.abstain,
        result.invalid,
    )
}

#[cfg(test)]
mod tests {
    use super::{PublicResult, result_json};
    use election_core::session::Stage;
    use store::PublishedResult;

    fn published(counts: &str, stage: Stage) -> PublishedResult {
        PublishedResult {
            session_id: 7,
            position_id: 3,
            election_id: 1,
            election_name: "Test".to_owned(),
            position_title: "President".to_owned(),
            stage,
            counts_json: counts.to_owned(),
            merkle_root: "ab".repeat(32),
            published_at: "2026-12-07T01:00:00.000Z".to_owned(),
            nominees: vec![
                (1, "Ana".to_owned()),
                (2, "Ben".to_owned()),
                (3, "Cy".to_owned()),
            ],
            winner: None,
        }
    }

    #[test]
    fn rows_are_most_votes_first_with_ties_in_nominee_order() {
        let mut p = published(r#"{"1":2,"2":5,"3":2,"abstain":1,"invalid":4}"#, Stage::One);
        p.winner = Some((2, "Ben".to_owned(), "stage1_two_thirds".to_owned()));
        let r = PublicResult::from_published(&p).unwrap();
        assert_eq!(
            r.rows,
            vec![
                ("Ben".to_owned(), 5),
                ("Ana".to_owned(), 2),
                ("Cy".to_owned(), 2)
            ]
        );
        assert_eq!((r.abstain, r.invalid), (1, 4));
        assert_eq!(r.winner.as_deref(), Some("Ben"));
    }

    #[test]
    fn a_stage_two_result_lists_only_the_counted_candidates() {
        let p = published(r#"{"1":3,"3":4,"abstain":0,"invalid":0}"#, Stage::Two);
        let r = PublicResult::from_published(&p).unwrap();
        assert_eq!(r.rows, vec![("Cy".to_owned(), 4), ("Ana".to_owned(), 3)]);
    }

    #[test]
    fn counts_that_cannot_be_read_are_not_shown() {
        for bad in ["not json", "[1]", r#"{"1":"x"}"#, r#"{"x":1}"#] {
            assert!(PublicResult::from_published(&published(bad, Stage::One)).is_none());
        }
    }

    #[test]
    fn the_result_block_is_an_exact_allow_list() {
        let mut p = published(r#"{"1":2,"2":1,"abstain":0,"invalid":0}"#, Stage::One);
        p.nominees[0].1 = "A\"<b>".to_owned();
        p.winner = Some((1, "A\"<b>".to_owned(), "stage1_two_thirds".to_owned()));
        let r = PublicResult::from_published(&p).unwrap();
        assert_eq!(
            result_json(&r),
            "{\"id\":7,\"position_title\":\"President\",\"stage\":1,\"stage_label\":\"Stage 1: Nomination\",\
             \"winner\":\"A\\\"<b>\",\"candidates\":[{\"name\":\"A\\\"<b>\",\"votes\":2},\
             {\"name\":\"Ben\",\"votes\":1}],\"abstain\":0,\"invalid\":0}"
        );
    }

    #[test]
    fn a_stage_one_result_without_a_winner_has_a_null_winner() {
        let r = PublicResult::from_published(&published(
            r#"{"1":1,"2":1,"3":0,"abstain":0,"invalid":0}"#,
            Stage::One,
        ))
        .unwrap();
        assert_eq!(result_json(&r).matches("\"winner\":null").count(), 1);
        assert!(result_json(&r).contains("\"name\":\"Cy\",\"votes\":0"));
    }
}
