# Design guide

Components live in `ui.css`; see them in `components.html`. Colors match `crates/web-assets/styles/tokens.css` (copied so the mockups stand alone; in React, import tokens.css).

- **One main action** per screen: `.btn`. Everything else is `.alt`.
- **Heights:** buttons and inputs are 48px, so they line up in a row. Tabs are 40px.
- **Spacing:** 4px steps; 16px between blocks, 6px between a label and its input.
- **Corners:** 8px for controls, 12px for containers.
- **Type:** system font; 24px bold page title, 16px body, 14px tabs.
- **Fields:** label above, `.field` + `.inp`. No placeholder as label.
- **Collapsible:** `.acc`, title left, status badge and chevron right.
- **Navigation:** `.tabs` for the operator's three areas. Voters have none.
- **Status:** always words as well as color (`.badge`, `.note`).

The dashed **Preview** picker is for reviewing mockups and is not part of the app.
