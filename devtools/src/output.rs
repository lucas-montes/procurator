//! Table or JSON output. Every command builds a `Table`; commands with more
//! than one table gather them in a `Report`.
//!
//! Cells are typed: the terminal shows bytes, durations, shares and flags in
//! human units, numbers right-aligned, states coloured; `--json` prints the
//! raw values (numbers as numbers) keyed by the column names. Columns marked
//! `detail` are left out on the terminal and kept in JSON.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::IsTerminal as _;

use serde::ser::{Serialize, SerializeMap as _, Serializer};

use crate::error::Error;

/// How a state reads: coloured on a terminal.
#[derive(Clone, Copy)]
pub enum Tone {
    Plain,
    Good,
    Warn,
    Bad,
}

/// One value of a table.
pub enum Cell<'a> {
    Text(Cow<'a, str>),
    /// Text with a tone, such as a status.
    State(Cow<'a, str>, Tone),
    /// A git revision: its hash shortened on the terminal.
    Revision(&'a str),
    Count(u64),
    Int(i64),
    /// A count of things gone wrong: toned when above zero.
    Problems(u64, Tone),
    Bytes(u64),
    Millis(u64),
    Seconds(u64),
    /// Two decimals, such as a load average.
    Decimal(f32),
    /// A fraction shown as a percentage.
    Share(f32),
    Percent(u32),
    /// A yes/no, toned by whether `true` is good or bad.
    Flag {
        value: bool,
        good: bool,
    },
    /// No value: `-` on the terminal, `null` in JSON.
    Missing,
}

impl Cell<'_> {
    /// `yes` in green or `no` in red.
    pub fn good_if(value: bool) -> Self {
        Self::Flag { value, good: true }
    }

    /// `yes` in yellow or a plain `no`.
    pub fn bad_if(value: bool) -> Self {
        Self::Flag { value, good: false }
    }

    /// `Bytes`, or `Missing` when zero (an unknown total).
    pub fn bytes_or_missing(bytes: u64) -> Self {
        if bytes == 0 {
            Self::Missing
        } else {
            Self::Bytes(bytes)
        }
    }

    /// `Millis`, or `Missing` when zero (not happened yet).
    pub fn millis_or_missing(millis: u64) -> Self {
        if millis == 0 {
            Self::Missing
        } else {
            Self::Millis(millis)
        }
    }

    fn is_number(&self) -> bool {
        matches!(
            self,
            Self::Count(_)
                | Self::Int(_)
                | Self::Problems(..)
                | Self::Bytes(_)
                | Self::Millis(_)
                | Self::Seconds(_)
                | Self::Decimal(_)
                | Self::Share(_)
                | Self::Percent(_)
        )
    }

    /// The unit suffix a column name carries for JSON, dropped from its
    /// terminal header once the value shows its own unit.
    fn unit_suffix(&self) -> Option<&'static str> {
        match self {
            Self::Bytes(_) => Some("_bytes"),
            Self::Millis(_) => Some("_ms"),
            Self::Seconds(_) => Some("_s"),
            Self::Percent(_) => Some("_percent"),
            _ => None,
        }
    }

    fn tone(&self) -> Tone {
        match self {
            Self::State(_, tone) => *tone,
            Self::Problems(count, tone) if *count > 0 => *tone,
            Self::Percent(100)
            | Self::Flag {
                value: true,
                good: true,
            } => Tone::Good,
            Self::Flag {
                value: false,
                good: true,
            } => Tone::Bad,
            Self::Percent(_)
            | Self::Flag {
                value: true,
                good: false,
            } => Tone::Warn,
            _ => Tone::Plain,
        }
    }

    /// The terminal form, written to `out`.
    fn human(&self, out: &mut String) {
        // Writing to a `String` does not fail.
        let _ = match self {
            Self::Text(text) | Self::State(text, _) => {
                out.push_str(if text.is_empty() { "-" } else { text });
                Ok(())
            }
            Self::Revision(revision) => {
                let (hash, rest) = revision.split_at(revision.find('-').unwrap_or(revision.len()));
                if hash.len() == 40 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                    write!(out, "{}{rest}", &hash[..12])
                } else {
                    out.push_str(if revision.is_empty() { "-" } else { revision });
                    Ok(())
                }
            }
            Self::Count(count) | Self::Problems(count, _) => write!(out, "{count}"),
            Self::Int(value) => write!(out, "{value}"),
            Self::Bytes(bytes) => write_bytes(out, *bytes),
            Self::Millis(millis) if *millis < 1_000 => write!(out, "{millis}ms"),
            Self::Millis(millis) if *millis < 60_000 => {
                write!(out, "{}.{}s", millis / 1_000, millis % 1_000 / 100)
            }
            Self::Millis(millis) => write_duration(out, millis / 1_000),
            Self::Seconds(seconds) => write_duration(out, *seconds),
            Self::Decimal(value) => write!(out, "{value:.2}"),
            Self::Share(share) => write!(out, "{:.0}%", share * 100.0),
            Self::Percent(percent) => write!(out, "{percent}%"),
            Self::Flag { value, .. } => {
                out.push_str(if *value { "yes" } else { "no" });
                Ok(())
            }
            Self::Missing => {
                out.push('-');
                Ok(())
            }
        };
    }
}

