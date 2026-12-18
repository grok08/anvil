//! Pure chart artifact normalization, typed sorting and CSV serialization.
//!
//! Mirrors `parseChartArtifact`, `chartSpecToCsv` and the table sorting in
//! `apps/web/src/components/ChartArtifactView.tsx`. Helpers borrow or clone
//! protocol DTOs and never touch the filesystem or GPU. Row maps arrive as
//! `BTreeMap`s from the protocol layer, so automatically derived column order
//! is stable lexicographic key order. String comparisons use Unicode scalar
//! order instead of the locale-dependent web `localeCompare`.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fmt;

use serde_json::Value;

use crate::protocol::artifacts::{
    ChartArtifactSpec, ChartColumnSpec, ChartColumnType, ChartRow, ChartRowValue, ChartSeriesSpec,
    ChartType,
};

/// Default series colors in selection order, matching the web palette.
pub const CHART_PALETTE: [&str; 6] = [
    "var(--brand)",
    "#38bdf8",
    "#34d399",
    "#a78bfa",
    "#fb7185",
    "#f97316",
];

/// Normalized column metadata in documented order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedChartColumn {
    pub key: String,
    pub label: String,
    pub column_type: Option<ChartColumnType>,
}

/// Normalized series metadata with a resolved label and color.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedChartSeries {
    pub key: String,
    pub label: String,
    pub color: String,
}

/// Chart specification ready for rendering, sorting and CSV export.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedChartSpec {
    pub chart_type: ChartType,
    pub title: String,
    pub subtitle: Option<String>,
    pub x_label: Option<String>,
    pub y_label: Option<String>,
    pub x_key: String,
    pub columns: Vec<NormalizedChartColumn>,
    pub series: Vec<NormalizedChartSeries>,
    pub rows: Vec<ChartRow>,
    pub sortable: bool,
    pub show_table: bool,
    pub export_csv: bool,
}

/// Readable failure returned for malformed JSON or schema-invalid charts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChartParseError {
    pub error: String,
    pub formatted_source: String,
}

impl fmt::Display for ChartParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.error)
    }
}

impl std::error::Error for ChartParseError {}

/// Result of parsing raw chart artifact content.
pub type ChartParseResult = Result<NormalizedChartSpec, ChartParseError>;

/// Direction for typed column sorting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortDirection {
    #[default]
    Asc,
    Desc,
}

