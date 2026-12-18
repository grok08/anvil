//! Native chart and sortable table views for completed chart artifacts (task 08.03).
//!
//! Parsing and normalization come from `anvil-client` (`08.01`). Bar and line charts are drawn
//! with the pinned `rune_kit::BarChart` and `rune_kit::LineChart` widgets; tables use native
//! Rune rows and text with semantic table/row/columnheader/cell roles. Area and pie are not
//! provided natively by the pinned renderer, so they map to a clearly labeled table while the
//! requested type stays selected. Selection, hidden series and table sorting live in `AppState`
//! keyed by the scoped card prefix so resize and theme rebuilds preserve them.

use std::collections::BTreeSet;

use anvil_client::protocol::artifacts::{ChartColumnType, ChartRow, ChartRowValue, ChartType};
use anvil_client::{
    NormalizedChartSeries, NormalizedChartSpec, SortDirection, chart_value_as_number,
    parse_chart_artifact,
};
use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::{BarChart, Kit, LineChart};

use crate::app::AppState;
use crate::export::{ExportFormat, chart_csv_export_bytes, export_button_key, export_label};
use crate::theme::AnvilTokens;
use crate::views::artifacts::CompletedArtifact;

/// Chart-type switcher order, matching the web artifact view.
pub const CHART_TYPES: [ChartType; 5] = [
    ChartType::Bar,
    ChartType::Line,
    ChartType::Area,
    ChartType::Pie,
    ChartType::Table,
];

/// Persisted per-scoped-card chart UI state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChartViewState {
    /// Requested chart type; `None` uses the normalized artifact type. Unsupported `Area`/`Pie`
    /// overrides stay stored even while their table fallback renders.
    pub chart_type: Option<ChartType>,
    /// Series keys the user hid from bar/line charts. At least one series stays visible.
    pub hidden_series: BTreeSet<String>,
    /// Table sort column, or `None` for original row order.
    pub sort_column: Option<String>,
    pub sort_direction: SortDirection,
}

/// Human-readable chart type word used in controls and fallback labels.
pub fn chart_type_label(chart_type: ChartType) -> &'static str {
    match chart_type {
        ChartType::Bar => "Bar",
        ChartType::Line => "Line",
        ChartType::Area => "Area",
        ChartType::Pie => "Pie",
        ChartType::Table => "Table",
    }
}

/// Lowercase wire/type word for stable element keys.
pub fn chart_type_slug(chart_type: ChartType) -> &'static str {
    match chart_type {
        ChartType::Bar => "bar",
        ChartType::Line => "line",
        ChartType::Area => "area",
        ChartType::Pie => "pie",
        ChartType::Table => "table",
    }
}

/// Stable key for the chart preview root (same key as the artifact card's preview wrapper).
pub fn chart_preview_key(prefix: &str) -> String {
    format!("{prefix}-preview")
}

/// Stable key for one chart title text.
pub fn chart_title_key(prefix: &str) -> String {
    format!("{prefix}-chart-title")
}

/// Stable key for one chart subtitle text.
pub fn chart_subtitle_key(prefix: &str) -> String {
    format!("{prefix}-chart-subtitle")
}

/// Stable key for one chart type switcher button.
pub fn chart_type_button_key(prefix: &str, chart_type: ChartType) -> String {
    format!("{prefix}-chart-type-{}", chart_type_slug(chart_type))
}

/// Stable key for one series visibility toggle button.
pub fn chart_series_toggle_key(prefix: &str, series_key: &str) -> String {
    format!("{prefix}-series-toggle-{series_key}")
}

/// Stable key for one native bar chart (one visible series).
pub fn chart_bar_chart_key(prefix: &str, series_key: &str) -> String {
    format!("{prefix}-bar-{series_key}")
}

/// Stable key for the native line chart.
pub fn chart_line_chart_key(prefix: &str) -> String {
    format!("{prefix}-line")
}

/// Stable key for the full category labels listed when native x ticks are truncated.
pub fn chart_categories_key(prefix: &str) -> String {
    format!("{prefix}-chart-categories")
}

/// Stable key for the clear label shown when Area or Pie maps to its table fallback.
pub fn chart_fallback_label_key(prefix: &str) -> String {
    format!("{prefix}-chart-fallback-label")
}

