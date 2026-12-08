//! Server-rendered UI components (`docs/ui-revision-plan.md` phase 3).
//!
//! One function per component, each with one set of classes (styled in
//! `web-assets/styles/app.src.css`). `maud` escapes all text and attribute
//! values. `stepper`, `option_list`, `checklist` and `qr_code` are built with
//! the setup wizard (phase 4 batch 2).

// Pages move to these components in batches; remove once phase 4 is done.
#![allow(dead_code)]

mod components;
mod shell;

pub(crate) use components::*;
pub(crate) use shell::*;
