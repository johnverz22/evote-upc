//! Shared event-scope helpers for the setup API.

use axum::http::{HeaderMap, header};
use election_core::setup::{PresetScope, ScopeLabel};
use store::{ElectionScope, Store, StoreError};

use crate::ElectionInput;

pub(crate) fn event_scope(summary: &str) -> ElectionScope {
    if let Some(district) = summary.strip_prefix("District: ") {
        return ElectionScope::District(district.to_owned());
    }
    if let Some((district, section)) = summary
        .strip_prefix("Section: ")
        .and_then(|rest| rest.split_once(" / "))
    {
        return ElectionScope::Section {
            district: district.to_owned(),
            section: section.to_owned(),
        };
    }
    ElectionScope::National
}

/// The scope a common-position preset is matched against.
pub(crate) fn preset_scope(scope: &ElectionScope) -> PresetScope {
    match scope {
        ElectionScope::National => PresetScope::National,
        ElectionScope::District(_) => PresetScope::District,
        ElectionScope::Section { .. } => PresetScope::Section,
    }
}

/// How the event's scope is named when a common title is built.
pub(crate) fn scope_label(scope: &ElectionScope) -> ScopeLabel<'_> {
    match scope {
        ElectionScope::National => ScopeLabel::National,
        ElectionScope::District(district) => ScopeLabel::District(district),
        ElectionScope::Section { section, .. } => ScopeLabel::Section(section),
    }
}

/// Select value meaning "the operator will type a new name below".
pub(crate) const NEW: &str = "__new__";

/// The event scope an operator chose, creating a newly named district or
/// section. The error is the sentence to show.
pub(crate) async fn resolve_scope(
    store: &Store,
    input: &ElectionInput,
) -> Result<ElectionScope, String> {
    let new_district = input
        .new_district
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let new_section = input
        .new_section
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let selected_district = input.district.as_deref().unwrap_or_default().trim();
    let selected_section = input.section.as_deref().unwrap_or_default().trim();

    match input.scope.as_str() {
        "national" => Ok(ElectionScope::National),
        "district" | "section" => {
            let district = if let Some(name) = new_district {
                if let Err(error) = store.create_district(name).await
                    && !matches!(error, StoreError::ReferenceExists)
                {
                    return Err(error.to_string());
                }
                name.to_owned()
            } else if !selected_district.is_empty() && selected_district != NEW {
                selected_district.to_owned()
            } else {
                return Err("select a district or name the new one".to_owned());
            };
            if input.scope == "district" {
                return Ok(ElectionScope::District(district));
            }
            let section = if let Some(name) = new_section {
                if let Err(error) = store.create_section(&district, name).await
                    && !matches!(error, StoreError::ReferenceExists)
                {
                    return Err(error.to_string());
                }
                name.to_owned()
            } else if !selected_section.is_empty() && selected_section != NEW {
                if new_district.is_some() {
                    return Err(
                        "a new district has no sections yet; also enter the new section".to_owned(),
                    );
                }
                selected_section.to_owned()
            } else {
                return Err("select a section or name the new one".to_owned());
            };
            Ok(ElectionScope::Section { district, section })
        }
        _ => Err("Invalid event scope".to_owned()),
    }
}

/// The address phones open: the operator-confirmed setting when set, or the
/// address the operator is using.
pub(crate) async fn voter_url(store: &Store, headers: &HeaderMap) -> Result<String, StoreError> {
    if let Some(configured) = store.voter_address().await? {
        let trimmed = configured.trim_end_matches('/');
        return Ok(format!("{trimmed}/"));
    }
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost:8080");
    Ok(format!("http://{host}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_event_scope_is_read_back_from_its_summary() {
        assert_eq!(event_scope("National"), ElectionScope::National);
        assert_eq!(
            event_scope("District: North"),
            ElectionScope::District("North".to_owned())
        );
        assert_eq!(
            event_scope("Section: North / Alpha"),
            ElectionScope::Section {
                district: "North".to_owned(),
                section: "Alpha".to_owned()
            }
        );
    }
}