/// Stable key for the readable chart parse failure notice.
pub fn chart_error_key(prefix: &str) -> String {
    format!("{prefix}-chart-error")
}

/// Stable key for the formatted source shown beside a chart parse failure.
pub fn chart_error_source_key(prefix: &str) -> String {
    format!("{prefix}-chart-error-source")
}

/// Stable key for one chart's table (both the normal table and the Area/Pie fallback).
pub fn chart_table_key(prefix: &str) -> String {
    format!("{prefix}-table")
}

/// Stable key for one table header row.
pub fn chart_table_header_key(prefix: &str) -> String {
    format!("{prefix}-table-header")
}

/// Stable key for one table column header cell.
pub fn chart_table_column_key(prefix: &str, column_key: &str) -> String {
    format!("{prefix}-table-col-{column_key}")
}

/// Stable key for one sortable table column header button.
pub fn chart_table_sort_key(prefix: &str, column_key: &str) -> String {
    format!("{prefix}-table-sort-{column_key}")
}

/// Stable key for one table data row.
pub fn chart_table_row_key(prefix: &str, row_index: usize) -> String {
    format!("{prefix}-table-row-{row_index}")
}

/// Stable key for one table data cell.
pub fn chart_table_cell_key(prefix: &str, row_index: usize, column_key: &str) -> String {
    format!("{prefix}-table-cell-{row_index}-{column_key}")
}

/// Stable key for the table sorting/original-order status line.
pub fn chart_table_status_key(prefix: &str) -> String {
    format!("{prefix}-table-status")
}

fn number_text(value: &ChartRowValue) -> String {
    match value {
        ChartRowValue::Number(number) => {
            if let Some(value) = number.as_i64() {
                return value.to_string();
            }
            if let Some(value) = number.as_u64() {
                return value.to_string();
            }
            let text = number.to_string();
            let trimmed = text.strip_suffix(".0").unwrap_or(&text);
            if trimmed == "-0" {
                "0".to_owned()
            } else {
                trimmed.to_owned()
            }
        }
        ChartRowValue::String(value) => value.clone(),
        ChartRowValue::Bool(value) => value.to_string(),
        ChartRowValue::Null => String::new(),
    }
}

fn plain_value_string(value: &ChartRowValue) -> String {
    match value {
        ChartRowValue::String(value) => value.clone(),
        ChartRowValue::Number(_) => number_text(value),
        ChartRowValue::Bool(value) => value.to_string(),
        ChartRowValue::Null => String::new(),
    }
}

fn group_thousands(digits: &str) -> String {
    if !digits.chars().all(|ch| ch.is_ascii_digit()) || digits.is_empty() {
        return digits.to_owned();
    }
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    let first = digits.len() % 3;
    if first > 0 {
        grouped.push_str(&digits[..first]);
    }
    for (index, chunk) in digits.as_bytes()[first..].chunks(3).enumerate() {
        if first > 0 || index > 0 {
            grouped.push(',');
        }
        grouped.push_str(std::str::from_utf8(chunk).unwrap_or_default());
    }
    grouped
}

fn format_plain_number(text: &str) -> String {
    let (sign, body) = match text.strip_prefix('-') {
        Some(body) => ("-", body),
        None => ("", text),
    };
    if let Some((integer, fraction)) = body.split_once('.') {
        let fraction = fraction.trim_end_matches('0');
        if fraction.is_empty() {
            format!("{sign}{}", group_thousands(integer))
        } else {
            format!("{sign}{}.{fraction}", group_thousands(integer))
        }
    } else {
        format!("{sign}{}", group_thousands(body))
    }
}

fn format_currency(value: f64) -> String {
    let value = if value.is_finite() { value } else { 0.0 };
    let sign = if value < 0.0 { "-" } else { "" };
    let fixed = format!("{:.2}", value.abs());
    let (integer, fraction) = fixed.split_once('.').unwrap_or((fixed.as_str(), "00"));
    format!("{sign}${}.{fraction}", group_thousands(integer))
}

