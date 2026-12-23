//! Content components. Post forms must be written `form method="post"` with
//! `method` first, because the CSRF middleware finds them by that text.

use maud::{Markup, PreEscaped, html};
use qrcode::QrCode;

pub(crate) fn card(heading: Option<&str>, content: Markup) -> Markup {
    html! {
        section.card {
            @if let Some(heading) = heading {
                h2 { (heading) }
            }
            (content)
        }
    }
}

/// A plain titled block, without the card edge.
pub(crate) fn section(heading: &str, content: Markup) -> Markup {
    html! { section { h2 { (heading) } (content) } }
}

/// Two columns from medium width, one below.
pub(crate) fn form_grid(content: Markup) -> Markup {
    html! { div.form-grid { (content) } }
}

/// One labelled input. Set the optional parts with struct update syntax.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Field<'a> {
    pub label: &'a str,
    pub name: &'a str,
    /// Empty means `text`.
    pub kind: &'a str,
    pub value: Option<&'a str>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub autocomplete: Option<&'a str>,
    pub required: bool,
    pub hint: Option<&'a str>,
    pub error: Option<&'a str>,
}

fn field_label(label: &str, required: bool) -> Markup {
    html! {
        (label)
        @if required {
            span.required aria-hidden="true" { " *" }
        }
    }
}

fn field_notes(hint: Option<&str>, error: Option<&str>) -> Markup {
    html! {
        @if let Some(hint) = hint {
            span.hint { (hint) }
        }
        @if let Some(error) = error {
            span.field-error { "Error: " (error) }
        }
    }
}

pub(crate) fn field(field: Field<'_>) -> Markup {
    let kind = if field.kind.is_empty() {
        "text"
    } else {
        field.kind
    };
    html! {
        label {
            (field_label(field.label, field.required))
            input name=(field.name) type=(kind) min=[field.min] max=[field.max]
                value=[field.value] autocomplete=[field.autocomplete]
                required[field.required] aria-invalid=[field.error.map(|_| "true")];
            (field_notes(field.hint, field.error))
        }
    }
}

/// `options` are `(value, text)` pairs.
pub(crate) fn select_field(
    label: &str,
    name: &str,
    options: &[(&str, &str)],
    selected: &str,
    hint: Option<&str>,
) -> Markup {
    html! {
        label {
            (label)
            select name=(name) {
                @for (value, text) in options {
                    option value=(value) selected[*value == selected] { (text) }
                }
            }
            (field_notes(hint, None))
        }
    }
}

pub(crate) fn textarea_field(
    label: &str,
    name: &str,
    value: &str,
    required: bool,
    hint: Option<&str>,
) -> Markup {
    html! {
        label {
            (field_label(label, required))
            textarea name=(name) rows="6" required[required] { (value) }
            (field_notes(hint, None))
        }
    }
}