/// The raw value: numbers as numbers, flags as booleans, missing as `null`.
impl Serialize for Cell<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Text(text) | Self::State(text, _) => serializer.serialize_str(text),
            Self::Revision(revision) => serializer.serialize_str(revision),
            Self::Count(value)
            | Self::Problems(value, _)
            | Self::Bytes(value)
            | Self::Millis(value)
            | Self::Seconds(value) => serializer.serialize_u64(*value),
            Self::Percent(value) => serializer.serialize_u32(*value),
            Self::Int(value) => serializer.serialize_i64(*value),
            Self::Decimal(value) | Self::Share(value) => serializer.serialize_f32(*value),
            Self::Flag { value, .. } => serializer.serialize_bool(*value),
            Self::Missing => serializer.serialize_none(),
        }
    }
}

impl From<String> for Cell<'_> {
    fn from(text: String) -> Self {
        Self::Text(Cow::Owned(text))
    }
}

impl<'a> From<&'a str> for Cell<'a> {
    fn from(text: &'a str) -> Self {
        Self::Text(Cow::Borrowed(text))
    }
}

/// `512 B`, `18.6 KiB`, `1.4 TiB`.
fn write_bytes(out: &mut String, bytes: u64) -> std::fmt::Result {
    const UNITS: [&str; 5] = ["KiB", "MiB", "GiB", "TiB", "PiB"];
    if bytes < 1_024 {
        return write!(out, "{bytes} B");
    }
    let mut unit = 0;
    let mut divisor: u64 = 1_024;
    while bytes / divisor >= 1_024 && unit + 1 < UNITS.len() {
        divisor *= 1_024;
        unit += 1;
    }
    // Tenths, in integers: `bytes * 10` can overflow a u64.
    let tenths = u128::from(bytes) * 10 / u128::from(divisor);
    write!(out, "{}.{} {}", tenths / 10, tenths % 10, UNITS[unit])
}

/// `42s`, `3m 34s`, `2h 05m`, `5d 13h`.
fn write_duration(out: &mut String, seconds: u64) -> std::fmt::Result {
    match seconds {
        0..60 => write!(out, "{seconds}s"),
        60..3_600 => write!(out, "{}m {:02}s", seconds / 60, seconds % 60),
        3_600..86_400 => write!(out, "{}h {:02}m", seconds / 3_600, seconds % 3_600 / 60),
        _ => write!(
            out,
            "{}d {:02}h",
            seconds / 86_400,
            seconds % 86_400 / 3_600
        ),
    }
}

/// ANSI styling, on when stdout is a terminal and `NO_COLOR` is unset.
#[derive(Clone, Copy)]
struct Style {
    on: bool,
}

impl Style {
    fn detect() -> Self {
        Self {
            on: std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        }
    }