/// Formats one table cell the way the web artifact view displays it.
///
/// Currency numbers render with two decimals and grouping, percent numbers with one decimal,
/// other numbers with grouping, missing/null cells as an em dash, and strings/booleans verbatim.
pub fn format_chart_cell(
    value: Option<&ChartRowValue>,
    column_type: Option<ChartColumnType>,
) -> String {
    match value {
        None | Some(ChartRowValue::Null) => "—".to_owned(),
        Some(ChartRowValue::String(value)) => value.clone(),
        Some(ChartRowValue::Bool(value)) => value.to_string(),
        Some(value @ ChartRowValue::Number(_)) => {
            let number = chart_value_as_number(Some(value))
                .filter(|number| number.is_finite())
                .unwrap_or(0.0);
            match column_type {
                Some(ChartColumnType::Currency) => format_currency(number),
                Some(ChartColumnType::Percent) => format!("{number:.1}%"),
                _ => format_plain_number(&number_text(value)),
            }
        }
    }
}

fn category_label(row: &ChartRow, x_key: &str, index: usize) -> String {
    match row.get(x_key) {
        None | Some(ChartRowValue::Null) => (index + 1).to_string(),
        Some(value) => plain_value_string(value),
    }
}

/// Matches the web tick label truncation for long category names (`> 12` chars -> `…`).
fn display_category_label(label: &str) -> String {
    if label.chars().count() <= 12 {
        label.to_owned()
    } else {
        let mut short: String = label.chars().take(11).collect();
        short.push('…');
        short
    }
}

fn category_legend(
    prefix: &str,
    spec: &NormalizedChartSpec,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> Option<El> {
    let labels: Vec<String> = spec
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| category_label(row, &spec.x_key, index))
        .collect();
    if labels.iter().all(|label| label.chars().count() <= 12) {
        return None;
    }
    Some(
        text(format!("Category labels: {}", labels.join(" · ")))
            .key(chart_categories_key(prefix))
            .font(kit.ty.caption())
            .color(tokens.muted_foreground)
            .wrap()
            .w_full()
            .min_w(0.0),
    )
}

fn resolve_series_color(color: &str, palette_index: usize, tokens: &AnvilTokens) -> Color {
    let color = color.trim();
    if color.eq_ignore_ascii_case("var(--brand)") {
        return tokens.brand;
    }
    if let Some(parsed) = rune::color::hex(color) {
        return parsed;
    }
    match anvil_client::CHART_PALETTE.get(palette_index).copied() {
        Some("var(--brand)") | None => tokens.brand,
        Some(fallback) => rune::color::hex(fallback).unwrap_or(tokens.brand),
    }
}

fn chart_value(row: &ChartRow, key: &str) -> f32 {
    chart_value_as_number(row.get(key))
        .filter(|value| value.is_finite())
        .map(|value| value as f32)
        .filter(|value| value.is_finite())
        .unwrap_or(0.0)
}

fn effective_hidden(spec: &NormalizedChartSpec, hidden: &BTreeSet<String>) -> BTreeSet<String> {
    let hidden: BTreeSet<String> = hidden
        .iter()
        .filter(|key| spec.series.iter().any(|series| &series.key == *key))
        .cloned()
        .collect();
    if !spec.series.is_empty() && hidden.len() >= spec.series.len() {
        BTreeSet::new()
    } else {
        hidden
    }
}

fn chart_accessible_label(spec: &NormalizedChartSpec, series_label: Option<&str>) -> String {
    let mut label = String::from(&spec.title);
    if let Some(series_label) = series_label {
        label.push_str(" — ");
        label.push_str(series_label);
    }
    match (&spec.x_label, &spec.y_label) {
        (Some(x), Some(y)) => {
            label.push_str(&format!(" (x: {x}, y: {y})"));
        }
        (Some(x), None) => label.push_str(&format!(" (x: {x})")),
        (None, Some(y)) => label.push_str(&format!(" (y: {y})")),
        (None, None) => {}
    }
    label
}