/// A tick box that submits `true` when checked and nothing otherwise.
pub(crate) fn checkbox(label: &str, name: &str, checked: bool) -> Markup {
    html! {
        label.check {
            input type="checkbox" name=(name) value="true" checked[checked];
            span { (label) }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ButtonKind {
    Primary,
    Secondary,
    Danger,
}

impl ButtonKind {
    fn class(self) -> Option<&'static str> {
        match self {
            Self::Primary => None,
            Self::Secondary => Some("secondary"),
            Self::Danger => Some("danger"),
        }
    }
}

pub(crate) fn button(text: &str, kind: ButtonKind) -> Markup {
    html! { button class=[kind.class()] { (text) } }
}

pub(crate) fn link_button(text: &str, href: &str) -> Markup {
    html! { a.button href=(href) { (text) } }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Tone {
    Info,
    Success,
    Warn,
    Error,
}

impl Tone {
    fn class(self) -> &'static str {
        match self {
            Self::Info => "tone-info",
            Self::Success => "tone-ok",
            Self::Warn => "tone-warn",
            Self::Error => "tone-error",
        }
    }

    /// A shape beside the colour, so state is never colour alone.
    fn icon(self) -> &'static str {
        match self {
            Self::Info => "\u{2139}",
            Self::Success => "\u{2713}",
            Self::Warn => "!",
            Self::Error => "\u{2715}",
        }
    }
}

pub(crate) fn status_badge(text: &str, tone: Tone) -> Markup {
    html! {
        span class={ "badge " (tone.class()) } {
            span aria-hidden="true" { (tone.icon()) " " }
            (text)
        }
    }
}

/// Errors and warnings interrupt (`role=alert`); the rest are `role=status`.
pub(crate) fn alert(tone: Tone, message: &str) -> Markup {
    let role = match tone {
        Tone::Warn | Tone::Error => "alert",
        Tone::Info | Tone::Success => "status",
    };
    html! {
        p class={ "alert " (tone.class()) } role=(role) {
            span aria-hidden="true" { (tone.icon()) " " }
            (message)
        }
    }
}

/// A sensitive action: a typed reason, then the button.
pub(crate) fn reason_form(action: &str, label: &str, submit: &str, kind: ButtonKind) -> Markup {
    html! {
        form method="post" action=(action) {
            (field(Field { label, name: "reason", required: true, ..Field::default() }))
            (button(submit, kind))
        }
    }
}

pub(crate) fn definition_list(items: &[(&str, Markup)]) -> Markup {
    html! {
        dl.facts {
            @for (term, value) in items {
                div { dt { (term) } dd { (value) } }
            }
        }
    }
}

/// `rows` hold one cell per column; put row actions in a last column.
pub(crate) fn data_table(columns: &[&str], rows: &[Vec<Markup>], empty: &str) -> Markup {
    html! {
        @if rows.is_empty() {
            p.empty { (empty) }
        } @else {
            div.table-wrap {
                table {
                    thead {
                        tr {
                            @for column in columns {
                                th scope="col" { (column) }
                            }
                        }
                    }
                    tbody {
                        @for row in rows {
                            tr {
                                @for cell in row {
                                    td { (cell) }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(crate) fn pager(newer: Option<&str>, older: Option<&str>) -> Markup {
    html! {
        nav.pager aria-label="Pages" {
            @if let Some(href) = newer {
                a href=(href) { "Newer" }
            }
            @if let Some(href) = older {
                a href=(href) { "Older" }
            }
        }
    }
}

/// Small inline icons: drawn from paths, coloured by the text colour, hidden
/// from assistive technology (the text beside them carries the meaning).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Icon {
    Check,
    Alert,
    Info,
    Lock,
    Users,
    List,
    Clock,
    ArrowUp,
    ArrowDown,
    Plus,
    Trash,
    Edit,
    Upload,
}

impl Icon {
    fn path(self) -> &'static str {
        match self {
            Self::Check => "M4 10.5l4 4 8-9",
            Self::Alert => "M10 4v7M10 14.5v.5",
            Self::Info => "M10 9v6M10 5.5v.5",
            Self::Lock => "M5 9h10v8H5zM7 9V6.5a3 3 0 016 0V9",
            Self::Users => {
                "M7 9a3 3 0 100-6 3 3 0 000 6zM1.5 17a5.5 5.5 0 0111 0M14 4.5a3 3 0 010 5M15 12a5 5 0 013.5 5"
            }
            Self::List => "M6 5h11M6 10h11M6 15h11M3 5h.5M3 10h.5M3 15h.5",
            Self::Clock => "M10 17a7 7 0 100-14 7 7 0 000 14zM10 6v4l3 2",
            Self::ArrowUp => "M10 16V4M5 9l5-5 5 5",
            Self::ArrowDown => "M10 4v12M5 11l5 5 5-5",
            Self::Plus => "M10 4v12M4 10h12",
            Self::Trash => "M4 6h12M8 6V4h4v2M6 6l.7 10h6.6L14 6",
            Self::Edit => "M4 16l1-4 8-8 3 3-8 8zM11.5 5.5l3 3",
            Self::Upload => "M10 14V4M5.5 8.5L10 4l4.5 4.5M4 16h12",
        }
    }
}

pub(crate) fn icon(icon: Icon) -> Markup {
    html! {
        svg.icon viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="2"
            stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false" {
            path d=(icon.path());
        }
    }
}

/// What a list or panel says when there is nothing in it yet, and the one
/// thing to do about it.
pub(crate) fn empty_state(symbol: Icon, title: &str, body: &str, action: Option<Markup>) -> Markup {
    html! {
        div.empty-state {
            span.empty-icon { (icon(symbol)) }
            p.empty-title { (title) }
            p.empty-body { (body) }
            @if let Some(action) = action {
                div.empty-action { (action) }
            }
        }
    }
}

/// A message with a heading and an optional link to the fix. Errors and
/// warnings are announced (`role=alert`), the rest are `role=status`.
pub(crate) fn callout(tone: Tone, title: &str, body: &str, action: Option<(&str, &str)>) -> Markup {
    let role = match tone {
        Tone::Warn | Tone::Error => "alert",
        Tone::Info | Tone::Success => "status",
    };
    html! {
        div class={ "callout " (tone.class()) } role=(role) {
            span.callout-icon aria-hidden="true" { (tone.icon()) }
            div.callout-text {
                p.callout-title { (title) }
                p.callout-body { (body) }
            }
            @if let Some((text, href)) = action {
                a.button.secondary href=(href) { (text) }
            }
        }
    }
}

/// A dismissable success toast announced with `role="status"`.
/// Works without JavaScript; `toast.js` adds click-to-dismiss and auto-hide.
pub(crate) fn toast(message: &str) -> Markup {
    html! {
        div.toast.tone-ok role="status" aria-live="polite" {
            span.toast-icon aria-hidden="true" { (icon(Icon::Check)) }
            span.toast-text { (message) }
            button.toast-close type="button" aria-label="Dismiss" { "×" }
        }
    }
}

/// One headline number with its label.
pub(crate) fn kpi(label: &str, value: &str, hint: Option<&str>) -> Markup {
    html! {
        div.kpi {
            span.kpi-label { (label) }
            span.kpi-value { (value) }
            @if let Some(hint) = hint {
                span.hint { (hint) }
            }
        }
    }
}

pub(crate) fn stat_row(items: &[Markup]) -> Markup {
    html! { div.stat-row { @for item in items { (item) } } }
}

fn icon_button_class(kind: ButtonKind) -> String {
    match kind.class() {
        Some(kind) => format!("icon-button {kind}"),
        None => "icon-button".to_owned(),
    }
}

/// A button that shows only an icon: the label is for assistive technology and
/// the tooltip.
pub(crate) fn icon_button(label: &str, symbol: Icon, kind: ButtonKind) -> Markup {
    html! { button type="button" class=(icon_button_class(kind)) aria-label=(label) title=(label) { (icon(symbol)) } }
}

/// The submit version of [`icon_button`], for icon-only form actions.
pub(crate) fn icon_submit(label: &str, symbol: Icon, kind: ButtonKind) -> Markup {
    html! { button type="submit" class=(icon_button_class(kind)) aria-label=(label) title=(label) { (icon(symbol)) } }
}

/// A button that cannot be used right now. `reason_id` is the id of the text
/// that says why (see [`reason_text`]); the reason is written once and linked.
pub(crate) fn disabled_button(text: &str, reason_id: &str) -> Markup {
    html! { button type="button" disabled aria-disabled="true" aria-describedby=(reason_id) { (text) } }
}

pub(crate) fn reason_text(id: &str, text: &str) -> Markup {
    html! { p.reason id=(id) { (text) } }
}

/// One entry of the setup wizard header. No `href` means not reachable yet.
pub(crate) struct Step {
    pub label: String,
    pub href: Option<String>,
    pub done: bool,
    pub current: bool,
}

/// The wizard header: numbered circles joined by a line. A step's state is a
/// shape (check mark, number, padlock) and a word for assistive technology,
/// never colour alone. Below medium width the list folds into "Step 2 of 6".
pub(crate) fn stepper(steps: &[Step]) -> Markup {
    let position = steps.iter().position(|step| step.current);
    html! {
        nav.stepper aria-label="Setup steps" {
            @if let Some(index) = position {
                p.stepper-summary {
                    "Step " (index + 1) " of " (steps.len()) ": " (steps[index].label)
                }
            }
            ol {
                @for (index, step) in steps.iter().enumerate() {
                    li.step.is-done[step.done && !step.current].is-current[step.current]
                        .is-locked[step.href.is_none()]
                        aria-current=[step.current.then_some("step")] {
                        @if let Some(href) = &step.href {
                            a.step-link href=(href) { (step_body(index, step)) }
                        } @else {
                            span.step-link { (step_body(index, step)) }
                        }
                    }
                }
            }
        }
    }
}

fn step_body(index: usize, step: &Step) -> Markup {
    let state = if step.current {
        "current"
    } else if step.href.is_none() {
        "locked"
    } else if step.done {
        "completed"
    } else {
        "not started"
    };
    html! {
        span.step-dot aria-hidden="true" {
            @if step.href.is_none() && !step.current {
                (icon(Icon::Lock))
            } @else if step.done && !step.current {
                (icon(Icon::Check))
            } @else {
                (index + 1)
            }
        }
        span.step-label { (step.label) }
        span.visually-hidden { " (" (state) ")" }
    }
}

/// A tick box choice in a list.
pub(crate) struct PickOption {
    pub name: String,
    pub label: String,
}

pub(crate) fn option_list(options: &[PickOption]) -> Markup {
    html! {
        div.option-list {
            @for option in options {
                div.option { (checkbox(&option.label, &option.name, false)) }
            }
        }
    }
}

/// One thing still to do, with the place that fixes it.
pub(crate) struct CheckItem<'a> {
    pub text: &'a str,
    pub href: String,
}

pub(crate) fn checklist(missing: &[CheckItem<'_>]) -> Markup {
    html! {
        @if missing.is_empty() {
            p { (status_badge("Ready to open", Tone::Success)) }
        } @else {
            ul.checklist {
                @for item in missing {
                    li {
                        (status_badge("To do", Tone::Warn))
                        " " (item.text) " "
                        a href=(item.href) { "Fix it" }
                    }
                }
            }
        }
    }
}

/// A QR code as inline SVG, with the address as text beside it.
pub(crate) fn qr_code(url: &str) -> Markup {
    let svg = QrCode::new(url.as_bytes()).ok().map(|code| {
        code.render::<qrcode::render::svg::Color<'_>>()
            .min_dimensions(240, 240)
            .build()
    });
    html! {
        div.qr {
            @if let Some(svg) = &svg {
                // The XML declaration is not allowed inside HTML. The rest is
                // drawn by `qrcode` and holds no text from `url`.
                @if let Some(start) = svg.find("<svg") {
                    (PreEscaped(&svg[start..]))
                }
            }
            p { code { (url) } }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_attributes_are_escaped() {
        let html = field(Field {
            label: "<b>",
            name: "n",
            value: Some("\"><script>"),
            ..Field::default()
        })
        .into_string();
        assert!(!html.contains("<b>") && !html.contains("<script>"));
    }

    #[test]
    fn a_reason_form_is_written_so_the_csrf_middleware_finds_it() {
        let html = reason_form("/x", "Reason", "Go", ButtonKind::Danger).into_string();
        assert!(html.starts_with("<form method=\"post\""));
        assert!(html.contains("name=\"reason\"") && html.contains("required"));
        assert!(html.contains("class=\"danger\""));
    }

    #[test]
    fn icons_are_hidden_and_an_empty_state_names_its_action() {
        let svg = icon(Icon::Check).into_string();
        assert!(svg.contains("aria-hidden=\"true\""));
        let empty = empty_state(Icon::List, "None <yet>", "Add one.", None).into_string();
        assert!(empty.contains("None &lt;yet&gt;") && empty.contains("Add one."));
    }

    #[test]
    fn callouts_announce_problems_and_link_the_fix() {
        let warn = callout(Tone::Warn, "T", "B", Some(("Fix", "/x"))).into_string();
        assert!(warn.contains("role=\"alert\"") && warn.contains("href=\"/x\""));
        let info = callout(Tone::Info, "T", "B", None).into_string();
        assert!(info.contains("role=\"status\"") && !info.contains("<a "));
    }

    #[test]
    fn toast_announces_status_and_escapes_message() {
        let t = toast("Saved <ok>").into_string();
        assert!(t.contains("role=\"status\""));
        assert!(t.contains("Saved &lt;ok&gt;"));
        assert!(t.contains("toast-close"));
    }

    #[test]
    fn a_disabled_button_points_at_its_reason_and_icon_buttons_have_a_name() {
        let b = disabled_button("Start", "why").into_string();
        assert!(b.contains("disabled") && b.contains("aria-describedby=\"why\""));
        let i = icon_button("Move up", Icon::ArrowUp, ButtonKind::Secondary).into_string();
        assert!(i.contains("aria-label=\"Move up\"") && i.contains("icon-button secondary"));
        let s = icon_submit("Move down", Icon::ArrowDown, ButtonKind::Secondary).into_string();
        assert!(s.contains("type=\"submit\"") && s.contains("aria-label=\"Move down\""));
    }

    #[test]
    fn badges_carry_words_and_an_empty_table_says_so() {
        let badge = status_badge("Open", Tone::Success).into_string();
        assert!(badge.contains("Open") && badge.contains('\u{2713}'));
        let table = data_table(&["A"], &[], "Nothing yet").into_string();
        assert!(table.contains("Nothing yet") && !table.contains("<table"));
    }

    fn step(label: &str, href: Option<&str>, done: bool, current: bool) -> Step {
        Step {
            label: label.to_owned(),
            href: href.map(str::to_owned),
            done,
            current,
        }
    }

    #[test]
    fn the_stepper_names_each_state_in_words_and_marks_only_the_current_step() {
        let html = stepper(&[
            step("Event", Some("/e"), true, false),
            step("Positions", Some("/p"), false, true),
            step("Voters", None, false, false),
        ])
        .into_string();
        assert_eq!(html.matches("aria-current=\"step\"").count(), 1);
        assert!(html.contains("Step 2 of 3: Positions"));
        assert!(html.contains("(completed)") && html.contains("(current)"));
        assert!(html.contains("(locked)"));
        // Locked steps are not links.
        assert!(html.contains("href=\"/e\"") && !html.contains("href=\"/v\""));
        assert_eq!(html.matches("<a ").count(), 2);
    }

    #[test]
    fn the_stepper_escapes_labels() {
        let html = stepper(&[step("<i>x</i>", Some("/a"), false, true)]).into_string();
        assert!(!html.contains("<i>"));
    }
}
