//! Table or JSON output. Every command builds a `Table`; `--json` prints the
//! same rows as an array of objects keyed by the column names.

use serde_json::{Map, Value};

use crate::error::Error;

pub struct Table {
    columns: &'static [&'static str],
    rows: Vec<Vec<String>>,
}

impl Table {
    pub fn new(columns: &'static [&'static str]) -> Self {
        Self {
            columns,
            rows: Vec::new(),
        }
    }

    pub fn row(&mut self, cells: Vec<String>) {
        debug_assert_eq!(cells.len(), self.columns.len());
        self.rows.push(cells);
    }

    pub fn print(&self, json: bool) -> Result<(), Error> {
        if json {
            let rows: Vec<Value> = self
                .rows
                .iter()
                .map(|cells| {
                    let object: Map<String, Value> = self
                        .columns
                        .iter()
                        .zip(cells)
                        .map(|(column, cell)| ((*column).to_owned(), Value::String(cell.clone())))
                        .collect();
                    Value::Object(object)
                })
                .collect();
            println!("{}", serde_json::to_string_pretty(&rows)?);
            return Ok(());
        }
        let widths: Vec<usize> = self
            .columns
            .iter()
            .enumerate()
            .map(|(index, column)| {
                self.rows
                    .iter()
                    .map(|cells| cells[index].chars().count())
                    .chain(std::iter::once(column.len()))
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        print_line(self.columns.iter().map(|c| (*c).to_owned()), &widths);
        for cells in &self.rows {
            print_line(cells.iter().cloned(), &widths);
        }
        Ok(())
    }
}

fn print_line(cells: impl Iterator<Item = String>, widths: &[usize]) {
    let line: Vec<String> = cells
        .zip(widths)
        .map(|(cell, width)| format!("{cell:<width$}"))
        .collect();
    println!("{}", line.join("  ").trim_end());
}