fn trimmed_text(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn number_to_string(number: &serde_json::Number) -> String {
    if let Some(value) = number.as_i64() {
        return value.to_string();
    }
    if let Some(value) = number.as_u64() {
        return value.to_string();
    }
    let value = number.as_f64().unwrap_or(0.0);
    if value == 0.0 {
        return "0".to_owned();
    }
    let text = number.to_string();
    text.strip_suffix(".0").map_or(text.clone(), str::to_owned)
}

/// Formats a cell the way JavaScript `String(value ?? "")` does for chart values.
fn chart_value_to_string(value: Option<&ChartRowValue>) -> String {
    match value {
        None | Some(ChartRowValue::Null) => String::new(),
        Some(ChartRowValue::String(text)) => text.clone(),
        Some(ChartRowValue::Bool(flag)) => flag.to_string(),
        Some(ChartRowValue::Number(number)) => number_to_string(number),
    }
}

/// Parses a chart cell as a number like the web `asNumber` helper.
///
/// Finite JSON numbers pass through. Strings are trimmed, nonempty, stripped of
/// `$`, `,` and `%` characters and parsed as a finite decimal number. Matches
/// JavaScript `Number("") == 0` for strings containing only currency/percent
/// punctuation after a nonempty trim.
pub fn chart_value_as_number(value: Option<&ChartRowValue>) -> Option<f64> {
    match value? {
        ChartRowValue::Number(number) => number.as_f64().filter(|number| number.is_finite()),
        ChartRowValue::String(text) => {
            if text.trim().is_empty() {
                return None;
            }
            let cleaned: String = text
                .chars()
                .filter(|character| !matches!(character, '$' | ',' | '%'))
                .collect();
            let cleaned = cleaned.trim();
            if cleaned.is_empty() {
                return Some(0.0);
            }
            cleaned
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
        }
        ChartRowValue::Bool(_) | ChartRowValue::Null => None,
    }
}

/// Compares two cells for sorting: numeric when both parse as numbers, otherwise
/// lexicographic string comparison.
fn compare_chart_values(left: Option<&ChartRowValue>, right: Option<&ChartRowValue>) -> Ordering {
    match (chart_value_as_number(left), chart_value_as_number(right)) {
        (Some(left_number), Some(right_number)) => left_number
            .partial_cmp(&right_number)
            .unwrap_or(Ordering::Equal),
        _ => chart_value_to_string(left).cmp(&chart_value_to_string(right)),
    }
}

fn escape_csv_text(text: &str) -> String {
    if text
        .chars()
        .any(|character| matches!(character, '"' | ',' | '\r' | '\n'))
    {
        let mut escaped = String::with_capacity(text.len() + 2);
        escaped.push('"');
        for character in text.chars() {
            if character == '"' {
                escaped.push('"');
            }
            escaped.push(character);
        }
        escaped.push('"');
        escaped
    } else {
        text.to_owned()
    }
}

fn column_from_spec(spec: &ChartColumnSpec) -> NormalizedChartColumn {
    match spec {
        ChartColumnSpec::Name(name) => NormalizedChartColumn {
            key: name.clone(),
            label: name.clone(),
            column_type: None,
        },
        ChartColumnSpec::Column(column) => NormalizedChartColumn {
            key: column.key.clone(),
            label: column.label.clone().unwrap_or_else(|| column.key.clone()),
            column_type: column.column_type,
        },
    }
}

fn has_numeric_value(rows: &[ChartRow], key: &str) -> bool {
    rows.iter().any(|row| {
        matches!(
            row.get(key),
            Some(ChartRowValue::Number(number))
                if number.as_f64().is_some_and(f64::is_finite)
        )
    })
}

/// Normalizes a decoded chart artifact spec following the web view behavior.
///
/// `data` takes precedence over `rows`. Explicit string columns become
/// `{key, label: key}`, object columns default their label to the key, and an
/// absent or empty `columns` list derives stable keys from the row maps.
/// Series defaults select numeric non-`xKey` columns, default colors/ labels
/// are resolved, a chart with no series becomes a table, and display flags
/// default to `true`. Raw row values are cloned unchanged.
pub fn normalize_chart_spec(spec: &ChartArtifactSpec) -> NormalizedChartSpec {
    let rows: &[ChartRow] = spec.data.as_deref().or(spec.rows.as_deref()).unwrap_or(&[]);

    let columns: Vec<NormalizedChartColumn> = match spec.columns.as_deref() {
        Some(entries) if !entries.is_empty() => entries.iter().map(column_from_spec).collect(),
        _ => {
            let mut keys = BTreeSet::new();
            for row in rows {
                keys.extend(row.keys().cloned());
            }
            keys.into_iter()
                .map(|key| NormalizedChartColumn {
                    label: key.clone(),
                    key,
                    column_type: None,
                })
                .collect()
        }
    };

    let x_key = spec.x_key.clone().unwrap_or_else(|| {
        columns
            .iter()
            .find(|column| {
                rows.iter()
                    .any(|row| matches!(row.get(&column.key), Some(ChartRowValue::String(_))))
            })
            .map(|column| column.key.clone())
            .or_else(|| columns.first().map(|column| column.key.clone()))
            .unwrap_or_else(|| "label".to_owned())
    });

    let raw_series: Vec<ChartSeriesSpec> = match spec.series.as_deref() {
        Some(entries) if !entries.is_empty() => entries.to_vec(),
        _ => columns
            .iter()
            .filter(|column| column.key != x_key && has_numeric_value(rows, &column.key))
            .map(|column| {
                ChartSeriesSpec::Series(crate::protocol::artifacts::ChartSeries {
                    key: column.key.clone(),
                    label: Some(column.label.clone()),
                    color: None,
                })
            })
            .collect(),
    };

    let series: Vec<NormalizedChartSeries> = raw_series
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let fallback_color = CHART_PALETTE[index % CHART_PALETTE.len()].to_owned();
            match entry {
                ChartSeriesSpec::Name(key) => {
                    let label = columns
                        .iter()
                        .find(|column| &column.key == key)
                        .map(|column| column.label.clone())
                        .unwrap_or_else(|| key.clone());
                    NormalizedChartSeries {
                        key: key.clone(),
                        label,
                        color: fallback_color,
                    }
                }
                ChartSeriesSpec::Series(series) => NormalizedChartSeries {
                    key: series.key.clone(),
                    label: series.label.clone().unwrap_or_else(|| series.key.clone()),
                    color: series.color.clone().unwrap_or(fallback_color),
                },
            }
        })
        .collect();

    let resolved_type = if spec.chart_type != ChartType::Table && series.is_empty() {
        ChartType::Table
    } else {
        spec.chart_type
    };
    let title = trimmed_text(spec.title.as_deref()).unwrap_or_else(|| {
        if resolved_type == ChartType::Table {
            "Data table".to_owned()
        } else {
            "Chart".to_owned()
        }
    });

    NormalizedChartSpec {
        chart_type: resolved_type,
        title,
        subtitle: trimmed_text(spec.subtitle.as_deref()),
        x_label: trimmed_text(spec.x_label.as_deref()),
        y_label: trimmed_text(spec.y_label.as_deref()),
        x_key,
        columns,
        series,
        rows: rows.to_vec(),
        sortable: spec.sortable.unwrap_or(true),
        show_table: spec.show_table.unwrap_or(true),
        export_csv: spec.export_csv.unwrap_or(true),
    }
}