    fn open(self, out: &mut String, code: &str) {
        if self.on {
            out.push_str("\x1b[");
            out.push_str(code);
            out.push('m');
        }
    }

    fn close(self, out: &mut String) {
        if self.on {
            out.push_str("\x1b[0m");
        }
    }

    fn tone(self, out: &mut String, tone: Tone) -> bool {
        let code = match tone {
            Tone::Plain => return false,
            Tone::Good => "32",
            Tone::Warn => "33",
            Tone::Bad => "31",
        };
        self.open(out, code);
        self.on
    }
}

pub struct Table<'a> {
    title: &'static str,
    columns: &'static [&'static str],
    detail: &'static [&'static str],
    rows: Vec<Vec<Cell<'a>>>,
}

impl<'a> Table<'a> {
    pub fn new(columns: &'static [&'static str]) -> Self {
        Self::titled("", columns)
    }

    /// A table of a `Report`; `title` is its JSON key.
    pub fn titled(title: &'static str, columns: &'static [&'static str]) -> Self {
        Self {
            title,
            columns,
            detail: &[],
            rows: Vec::new(),
        }
    }

    /// Columns left out on the terminal, kept in JSON.
    pub fn detail(mut self, columns: &'static [&'static str]) -> Self {
        self.detail = columns;
        self
    }

    pub fn row<C: Into<Cell<'a>>>(&mut self, cells: Vec<C>) {
        debug_assert_eq!(cells.len(), self.columns.len());
        self.rows.push(cells.into_iter().map(Into::into).collect());
    }

    pub fn print(&self, json: bool) -> Result<(), Error> {
        if json {
            println!("{}", serde_json::to_string_pretty(self)?);
        } else {
            let mut out = String::new();
            self.human(&mut out, Style::detect());
            print!("{out}");
        }
        Ok(())
    }

    /// The name a column shows on the terminal: without the unit suffix its
    /// cells already show (a column with no value drops any known one).
    fn header(&self, index: usize) -> &'static str {
        let column = self.columns[index];
        let suffix = self.rows.iter().find_map(|cells| match &cells[index] {
            Cell::Missing => None,
            cell => Some(cell.unit_suffix()),
        });
        match suffix {
            Some(Some(suffix)) => column.strip_suffix(suffix).unwrap_or(column),
            Some(None) => column,
            None => ["_bytes", "_ms", "_s", "_percent"]
                .iter()
                .find_map(|suffix| column.strip_suffix(suffix))
                .unwrap_or(column),
        }
    }

    fn human(&self, out: &mut String, style: Style) {
        let indent = if self.title.is_empty() { "" } else { "  " };
        if !self.title.is_empty() {
            style.open(out, "1");
            for c in self.title.chars() {
                out.push(if c == '_' {
                    ' '
                } else {
                    c.to_ascii_uppercase()
                });
            }
            style.close(out);
            out.push('\n');
            if self.rows.is_empty() {
                out.push_str(indent);
                out.push_str("(none)\n");
                return;
            }
        }
        let shown: Vec<usize> = (0..self.columns.len())
            .filter(|&index| !self.detail.contains(&self.columns[index]))
            .collect();
        // Every shown cell rendered once, then measured.
        let mut texts: Vec<Vec<String>> = Vec::with_capacity(self.rows.len());
        for cells in &self.rows {
            texts.push(
                shown
                    .iter()
                    .map(|&index| {
                        let mut text = String::new();
                        cells[index].human(&mut text);
                        text
                    })
                    .collect(),
            );
        }
        let headers: Vec<&str> = shown.iter().map(|&index| self.header(index)).collect();
        let right: Vec<bool> = shown
            .iter()
            .map(|&index| {
                self.rows
                    .iter()
                    .all(|cells| cells[index].is_number() || matches!(cells[index], Cell::Missing))
            })
            .collect();
        let widths: Vec<usize> = (0..shown.len())
            .map(|column| {
                texts
                    .iter()
                    .map(|row| row[column].chars().count())
                    .chain(std::iter::once(headers[column].len()))
                    .max()
                    .unwrap_or(0)
            })
            .collect();

        let slots: Vec<Slot> = (0..shown.len())
            .map(|column| Slot {
                width: widths[column],
                right: right[column],
                last: column + 1 == shown.len(),
            })
            .collect();

        out.push_str(indent);
        style.open(out, "2");
        let mut upper = String::new();
        for (slot, header) in slots.iter().zip(&headers) {
            upper.clear();
            for c in header.chars() {
                upper.push(if c == '_' {
                    ' '
                } else {
                    c.to_ascii_uppercase()
                });
            }
            slot.write(out, &upper, style, Tone::Plain);
        }
        style.close(out);
        out.push('\n');

        for (cells, row) in self.rows.iter().zip(&texts) {
            out.push_str(indent);
            for ((slot, text), &index) in slots.iter().zip(row).zip(&shown) {
                slot.write(out, text, style, cells[index].tone());
            }
            out.push('\n');
        }
    }
}