fn chart_type_button(
    prefix: &str,
    chart_type: ChartType,
    active: bool,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let label = chart_type_label(chart_type);
    let prefix_owned = prefix.to_owned();
    let visible_label = if active {
        format!("{label} ✓")
    } else {
        label.to_owned()
    };
    let description = if active {
        format!("Selected chart type: {label}")
    } else {
        format!("Show {label} chart")
    };
    el().key(chart_type_button_key(prefix, chart_type))
        .role("button")
        .label(format!("Chart type: {label}"))
        .description(description)
        .checked(active)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(if active {
            tokens.accent
        } else {
            kit.c.bg_button_neutral
        })
        .border(1.0, kit.c.border_base)
        .on_press(move |state: &mut AppState| {
            state.chart_view_state(&prefix_owned).chart_type = Some(chart_type);
        })
        .child(
            text(visible_label)
                .font(kit.ty.small_medium)
                .color(if active {
                    tokens.foreground
                } else {
                    tokens.text_secondary
                })
                .truncate(),
        )
}

#[allow(clippy::too_many_arguments)]
fn series_toggle_button(
    prefix: &str,
    series: &NormalizedChartSeries,
    palette_index: usize,
    visible: bool,
    last_visible: bool,
    total_series: usize,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let prefix_owned = prefix.to_owned();
    let series_key = series.key.clone();
    let description = if !visible {
        format!("Series {} hidden — activate to show", series.label)
    } else if last_visible {
        format!(
            "Series {} visible — the last visible series stays shown",
            series.label
        )
    } else {
        format!("Series {} visible — activate to hide", series.label)
    };
    let visible_text = if visible {
        format!("{} ✓", series.label)
    } else {
        format!("{} (hidden)", series.label)
    };
    let swatch = el()
        .size(8.0, 8.0)
        .radius(2.0)
        .fill(resolve_series_color(&series.color, palette_index, tokens))
        .a11y_hidden();
    el().key(chart_series_toggle_key(prefix, &series.key))
        .role("button")
        .label(format!("Toggle series {}", series.label))
        .description(description)
        .checked(visible)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .gap(4.0)
        .items_center()
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(if visible {
            kit.c.bg_button_neutral
        } else {
            tokens.surface_sunken
        })
        .border(1.0, kit.c.border_base)
        .on_press(move |state: &mut AppState| {
            let entry = state.chart_view_state(&prefix_owned);
            if entry.hidden_series.contains(&series_key) {
                entry.hidden_series.remove(&series_key);
            } else if entry.hidden_series.len() + 1 < total_series {
                entry.hidden_series.insert(series_key.clone());
            }
        })
        .child(swatch)
        .child(
            text(visible_text)
                .font(kit.ty.caption())
                .color(if visible {
                    kit.c.text_base
                } else {
                    tokens.muted_foreground
                })
                .truncate(),
        )
}

fn render_bar_charts(
    prefix: &str,
    spec: &NormalizedChartSpec,
    visible_series: &[&NormalizedChartSeries],
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let mut charts = col()
        .key(format!("{prefix}-bar-charts"))
        .w_full()
        .min_w(0.0)
        .gap(8.0);
    for (visible_index, series) in visible_series.iter().enumerate() {
        let palette_index = spec
            .series
            .iter()
            .position(|candidate| candidate.key == series.key)
            .unwrap_or(visible_index);
        let color = resolve_series_color(&series.color, palette_index, tokens);
        let mut chart = BarChart::new(chart_bar_chart_key(prefix, &series.key))
            .label(chart_accessible_label(spec, Some(&series.label)))
            .height(130.0)
            .color(color);
        for (row_index, row) in spec.rows.iter().enumerate() {
            let label = display_category_label(&category_label(row, &spec.x_key, row_index));
            chart = chart.bar(label, chart_value(row, &series.key));
        }
        charts = charts.child(chart.build(kit));
    }
    charts
}

fn render_line_chart(
    prefix: &str,
    spec: &NormalizedChartSpec,
    visible_series: &[&NormalizedChartSeries],
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let labels: Vec<String> = spec
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| display_category_label(&category_label(row, &spec.x_key, index)))
        .collect();
    let mut chart = LineChart::new(chart_line_chart_key(prefix))
        .label(chart_accessible_label(spec, None))
        .labels(labels)
        .height(140.0);
    for (visible_index, series) in visible_series.iter().enumerate() {
        let palette_index = spec
            .series
            .iter()
            .position(|candidate| candidate.key == series.key)
            .unwrap_or(visible_index);
        let color = resolve_series_color(&series.color, palette_index, tokens);
        let values: Vec<f32> = spec
            .rows
            .iter()
            .map(|row| chart_value(row, &series.key))
            .collect();
        chart = chart.series_colored(series.label.clone(), values, color);
    }
    chart.build(kit)
}

