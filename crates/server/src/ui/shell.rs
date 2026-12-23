//! The operator page shell: top bar, election tabs, breadcrumbs and title row.

use axum::response::Html;
use maud::{Markup, html};

use store::ElectionSummary;

use crate::web;

use super::{Tone, status_badge};

/// The top bar section a page belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Section {
    Elections,
    References,
    Settings,
    Startup,
    Audit,
}

const SECTIONS: [(Section, &str, &str); 5] = [
    (Section::Elections, "Elections", "/operator/elections"),
    (
        Section::References,
        "References",
        "/operator/roll/references",
    ),
    (Section::Settings, "Settings", "/operator/settings"),
    (Section::Startup, "Start-up checks", "/operator/startup"),
    (Section::Audit, "Audit log", "/operator/audit"),
];

/// A tab inside one election.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Tab {
    Setup,
    Console,
    Positions,
    Roll,
    Registration,
    Corrections,
    Results,
    Print,
}

/// The election whose tab row is shown.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ElectionNav<'a> {
    pub id: i64,
    pub name: &'a str,
    pub date: &'a str,
    /// The stored status; "Setup" shows only for `draft` and `registration`.
    pub status: &'a str,
    pub current: Tab,
}

/// Everything around a page's content.
pub(crate) struct Shell<'a> {
    pub title: &'a str,
    pub section: Section,
    pub election: Option<ElectionNav<'a>>,
    /// `(label, href)` pairs leading to this page, outermost first.
    pub breadcrumbs: &'a [(&'a str, &'a str)],
    /// Page-level actions shown beside the title.
    pub actions: Option<Markup>,
    /// One-shot success message shown as a toast.
    pub flash: Option<&'a str>,
}

impl<'a> Shell<'a> {
    pub(crate) fn new(title: &'a str, section: Section) -> Self {
        Self {
            title,
            section,
            election: None,
            breadcrumbs: &[],
            actions: None,
            flash: None,
        }
    }

    pub(crate) fn with_flash(mut self, flash: Option<&'a str>) -> Self {
        self.flash = flash;
        self
    }
}

impl<'a> Shell<'a> {
    /// A page inside one election: the election tab row with `current` marked.
    pub(crate) fn for_election(
        title: &'a str,
        election: &'a ElectionSummary,
        current: Tab,
    ) -> Self {
        let mut shell = Self::new(title, Section::Elections);
        shell.election = Some(ElectionNav {
            id: election.id,
            name: &election.name,
            date: &election.date,
            status: &election.status,
            current,
        });
        shell
    }
}

/// Renders an operator page: navigation above `<main>`, content inside it.
pub(crate) fn operator_shell(shell: Shell<'_>, content: Markup) -> Html<String> {
    let nav = top_bar(shell.section);
    let body = html! {
        @if let Some(election) = shell.election {
            (election_header(election))
            (election_tabs(election))
        }
        @if !shell.breadcrumbs.is_empty() {
            nav.breadcrumbs aria-label="Breadcrumb" {
                ol {
                    @for (label, href) in shell.breadcrumbs {
                        li { a href=(href) { (label) } }
                    }
                }
            }
        }
        header.page-head {
            h1 { (shell.title) }
            @if let Some(actions) = shell.actions {
                div.page-actions { (actions) }
            }
        }
        @if let Some(msg) = shell.flash {
            (super::toast(msg))
            script src="/assets/toast.js" defer {}
        }
        (content)
    };
    web::page_with_nav(shell.title, &nav.into_string(), &body.into_string())
}

/// The sticky top bar: brand, the section links (a menu below medium width),
/// and a sign-out form. The links are written twice, once per width; CSS hides
/// one set, which also hides it from assistive technology. The sign-out is a
/// plain POST form, so the CSRF middleware injects the token.
fn top_bar(current: Section) -> Markup {
    let links = html! {
        ul {
            @for (section, label, href) in SECTIONS {
                li {
                    a href=(href) aria-current=[(section == current).then_some("page")] { (label) }
                }
            }
        }
    };
    html! {
        nav.topbar aria-label="Sections" {
            a.topbar-brand href="/operator/elections" { span.topbar-name { "evote" } }
            div.topbar-wide { (links) }
            details.topbar-narrow {
                summary { "Menu" }
                (links)
            }
            form.topbar-logout method="post" action="/operator/logout" {
                button type="submit" { "Sign out" }
            }
        }
    }
}