/// Parses raw chart artifact JSON and normalizes it.
///
/// Invalid JSON returns the original raw text as `formatted_source`. Valid
/// JSON that fails the chart schema returns a pretty-printed JSON copy, like
/// `JSON.stringify(rawJson, null, 2)` in the web view.
pub fn parse_chart_artifact(raw_content: &str) -> ChartParseResult {
    let raw_json: Value = match serde_json::from_str(raw_content) {
        Ok(value) => value,
        Err(error) => {
            return Err(ChartParseError {
                error: error.to_string(),
                formatted_source: raw_content.to_owned(),
            });
        }
    };
    match serde_json::from_value::<ChartArtifactSpec>(raw_json.clone()) {
        Ok(spec) => Ok(normalize_chart_spec(&spec)),
        Err(error) => Err(ChartParseError {
            error: error.to_string(),
            formatted_source: serde_json::to_string_pretty(&raw_json)
                .unwrap_or_else(|_| raw_content.to_owned()),
        }),
    }
}

/// Sorts cloned rows by `column` using typed values, preserving input order for
/// equal comparisons. Sorting never mutates the source slice.
pub fn sort_chart_rows(rows: &[ChartRow], column: &str, direction: SortDirection) -> Vec<ChartRow> {
    let mut sorted = rows.to_vec();
    sorted.sort_by(|left, right| {
        let ordering = compare_chart_values(left.get(column), right.get(column));
        match direction {
            SortDirection::Asc => ordering,
            SortDirection::Desc => ordering.reverse(),
        }
    });
    sorted
}

/// Escapes a single CSV cell following the web `escapeCsvCell` rules.
fn escape_csv_cell(value: Option<&ChartRowValue>) -> String {
    escape_csv_text(&chart_value_to_string(value))
}

/// Serializes normalized columns and rows as CSV matching `chartSpecToCsv`.
///
/// The header uses column labels in column order. Each row emits one cell per
/// column, with missing/null values as empty strings, booleans as `true` or
/// `false`, and quoting only for cells containing quotes, commas or line
/// breaks. Lines are joined with `\n` and there is no trailing newline.
pub fn chart_spec_to_csv(spec: &NormalizedChartSpec) -> String {
    let header = spec
        .columns
        .iter()
        .map(|column| escape_csv_text(&column.label))
        .collect::<Vec<_>>()
        .join(",");
    let mut output = header;
    for row in &spec.rows {
        output.push('\n');
        for (index, column) in spec.columns.iter().enumerate() {
            if index > 0 {
                output.push(',');
            }
            output.push_str(&escape_csv_cell(row.get(&column.key)));
        }
    }
    output
}

impl NormalizedChartSpec {
    /// Returns rows sorted by `column`, or the original rows when `column` is
    /// absent or sorting is disabled by the artifact's `sortable` flag.
    pub fn sorted_rows(&self, column: Option<&str>, direction: SortDirection) -> Vec<ChartRow> {
        match column {
            Some(column) if self.sortable => sort_chart_rows(&self.rows, column, direction),
            _ => self.rows.clone(),
        }
    }

    /// Serializes this normalized spec as CSV.
    pub fn to_csv(&self) -> String {
        chart_spec_to_csv(self)
    }
}
