//! Procurator's design system, "Ledger": one stylesheet shared by the
//! console and repohub, so both apps look and read the same.
//!
//! The CSS lives in `ui/css/`: `tokens.css` (colours, type, spacing, light
//! and dark) and `components.css` (app bar, panel, table, pill, lineage,
//! meter, log). Each app serves [`STYLESHEET`] at `/assets/ui.css` and keeps
//! only its own page rules next to it. No build step: the files are
//! embedded at compile time.

/// `tokens.css` then `components.css`, served as `text/css`.
pub const STYLESHEET: &str = concat!(
    include_str!("../css/tokens.css"),
    "\n",
    include_str!("../css/components.css"),
);

/// The path both apps serve [`STYLESHEET`] at.
pub const STYLESHEET_PATH: &str = "/assets/ui.css";

/// uPlot 1.6.30 (MIT, vendored in `ui/js/`) and `charts.js`, which draws
/// every `[data-chart]` element with the Ledger tokens. Served as
/// `text/javascript` at [`CHARTS_PATH`].
pub const CHARTS_JS: &str = concat!(
    include_str!("../js/uplot.iife.min.js"),
    "\n",
    include_str!("../js/charts.js"),
);

/// The path apps serve [`CHARTS_JS`] at.
pub const CHARTS_PATH: &str = "/assets/charts.js";

/// uPlot's stylesheet, served as `text/css` at [`CHARTS_STYLESHEET_PATH`].
pub const CHARTS_STYLESHEET: &str = include_str!("../css/uplot.min.css");

/// The path apps serve [`CHARTS_STYLESHEET`] at.
pub const CHARTS_STYLESHEET_PATH: &str = "/assets/charts.css";
