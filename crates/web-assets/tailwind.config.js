/* Tailwind theme for the embedded stylesheet (loaded from styles/app.src.css
   with @config). Colours are the palette tokens in styles/tokens.css, so light
   and dark mode switch by CSS variable and no `dark:` variant is needed. The
   colour list is closed on purpose: a colour that is not a token cannot be
   written. Density values come from the body class (.ui-voter / .ui-operator). */
module.exports = {
  theme: {
    colors: {
      transparent: "transparent",
      current: "currentColor",
      primary: "var(--primary)",
      "on-primary": "var(--on-primary)",
      secondary: "var(--secondary)",
      bg: "var(--bg)",
      surface: "var(--surface)",
      text: "var(--text)",
      muted: "var(--muted)",
      border: "var(--border)",
      divider: "var(--divider)",
      ok: "var(--ok)",
      "ok-bg": "var(--ok-bg)",
      warn: "var(--warn)",
      "warn-bg": "var(--warn-bg)",
      error: "var(--error)",
      "error-bg": "var(--error-bg)",
    },
    extend: {
      spacing: {
        target: "var(--target)", // minimum height of a control
        "field-x": "var(--field-x)",
        "field-y": "var(--field-y)",
      },
      maxWidth: {
        page: "var(--page-max)",
        field: "var(--field-max)",
      },
      fontSize: {
        h1: "var(--text-h1)",
        h2: "var(--text-h2)",
        lede: "var(--text-lede)",
        label: "var(--text-label)",
      },
      borderRadius: {
        ui: "var(--radius)",
      },
      boxShadow: {
        raised: "var(--shadow)",
      },
    },
  },
};