fn fallback_table_label(
    prefix: &str,
    requested: ChartType,
    title: &str,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let requested_label = chart_type_label(requested);
    text(format!(
        "Requested chart type: {requested_label}. Native {requested_label} charts are not supported — showing {title} as a table."
    ))
    .key(chart_fallback_label_key(prefix))
    .role("status")
    .font(kit.ty.small_medium)
    .color(tokens.warning)
    .wrap()
    .w_full()
    .min_w(0.0)
}

#[allow(clippy::too_many_arguments)]
fn render_data_table(
    prefix: &str,
    spec: &NormalizedChartSpec,
    sort_column: Option<&str>,
    sort_direction: SortDirection,
    table_label: String,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let sorted_rows = spec.sorted_rows(sort_column, sort_direction);
    let column_count = spec.columns.len().max(1) as f32;
    let status_text = match sort_column {
        Some(column_key) => {
            let label = spec
                .columns
                .iter()
                .find(|column| column.key == column_key)
                .map(|column| column.label.as_str())
                .unwrap_or(column_key);
            let direction = if sort_direction == SortDirection::Asc {
                "ascending"
            } else {
                "descending"
            };
            format!("Sorted by {label}, {direction}")
        }
        None if spec.sortable => "Original row order".to_owned(),
        None => "Sorting disabled · original row order".to_owned(),
    };
    let status = text(status_text)
        .key(chart_table_status_key(prefix))
        .role("status")
        .font(kit.ty.caption())
        .color(tokens.muted_foreground)
        .wrap()
        .w_full()
        .min_w(0.0);

    let mut header_row = row()
        .key(chart_table_header_key(prefix))
        .role("row")
        .w_full()
        .min_w(0.0)
        .items_start();
    for column in &spec.columns {
        let is_sorted = sort_column == Some(column.key.as_str());
        let mut header_cell = col()
            .key(chart_table_column_key(prefix, &column.key))
            .role("columnheader")
            .label(column.label.clone())
            .w_frac(1.0 / column_count)
            .min_w(0.0)
            .padding(2.0);
        if is_sorted {
            header_cell = header_cell.sorted(Some(sort_direction == SortDirection::Asc));
        }
        if spec.sortable {
            let arrow = if is_sorted {
                if sort_direction == SortDirection::Asc {
                    "▲"
                } else {
                    "▼"
                }
            } else {
                "↕"
            };
            let direction_word = if sort_direction == SortDirection::Asc {
                "ascending"
            } else {
                "descending"
            };
            let description = if is_sorted {
                format!(
                    "Column {} sorted {direction_word}; activate to change sort",
                    column.label
                )
            } else {
                format!("Sort by {} ascending", column.label)
            };
            let prefix_owned = prefix.to_owned();
            let column_key = column.key.clone();
            let button = el()
                .key(chart_table_sort_key(prefix, &column.key))
                .role("button")
                .label(format!("Sort by {}", column.label))
                .description(description)
                .focusable(true)
                .tab_always(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, kit.c.border_focus)
                .w_full()
                .min_w(0.0)
                .px(4.0)
                .py(3.0)
                .radius(kit.radius.sm)
                .fill(if is_sorted {
                    tokens.accent
                } else {
                    kit.c.bg_button_neutral
                })
                .border(1.0, kit.c.border_base)
                .on_press(move |state: &mut AppState| {
                    let entry = state.chart_view_state(&prefix_owned);
                    if entry.sort_column.as_deref() == Some(column_key.as_str()) {
                        match entry.sort_direction {
                            SortDirection::Asc => {
                                entry.sort_direction = SortDirection::Desc;
                            }
                            SortDirection::Desc => {
                                entry.sort_column = None;
                                entry.sort_direction = SortDirection::Asc;
                            }
                        }
                    } else {
                        entry.sort_column = Some(column_key.clone());
                        entry.sort_direction = SortDirection::Asc;
                    }
                })
                .child(
                    text(format!("{} {}", column.label, arrow))
                        .font(kit.ty.small_medium)
                        .color(if is_sorted {
                            tokens.foreground
                        } else {
                            kit.c.text_base
                        })
                        .wrap()
                        .w_full()
                        .min_w(0.0),
                );
            header_cell = header_cell.child(button);
        } else {
            header_cell = header_cell.child(
                text(column.label.clone())
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .wrap()
                    .w_full()
                    .min_w(0.0),
            );
        }
        header_row = header_row.child(header_cell);
    }

    let mut body = col()
        .key(format!("{prefix}-table-body"))
        .role("rowgroup")
        .w_full()
        .min_w(0.0);
    for (row_index, row_data) in sorted_rows.iter().enumerate() {
        let mut table_row = row()
            .key(chart_table_row_key(prefix, row_index))
            .role("row")
            .w_full()
            .min_w(0.0)
            .items_start();
        for column in &spec.columns {
            let cell_text = format_chart_cell(row_data.get(&column.key), column.column_type);
            table_row = table_row.child(
                text(cell_text.clone())
                    .key(chart_table_cell_key(prefix, row_index, &column.key))
                    .role("cell")
                    .label(cell_text)
                    .font(kit.ty.caption())
                    .color(kit.c.text_base)
                    .wrap()
                    .w_frac(1.0 / column_count)
                    .min_w(0.0)
                    .padding(3.0),
            );
        }
        body = body.child(table_row);
    }

    col()
        .key(chart_table_key(prefix))
        .role("table")
        .label(table_label)
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .padding(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(status)
        .child(header_row)
        .child(body)
}

fn render_parse_error(
    prefix: &str,
    artifact: &CompletedArtifact<'_>,
    error: &anvil_client::ChartParseError,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let title = artifact.title().unwrap_or("Untitled chart");
    col()
        .key(chart_preview_key(prefix))
        .role("region")
        .label(format!("Chart preview: {title}"))
        .description("Invalid chart JSON")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(8.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text(format!(
                "Invalid chart JSON ({}) — showing formatted source.",
                error.error
            ))
            .key(chart_error_key(prefix))
            .role("alert")
            .font(kit.ty.small_medium)
            .color(tokens.warning)
            .wrap()
            .w_full()
            .min_w(0.0),
        )
        .child(
            text(error.formatted_source.clone())
                .key(chart_error_source_key(prefix))
                .font(kit.ty.mono)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0)
                .padding(6.0)
                .radius(kit.radius.md)
                .fill(kit.c.bg_base)
                .border(1.0, kit.c.border_base)
                .selectable(true),
        )
}