/// The election the tabs below belong to: name, status and date in one line,
/// so the operator always knows which election a page is about.
fn election_header(election: ElectionNav<'_>) -> Markup {
    let (label, tone) = match election.status {
        "draft" => ("Draft", Tone::Info),
        "registration" => ("Enrollment open", Tone::Info),
        "open" => ("Voting open", Tone::Success),
        "closed" => ("Closed", Tone::Warn),
        other => (other, Tone::Info),
    };
    html! {
        div.election-head {
            span.election-name { (election.name) }
            (status_badge(label, tone))
            span.meta { (election.date) }
        }
    }
}

fn election_tabs(election: ElectionNav<'_>) -> Markup {
    let setup = matches!(election.status, "draft" | "registration");
    let tabs = [
        (Tab::Setup, "Setup", "setup/details"),
        (Tab::Console, "Console", "console"),
        (Tab::Positions, "Positions", "positions"),
        (Tab::Roll, "Roll", "roll"),
        (Tab::Registration, "Enrollment", "enrollments"),
        (Tab::Corrections, "Corrections", "corrections"),
        (Tab::Results, "Results", "results"),
        (Tab::Print, "Print", "print"),
    ];
    html! {
        nav.tabs aria-label="Election" {
            ul {
                @for (tab, label, path) in tabs {
                    @if setup || tab != Tab::Setup {
                        li {
                            a href={ "/operator/elections/" (election.id) "/" (path) }
                                aria-current=[(tab == election.current).then_some("page")] {
                                (label)
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_marks_the_current_section_and_keeps_navigation_out_of_main() {
        let mut shell = Shell::new("A <title>", Section::Settings);
        shell.breadcrumbs = &[("Elections", "/operator/elections")];
        let page = operator_shell(shell, html! { p { "body" } }).0;
        assert!(page.contains("href=\"/operator/settings\" aria-current=\"page\""));
        assert!(!page.contains("href=\"/operator/audit\" aria-current"));
        assert!(page.contains("<h1>A &lt;title&gt;</h1>"));
        assert!(page.find("class=\"topbar\"").unwrap() < page.find("<main").unwrap());
        assert!(!page.contains("{{nav}}"));
    }

    #[test]
    fn the_top_bar_links_every_section_and_signs_out_with_a_post() {
        let page = operator_shell(Shell::new("T", Section::Elections), html! {}).0;
        assert!(page.contains("href=\"/operator/roll/references\""));
        assert!(page.contains("href=\"/operator/audit\""));
        assert!(page.contains("action=\"/operator/logout\""));
        assert!(page.contains("method=\"post\""));
    }

    #[test]
    fn the_election_header_names_the_election_and_its_state() {
        let header = election_header(ElectionNav {
            id: 1,
            name: "Section <3>",
            date: "2026-12-19",
            status: "draft",
            current: Tab::Console,
        })
        .into_string();
        assert!(header.contains("Section &lt;3&gt;") && header.contains("Draft"));
        assert!(header.contains("2026-12-19"));
    }

    #[test]
    fn the_enrollment_tab_uses_the_setup_step_name() {
        let tabs = election_tabs(ElectionNav {
            id: 7,
            name: "E",
            date: "d",
            status: "open",
            current: Tab::Console,
        })
        .into_string();
        assert!(tabs.contains(">Enrollment<") && !tabs.contains("Registration"));
    }

    #[test]
    fn the_setup_tab_shows_only_before_voting_opens() {
        for (status, shown) in [("draft", true), ("registration", true), ("open", false)] {
            let tabs = election_tabs(ElectionNav {
                id: 7,
                name: "E",
                date: "2026-12-19",
                status,
                current: Tab::Console,
            })
            .into_string();
            assert_eq!(tabs.contains("/operator/elections/7/setup/details"), shown);
            assert!(tabs.contains("console\" aria-current=\"page\""));
        }
    }
}