/// Where a cell goes in its line.
struct Slot {
    width: usize,
    right: bool,
    last: bool,
}

impl Slot {
    /// `text` aligned in the slot, coloured by `tone`, then a two-space gap
    /// unless last (a last left-aligned cell is not padded).
    fn write(&self, line: &mut String, text: &str, style: Style, tone: Tone) {
        let gap = self.width.saturating_sub(text.chars().count());
        if self.right {
            line.extend(std::iter::repeat_n(' ', gap));
        }
        let colored = style.tone(line, tone);
        line.push_str(text);
        if colored {
            style.close(line);
        }
        if !self.last {
            if !self.right {
                line.extend(std::iter::repeat_n(' ', gap));
            }
            line.push_str("  ");
        }
    }
}

/// Several titled tables and a few headline values: on the terminal a
/// headline line then each table under its title; in JSON one object.
pub struct Report<'a> {
    fields: Vec<(&'static str, Cell<'a>)>,
    tables: Vec<Table<'a>>,
}

impl<'a> Report<'a> {
    pub fn new() -> Self {
        Self {
            fields: Vec::new(),
            tables: Vec::new(),
        }
    }

    pub fn field(&mut self, name: &'static str, cell: Cell<'a>) {
        self.fields.push((name, cell));
    }

    pub fn table(&mut self, table: Table<'a>) {
        self.tables.push(table);
    }

    pub fn print(&self, json: bool) -> Result<(), Error> {
        if json {
            println!("{}", serde_json::to_string_pretty(self)?);
            return Ok(());
        }
        let style = Style::detect();
        let mut out = String::new();
        for (index, (name, cell)) in self.fields.iter().enumerate() {
            if index > 0 {
                out.push_str("   ");
            }
            let name = cell
                .unit_suffix()
                .and_then(|suffix| name.strip_suffix(suffix))
                .unwrap_or(name);
            for c in name.chars() {
                out.push(if c == '_' { ' ' } else { c });
            }
            out.push(' ');
            let colored = style.tone(&mut out, cell.tone());
            cell.human(&mut out);
            if colored {
                style.close(&mut out);
            }
        }
        if !self.fields.is_empty() {
            out.push('\n');
        }
        for table in &self.tables {
            if !out.is_empty() {
                out.push('\n');
            }
            table.human(&mut out, style);
        }
        print!("{out}");
        Ok(())
    }
}

/// The headline values, then each table under its title, in order.
impl Serialize for Report<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.fields.len() + self.tables.len()))?;
        for (name, cell) in &self.fields {
            map.serialize_entry(name, cell)?;
        }
        for table in &self.tables {
            map.serialize_entry(table.title, table)?;
        }
        map.end()
    }
}

/// The rows, as objects keyed by the column names in column order.
impl Serialize for Table<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.rows.iter().map(|cells| Row {
            columns: self.columns,
            cells,
        }))
    }
}

struct Row<'t, 'a> {
    columns: &'static [&'static str],
    cells: &'t [Cell<'a>],
}

impl Serialize for Row<'_, '_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.columns.iter().zip(self.cells))
    }
}