/// Renders one completed chart artifact preview from its raw JSON content.
pub fn render_chart_preview(
    state: &AppState,
    prefix: &str,
    artifact: &CompletedArtifact<'_>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let parsed = parse_chart_artifact(artifact.content());
    let spec = match parsed {
        Ok(spec) => spec,
        Err(error) => return render_parse_error(prefix, artifact, &error, kit, tokens),
    };
    let ui = state.chart_views.get(prefix).cloned().unwrap_or_default();
    let active_type = ui.chart_type.unwrap_or(spec.chart_type);
    let hidden = effective_hidden(&spec, &ui.hidden_series);
    let visible_series: Vec<&NormalizedChartSeries> = spec
        .series
        .iter()
        .filter(|series| !hidden.contains(&series.key))
        .collect();
    let can_plot = !spec.series.is_empty();
    let effective_sort_column = ui.sort_column.as_deref().filter(|column| {
        spec.sortable
            && spec
                .columns
                .iter()
                .any(|candidate| candidate.key == *column)
    });
    let effective_sort_direction = ui.sort_direction;

    let mut root = col()
        .key(chart_preview_key(prefix))
        .role("region")
        .label(format!("Chart preview: {}", spec.title))
        .description(format!(
            "Requested chart type: {}",
            chart_type_label(active_type)
        ))
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .padding(8.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base);

    let mut header = col()
        .key(format!("{prefix}-chart-header"))
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(spec.title.clone())
                .key(chart_title_key(prefix))
                .role("heading")
                .level(3)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    if let Some(subtitle) = &spec.subtitle {
        header = header.child(
            text(subtitle.clone())
                .key(chart_subtitle_key(prefix))
                .font(kit.ty.caption())
                .color(tokens.muted_foreground)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    root = root.child(header);

    if let Some(csv_bytes) = chart_csv_export_bytes(artifact.content()) {
        let prefix_owned = prefix.to_owned();
        let title_owned = Some(spec.title.clone());
        let csv_label = export_label(ExportFormat::Csv);
        let csv_button = el()
            .key(export_button_key(prefix, ExportFormat::Csv))
            .role("button")
            .label(csv_label.clone())
            .description(
                "Open a save dialog and export this chart's normalized CSV without opening it",
            )
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .px(8.0)
            .py(4.0)
            .radius(kit.radius.md)
            .fill(kit.c.bg_button_neutral)
            .border(1.0, kit.c.border_base)
            .on_press(move |_state: &mut AppState, tx: &mut Tx| {
                crate::export::show_export_dialog(
                    tx,
                    prefix_owned.clone(),
                    ExportFormat::Csv,
                    title_owned.clone(),
                    csv_bytes.clone(),
                );
            })
            .child(
                text(csv_label)
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .truncate(),
            );
        root = root.child(
            row()
                .key(format!("{prefix}-chart-export-actions"))
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .items_center()
                .flex_wrap()
                .child(csv_button),
        );
        if let Some(status) = crate::views::artifacts::export_status_view(
            state,
            prefix,
            ExportFormat::Csv,
            kit,
            tokens,
        ) {
            root = root.child(status);
        }
    }

    if can_plot {
        let mut type_row = row()
            .key(format!("{prefix}-chart-types"))
            .role("group")
            .label("Chart type")
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .flex_wrap();
        for chart_type in CHART_TYPES {
            type_row = type_row.child(chart_type_button(
                prefix,
                chart_type,
                active_type == chart_type,
                kit,
                tokens,
            ));
        }
        root = root.child(type_row);
    }

    let show_series_controls =
        can_plot && !matches!(active_type, ChartType::Table | ChartType::Pie);
    if show_series_controls {
        let total_series = spec.series.len();
        let mut series_row = row()
            .key(format!("{prefix}-chart-series"))
            .role("group")
            .label("Series visibility")
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .flex_wrap();
        for (index, series) in spec.series.iter().enumerate() {
            let visible = !hidden.contains(&series.key);
            let visible_count = spec
                .series
                .iter()
                .filter(|candidate| !hidden.contains(&candidate.key))
                .count();
            let last_visible = visible && visible_count <= 1;
            series_row = series_row.child(series_toggle_button(
                prefix,
                series,
                index,
                visible,
                last_visible,
                total_series,
                kit,
                tokens,
            ));
        }
        root = root.child(series_row);
    }

    let fallback_requested = matches!(active_type, ChartType::Area | ChartType::Pie);
    if fallback_requested {
        root = root.child(fallback_table_label(
            prefix,
            active_type,
            &spec.title,
            kit,
            tokens,
        ));
    }

    if !fallback_requested {
        match active_type {
            ChartType::Bar | ChartType::Line if !visible_series.is_empty() => {
                let chart = if active_type == ChartType::Bar {
                    render_bar_charts(prefix, &spec, &visible_series, kit, tokens)
                } else {
                    render_line_chart(prefix, &spec, &visible_series, kit, tokens)
                };
                root = root.child(chart);
                if let Some(legend) = category_legend(prefix, &spec, kit, tokens) {
                    root = root.child(legend);
                }
            }
            ChartType::Table => {}
            _ => {}
        }
    }

    let needs_table = fallback_requested
        || active_type == ChartType::Table
        || (active_type == ChartType::Bar || active_type == ChartType::Line) && spec.show_table
        || !can_plot;
    if needs_table {
        let table_label = if fallback_requested {
            format!(
                "{} {} fallback table",
                spec.title,
                chart_type_label(active_type)
            )
        } else {
            format!("{} data table", spec.title)
        };
        root = root.child(render_data_table(
            prefix,
            &spec,
            effective_sort_column,
            effective_sort_direction,
            table_label,
            kit,
            tokens,
        ));
    }

    root
}
