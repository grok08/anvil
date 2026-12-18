use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anvil_client::protocol::artifacts::{
    ChartArtifactSpec, ChartColumnType, ChartRow, ChartRowValue, ChartType,
};
use anvil_client::{
    CHART_PALETTE, NormalizedChartColumn, NormalizedChartSeries, NormalizedChartSpec,
    SortDirection, chart_spec_to_csv, chart_value_as_number, normalize_chart_spec,
    parse_chart_artifact, sort_chart_rows,
};
use serde_json::{Value, json};

const BAR_CSV: &str = "quarter,Compute,Growth\nQ1,1200,0.12\nQ2,1450.5,0.2";
const EQUIVALENT_CSV: &str = "quarter,Compute,Growth\nQ1,1200,0.12\nQ2,1450,0.2";
const LINE_CSV: &str = "month,Latency\n2026-01,120.5\n2026-02,98";
const PIE_CSV: &str = "name,value\nA,40\nB,60";
const AREA_CSV: &str = "day,used\nMon,12\nTue,18";
const TABLE_CSV: &str = "name,value\nAlpha,1\nBeta,2";
const MIXED_CELLS_CSV: &str = "Item,\"Cost, USD\",Rate,Note\nAlpha,1200,0.125,\n\"Beta, Inc.\",\"$1,450.50\",12.5%,true\n\"Gamma \"\"quoted\"\"\",0,n/a,\"line1\nline2\"";
const MIXED_VALUES_CSV: &str = "Label,Amount,Flag\nTen,\"$1,000\",true\nTwo,10%,false\nNone,,\nAlpha,apple,true\nTwenty,20,false";

fn fixture_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(relative)
}

fn fixture_text(relative: &str) -> String {
    let path = fixture_path(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{relative}: {error}"))
}

fn fixture_json(relative: &str) -> Value {
    serde_json::from_str(&fixture_text(relative))
        .unwrap_or_else(|error| panic!("{relative}: {error}"))
}

fn parse_fixture(relative: &str) -> NormalizedChartSpec {
    let text = fixture_text(relative);
    parse_chart_artifact(&text).unwrap_or_else(|error| panic!("{relative}: {error}"))
}

fn column_strings(rows: &[ChartRow], key: &str) -> Vec<String> {
    rows.iter()
        .map(|row| match row.get(key) {
            Some(ChartRowValue::String(value)) => value.clone(),
            other => panic!("expected string column {key}, got {other:?}"),
        })
        .collect()
}

fn row_with_value(label: &str, value: ChartRowValue) -> ChartRow {
    let mut row = BTreeMap::new();
    row.insert("label".to_owned(), ChartRowValue::String(label.to_owned()));
    row.insert("value".to_owned(), value);
    row
}

#[test]
fn bar_fixture_normalizes_columns_series_flags_and_preserves_rows() {
    let spec = parse_fixture("charts/success/bar-data.json");
    assert_eq!(spec.chart_type, ChartType::Bar);
    assert_eq!(spec.title, "Quarterly Spend");
    assert_eq!(spec.subtitle.as_deref(), Some("Local fixture"));
    assert_eq!(spec.x_label.as_deref(), Some("Quarter"));
    assert_eq!(spec.y_label.as_deref(), Some("USD"));
    assert_eq!(spec.x_key, "quarter");
    assert_eq!(
        spec.columns,
        vec![
            NormalizedChartColumn {
                key: "quarter".to_owned(),
                label: "quarter".to_owned(),
                column_type: None,
            },
            NormalizedChartColumn {
                key: "compute".to_owned(),
                label: "Compute".to_owned(),
                column_type: Some(ChartColumnType::Currency),
            },
            NormalizedChartColumn {
                key: "growth".to_owned(),
                label: "Growth".to_owned(),
                column_type: Some(ChartColumnType::Percent),
            },
        ]
    );
    assert_eq!(
        spec.series,
        vec![
            NormalizedChartSeries {
                key: "compute".to_owned(),
                label: "Compute".to_owned(),
                color: "var(--brand)".to_owned(),
            },
            NormalizedChartSeries {
                key: "growth".to_owned(),
                label: "Growth".to_owned(),
                color: "#38bdf8".to_owned(),
            },
        ]
    );
    assert!(spec.sortable && spec.show_table && spec.export_csv);

    let decoded: ChartArtifactSpec =
        serde_json::from_value(fixture_json("charts/success/bar-data.json"))
            .expect("decode protocol fixture");
    assert_eq!(
        spec.rows,
        decoded.data.expect("fixture data rows"),
        "normalization must preserve raw rows exactly"
    );
    assert_eq!(spec.rows[0].get("active"), Some(&ChartRowValue::Bool(true)));
    assert_eq!(spec.rows[0].get("note"), Some(&ChartRowValue::Null));
    assert_eq!(
        spec.rows[1].get("note"),
        Some(&ChartRowValue::String("steady".to_owned()))
    );
    assert_eq!(
        spec.rows[1].get("active"),
        Some(&ChartRowValue::Bool(false))
    );

    let csv = spec.to_csv();
    assert_eq!(csv.as_bytes(), BAR_CSV.as_bytes());
    assert_eq!(chart_spec_to_csv(&spec), BAR_CSV);
    assert_eq!(
        csv.lines().next(),
        Some("quarter,Compute,Growth"),
        "header must follow explicit column order and labels"
    );
    assert!(
        !csv.contains("active") && !csv.contains("note"),
        "row keys outside explicit columns must not appear in CSV"
    );
}

#[test]
fn data_and_rows_forms_normalize_identically_and_data_takes_precedence() {
    let data_spec = parse_fixture("charts/success/equivalent-data.json");
    let rows_spec = parse_fixture("charts/success/equivalent-rows.json");
    assert_eq!(data_spec, rows_spec);
    assert_eq!(data_spec.to_csv().as_bytes(), EQUIVALENT_CSV.as_bytes());
    assert_eq!(rows_spec.to_csv(), EQUIVALENT_CSV);
    assert_eq!(data_spec.rows.len(), 2);
    assert_eq!(rows_spec.rows.len(), 2);
    assert_eq!(
        data_spec
            .series
            .iter()
            .map(|s| s.key.as_str())
            .collect::<Vec<_>>(),
        vec!["compute", "growth"]
    );

    let spec = parse_fixture("charts/success/data-takes-precedence.json");
    assert_eq!(spec.chart_type, ChartType::Line);
    assert_eq!(spec.title, "Data wins");
    assert_eq!(spec.rows.len(), 1);
    assert_eq!(
        spec.rows[0].get("x"),
        Some(&ChartRowValue::String("kept".to_owned()))
    );
    assert_eq!(
        spec.rows[0].get("y"),
        Some(&ChartRowValue::Number(serde_json::Number::from(1)))
    );
    assert_eq!(spec.x_key, "x");
    assert_eq!(
        spec.columns
            .iter()
            .map(|column| column.key.as_str())
            .collect::<Vec<_>>(),
        vec!["x", "y"]
    );
    assert_eq!(
        spec.series
            .iter()
            .map(|s| s.key.as_str())
            .collect::<Vec<_>>(),
        vec!["y"]
    );
    assert_eq!(spec.to_csv().as_bytes(), b"x,y\nkept,1");
}

#[test]
fn default_columns_series_xkey_titles_and_flags_follow_web_rules() {
    let pie = parse_fixture("charts/success/pie-data.json");
    assert_eq!(pie.chart_type, ChartType::Pie);
    assert_eq!(pie.title, "Share");
    assert_eq!(pie.subtitle, None);
    assert_eq!(pie.x_label, None);
    assert_eq!(pie.y_label, None);
    assert_eq!(pie.x_key, "name");
    assert_eq!(
        pie.columns
            .iter()
            .map(|column| (
                column.key.as_str(),
                column.label.as_str(),
                column.column_type
            ))
            .collect::<Vec<_>>(),
        vec![("name", "name", None), ("value", "value", None)]
    );
    assert_eq!(
        pie.series,
        vec![NormalizedChartSeries {
            key: "value".to_owned(),
            label: "value".to_owned(),
            color: CHART_PALETTE[0].to_owned(),
        }]
    );
    assert!(pie.sortable && pie.show_table && pie.export_csv);
    assert_eq!(pie.to_csv().as_bytes(), PIE_CSV.as_bytes());

    let area = parse_fixture("charts/success/area-data.json");
    assert_eq!(area.chart_type, ChartType::Area);
    assert_eq!(area.title, "Storage");
    assert_eq!(area.x_key, "day");
    assert_eq!(
        area.columns
            .iter()
            .map(|column| column.label.as_str())
            .collect::<Vec<_>>(),
        vec!["day", "used"]
    );
    assert_eq!(
        area.series,
        vec![NormalizedChartSeries {
            key: "used".to_owned(),
            label: "used".to_owned(),
            color: CHART_PALETTE[0].to_owned(),
        }]
    );
    assert_eq!(area.to_csv().as_bytes(), AREA_CSV.as_bytes());

    let line = parse_fixture("charts/success/line-rows.json");
    assert_eq!(line.chart_type, ChartType::Line);
    assert_eq!(line.title, "Latency");
    assert_eq!(line.x_key, "month");
    assert_eq!(
        line.columns,
        vec![
            NormalizedChartColumn {
                key: "month".to_owned(),
                label: "month".to_owned(),
                column_type: Some(ChartColumnType::Date),
            },
            NormalizedChartColumn {
                key: "latency".to_owned(),
                label: "Latency".to_owned(),
                column_type: Some(ChartColumnType::Number),
            },
        ]
    );
    assert_eq!(
        line.series,
        vec![NormalizedChartSeries {
            key: "latency".to_owned(),
            label: "Latency".to_owned(),
            color: CHART_PALETTE[0].to_owned(),
        }]
    );
    assert!(!line.sortable);
    assert!(!line.show_table);
    assert!(!line.export_csv);
    assert_eq!(line.to_csv().as_bytes(), LINE_CSV.as_bytes());

    let table = parse_fixture("charts/success/table-rows.json");
    assert_eq!(table.chart_type, ChartType::Table);
    assert_eq!(table.title, "Items");
    assert_eq!(table.x_key, "name");
    assert_eq!(
        table
            .columns
            .iter()
            .map(|column| column.label.as_str())
            .collect::<Vec<_>>(),
        vec!["name", "value"]
    );
    assert_eq!(
        table
            .series
            .iter()
            .map(|s| s.key.as_str())
            .collect::<Vec<_>>(),
        vec!["value"]
    );
    assert_eq!(table.to_csv().as_bytes(), TABLE_CSV.as_bytes());

    let empty_columns = parse_fixture("charts/success/columns-empty.json");
    assert_eq!(empty_columns.chart_type, ChartType::Bar);
    assert_eq!(empty_columns.title, "Empty columns");
    assert_eq!(empty_columns.x_key, "label");
    assert_eq!(
        empty_columns
            .columns
            .iter()
            .map(|column| (column.key.as_str(), column.label.as_str()))
            .collect::<Vec<_>>(),
        vec![("label", "label"), ("value", "value")]
    );
    assert_eq!(
        empty_columns
            .series
            .iter()
            .map(|s| s.key.as_str())
            .collect::<Vec<_>>(),
        vec!["value"]
    );
    assert_eq!(empty_columns.to_csv().as_bytes(), b"label,value\nA,1\nB,2");

    let no_series = parse_fixture("charts/success/no-series-table.json");
    assert_eq!(
        no_series.chart_type,
        ChartType::Table,
        "a chart with no series resolves to table"
    );
    assert_eq!(no_series.title, "Data table");
    assert!(no_series.series.is_empty());
    assert_eq!(no_series.x_key, "name");
    assert_eq!(
        no_series
            .columns
            .iter()
            .map(|column| column.label.as_str())
            .collect::<Vec<_>>(),
        vec!["name", "status"]
    );
    assert!(no_series.sortable && no_series.show_table && no_series.export_csv);
    assert_eq!(
        no_series.to_csv().as_bytes(),
        b"name,status\nAlpha,ok\nBeta,failed"
    );

    let numeric_strings = parse_chart_artifact(
        &json!({
            "type": "line",
            "data": [
                { "label": "A", "value": "$10" },
                { "label": "B", "value": "10%" }
            ]
        })
        .to_string(),
    )
    .expect("numeric strings are valid row values");
    assert_eq!(numeric_strings.chart_type, ChartType::Table);
    assert_eq!(numeric_strings.title, "Data table");
    assert!(
        numeric_strings.series.is_empty(),
        "automatic series only detects JSON numbers, matching isNumericValue"
    );
    assert_eq!(numeric_strings.x_key, "label");
    assert_eq!(
        numeric_strings.to_csv().as_bytes(),
        b"label,value\nA,$10\nB,10%"
    );

    let explicit_series = parse_chart_artifact(
        &json!({
            "type": "bar",
            "columns": ["quarter", "alpha", "beta"],
            "series": [{ "key": "alpha" }, { "key": "beta", "color": "#fff" }],
            "data": [{ "quarter": "Q1", "alpha": 1, "beta": 2 }]
        })
        .to_string(),
    )
    .expect("series objects with defaults");
    assert_eq!(
        explicit_series.series,
        vec![
            NormalizedChartSeries {
                key: "alpha".to_owned(),
                label: "alpha".to_owned(),
                color: CHART_PALETTE[0].to_owned(),
            },
            NormalizedChartSeries {
                key: "beta".to_owned(),
                label: "beta".to_owned(),
                color: "#fff".to_owned(),
            },
        ]
    );

    let palette_cycle = parse_chart_artifact(
        &json!({
            "type": "bar",
            "columns": ["x", "a", "b", "c", "d", "e", "f", "g"],
            "series": ["a", "b", "c", "d", "e", "f", "g"],
            "data": [{ "x": "row", "a": 1, "b": 2, "c": 3, "d": 4, "e": 5, "f": 6, "g": 7 }]
        })
        .to_string(),
    )
    .expect("palette cycling chart");
    let colors: Vec<&str> = palette_cycle
        .series
        .iter()
        .map(|series| series.color.as_str())
        .collect();
    assert_eq!(colors[0], CHART_PALETTE[0]);
    assert_eq!(colors[5], CHART_PALETTE[5]);
    assert_eq!(colors[6], CHART_PALETTE[0]);

    let trimmed = parse_chart_artifact(
        &json!({
            "type": "bar",
            "title": "  Spaced Title  ",
            "subtitle": "  Subtitle  ",
            "xLabel": "  Axis X  ",
            "yLabel": "   ",
            "data": [{ "x": "a", "y": 1 }]
        })
        .to_string(),
    )
    .expect("trimmed labels");
    assert_eq!(trimmed.title, "Spaced Title");
    assert_eq!(trimmed.subtitle.as_deref(), Some("Subtitle"));
    assert_eq!(trimmed.x_label.as_deref(), Some("Axis X"));
    assert_eq!(trimmed.y_label, None);
}

#[test]
fn mixed_currency_percent_cells_and_csv_quoting_match_exact_bytes() {
    let spec = parse_fixture("charts/success/currency-percent-cells.json");
    assert_eq!(spec.chart_type, ChartType::Table);
    assert_eq!(spec.title, "Mixed cells");
    assert_eq!(spec.x_key, "item");
    assert_eq!(
        spec.columns,
        vec![
            NormalizedChartColumn {
                key: "item".to_owned(),
                label: "Item".to_owned(),
                column_type: None,
            },
            NormalizedChartColumn {
                key: "cost".to_owned(),
                label: "Cost, USD".to_owned(),
                column_type: Some(ChartColumnType::Currency),
            },
            NormalizedChartColumn {
                key: "rate".to_owned(),
                label: "Rate".to_owned(),
                column_type: Some(ChartColumnType::Percent),
            },
            NormalizedChartColumn {
                key: "note".to_owned(),
                label: "Note".to_owned(),
                column_type: None,
            },
        ]
    );
    assert_eq!(
        spec.series
            .iter()
            .map(|s| s.key.as_str())
            .collect::<Vec<_>>(),
        vec!["cost", "rate"]
    );
    assert_eq!(spec.series[1].color, CHART_PALETTE[1]);
    assert!(!spec.sortable);
    assert!(spec.show_table);
    assert!(spec.export_csv);

    assert_eq!(spec.rows.len(), 3);
    assert_eq!(
        spec.rows[0].get("note"),
        Some(&ChartRowValue::Null),
        "null values stay null"
    );
    assert_eq!(
        spec.rows[1].get("item"),
        Some(&ChartRowValue::String("Beta, Inc.".to_owned()))
    );
    assert_eq!(
        spec.rows[1].get("cost"),
        Some(&ChartRowValue::String("$1,450.50".to_owned()))
    );
    assert_eq!(
        spec.rows[1].get("rate"),
        Some(&ChartRowValue::String("12.5%".to_owned()))
    );
    assert_eq!(spec.rows[1].get("note"), Some(&ChartRowValue::Bool(true)));
    assert_eq!(
        spec.rows[2].get("note"),
        Some(&ChartRowValue::String("line1\nline2".to_owned()))
    );

    let csv = spec.to_csv();
    assert_eq!(csv.as_bytes(), MIXED_CELLS_CSV.as_bytes());
    assert_eq!(
        csv.lines().next(),
        Some("Item,\"Cost, USD\",Rate,Note"),
        "header cells quote commas and preserve explicit column order"
    );
    assert!(csv.contains("\"Gamma \"\"quoted\"\"\",0,n/a,\"line1\nline2\""));
    assert!(!csv.contains('\r'));

    assert_eq!(
        chart_value_as_number(Some(&ChartRowValue::String("$1,450.50".to_owned()))),
        Some(1450.5)
    );
    assert_eq!(
        chart_value_as_number(Some(&ChartRowValue::String("12.5%".to_owned()))),
        Some(12.5)
    );
    assert_eq!(
        chart_value_as_number(Some(&ChartRowValue::String(" 1,234 ".to_owned()))),
        Some(1234.0)
    );
    assert_eq!(
        chart_value_as_number(Some(&ChartRowValue::String("$%".to_owned()))),
        Some(0.0),
        "matches JavaScript Number(\"\") == 0 after stripping currency symbols"
    );
    assert_eq!(
        chart_value_as_number(Some(&ChartRowValue::String("n/a".to_owned()))),
        None
    );
    assert_eq!(
        chart_value_as_number(Some(&ChartRowValue::String("   ".to_owned()))),
        None
    );
    assert_eq!(
        chart_value_as_number(Some(&ChartRowValue::String("inf".to_owned()))),
        None
    );
    assert_eq!(
        chart_value_as_number(Some(&ChartRowValue::String("NaN".to_owned()))),
        None
    );
    assert_eq!(
        chart_value_as_number(Some(&ChartRowValue::Number(serde_json::Number::from(1200)))),
        Some(1200.0)
    );
    assert_eq!(
        chart_value_as_number(Some(&ChartRowValue::Bool(true))),
        None
    );
    assert_eq!(chart_value_as_number(Some(&ChartRowValue::Null)), None);
    assert_eq!(chart_value_as_number(None), None);

    let mixed = parse_fixture("charts/success/mixed-values.json");
    assert_eq!(mixed.rows.len(), 5);
    assert_eq!(
        mixed.rows[0].get("value"),
        Some(&ChartRowValue::String("$1,000".to_owned()))
    );
    assert_eq!(mixed.rows[2].get("value"), Some(&ChartRowValue::Null));
    assert_eq!(mixed.rows[2].get("flag"), Some(&ChartRowValue::Null));
    assert_eq!(
        mixed.rows[4].get("value"),
        Some(&ChartRowValue::Number(serde_json::Number::from(20)))
    );
    assert_eq!(mixed.to_csv().as_bytes(), MIXED_VALUES_CSV.as_bytes());
}

#[test]
fn typed_sorting_handles_currency_percent_strings_booleans_and_is_stable() {
    let spec = parse_fixture("charts/success/mixed-values.json");
    let original_rows = spec.rows.clone();
    let original_labels = column_strings(&spec.rows, "label");
    assert_eq!(
        original_labels,
        vec!["Ten", "Two", "None", "Alpha", "Twenty"]
    );

    let asc = spec.sorted_rows(Some("value"), SortDirection::Asc);
    assert_eq!(
        column_strings(&asc, "label"),
        vec!["None", "Two", "Twenty", "Ten", "Alpha"]
    );
    let desc = spec.sorted_rows(Some("value"), SortDirection::Desc);
    assert_eq!(
        column_strings(&desc, "label"),
        vec!["Alpha", "Ten", "Twenty", "Two", "None"]
    );
    assert_eq!(asc, spec.sorted_rows(Some("value"), SortDirection::Asc));
    assert_eq!(spec.rows, original_rows, "sorting never mutates the spec");

    let label_asc = spec.sorted_rows(Some("label"), SortDirection::Asc);
    assert_eq!(
        column_strings(&label_asc, "label"),
        vec!["Alpha", "None", "Ten", "Twenty", "Two"]
    );
    let label_desc = spec.sorted_rows(Some("label"), SortDirection::Desc);
    assert_eq!(
        column_strings(&label_desc, "label"),
        vec!["Two", "Twenty", "Ten", "None", "Alpha"]
    );

    let flag_asc = spec.sorted_rows(Some("flag"), SortDirection::Asc);
    assert_eq!(
        column_strings(&flag_asc, "label"),
        vec!["None", "Two", "Twenty", "Ten", "Alpha"],
        "null sorts as empty string and equal keys preserve input order"
    );
    let flag_desc = spec.sorted_rows(Some("flag"), SortDirection::Desc);
    assert_eq!(
        column_strings(&flag_desc, "label"),
        vec!["Ten", "Alpha", "Two", "Twenty", "None"],
        "descending keeps equal keys in their original order"
    );

    let unsorted = spec.sorted_rows(None, SortDirection::Asc);
    assert_eq!(unsorted, original_rows);
    assert_eq!(
        column_strings(&unsorted, "label"),
        vec!["Ten", "Two", "None", "Alpha", "Twenty"]
    );

    let rows = vec![
        row_with_value("A", ChartRowValue::String("$1,200".to_owned())),
        row_with_value("B", ChartRowValue::String("15%".to_owned())),
        row_with_value("C", ChartRowValue::Number(serde_json::Number::from(300))),
        row_with_value("D", ChartRowValue::Number(serde_json::Number::from(-5))),
        row_with_value("E", ChartRowValue::String(" 0 ".to_owned())),
        row_with_value("F", ChartRowValue::Number(serde_json::Number::from(15))),
    ];
    let numeric_asc = sort_chart_rows(&rows, "value", SortDirection::Asc);
    assert_eq!(
        column_strings(&numeric_asc, "label"),
        vec!["D", "E", "B", "F", "C", "A"]
    );
    let numeric_desc = sort_chart_rows(&rows, "value", SortDirection::Desc);
    assert_eq!(
        column_strings(&numeric_desc, "label"),
        vec!["A", "C", "B", "F", "E", "D"],
        "equal numeric values (15% and 15) keep stable order"
    );
    assert_eq!(
        column_strings(&rows, "label"),
        vec!["A", "B", "C", "D", "E", "F"],
        "sort_chart_rows never mutates its input"
    );
}

#[test]
fn disabled_sorting_keeps_original_row_order_for_every_direction() {
    let cells = parse_fixture("charts/success/currency-percent-cells.json");
    assert!(!cells.sortable);
    let original = cells.rows.clone();
    assert_eq!(
        cells.sorted_rows(Some("cost"), SortDirection::Asc),
        original
    );
    assert_eq!(
        cells.sorted_rows(Some("cost"), SortDirection::Desc),
        original
    );
    assert_eq!(
        cells.sorted_rows(Some("item"), SortDirection::Asc),
        original
    );
    assert_eq!(cells.sorted_rows(None, SortDirection::Asc), original);

    let line = parse_fixture("charts/success/line-rows.json");
    assert!(!line.sortable && !line.show_table && !line.export_csv);
    let original_line = line.rows.clone();
    assert_eq!(
        line.rows[0].get("latency"),
        Some(&ChartRowValue::Number(
            serde_json::Number::from_f64(120.5).unwrap()
        ))
    );
    assert_eq!(
        line.sorted_rows(Some("latency"), SortDirection::Asc),
        original_line
    );
    assert_eq!(
        line.sorted_rows(Some("latency"), SortDirection::Desc),
        original_line
    );
    let forced = sort_chart_rows(&line.rows, "latency", SortDirection::Asc);
    assert_eq!(
        forced[0].get("latency"),
        Some(&ChartRowValue::Number(serde_json::Number::from(98))),
        "the standalone sorter still performs typed ordering when called directly"
    );

    let inline = parse_chart_artifact(
        &json!({
            "type": "table",
            "title": "Locked order",
            "sortable": false,
            "columns": ["label", "value"],
            "data": [
                { "label": "High", "value": 10 },
                { "label": "Low", "value": 1 }
            ]
        })
        .to_string(),
    )
    .expect("unsortable table");
    assert!(!inline.sortable);
    assert_eq!(
        column_strings(
            &inline.sorted_rows(Some("value"), SortDirection::Asc),
            "label"
        ),
        vec!["High", "Low"]
    );
    assert_eq!(
        column_strings(
            &inline.sorted_rows(Some("value"), SortDirection::Desc),
            "label"
        ),
        vec!["High", "Low"]
    );
}

#[test]
fn malformed_and_empty_data_return_readable_errors() {
    let raw = "{not valid json";
    let malformed = parse_chart_artifact(raw).expect_err("malformed JSON must fail");
    assert!(!malformed.error.is_empty());
    assert_eq!(malformed.formatted_source, raw);

    let empty_value = json!({ "type": "line", "data": [] });
    let empty = parse_chart_artifact(&empty_value.to_string()).expect_err("empty data must fail");
    assert!(
        empty.error.contains("expected at least one chart row"),
        "unexpected error: {}",
        empty.error
    );
    assert_eq!(
        serde_json::from_str::<Value>(&empty.formatted_source).expect("pretty JSON"),
        empty_value
    );
    assert!(empty.formatted_source.contains('\n'));

    for invalid in [
        json!({ "type": "bar" }),
        json!({ "type": "bar", "rows": [] }),
        json!({ "type": "radar", "data": [{ "x": 1 }] }),
        json!({ "type": "bar", "title": "   ", "data": [{ "x": 1 }] }),
        json!({ "type": "bar", "data": [{ "x": { "nested": 1 } }] }),
        json!({ "type": "bar", "columns": [{ "key": "" }], "data": [{ "x": 1 }] }),
    ] {
        let error =
            parse_chart_artifact(&invalid.to_string()).expect_err("invalid chart must fail");
        assert!(!error.error.is_empty(), "{invalid}");
        assert_eq!(
            serde_json::from_str::<Value>(&error.formatted_source).expect("pretty JSON"),
            invalid
        );
    }

    let directory = fixture_path("charts/invalid");
    let mut paths: Vec<PathBuf> = fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("{}: {error}", directory.display()))
        .map(|entry| entry.expect("invalid fixture entry").path())
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("json"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty());
    for path in paths {
        let text = fs::read_to_string(&path).expect("read invalid fixture");
        let raw_value: Value = serde_json::from_str(&text).expect("fixture is valid JSON");
        let error =
            parse_chart_artifact(&text).expect_err(&format!("{} must be rejected", path.display()));
        assert!(!error.error.is_empty());
        assert_eq!(
            serde_json::from_str::<Value>(&error.formatted_source).expect("pretty JSON"),
            raw_value,
            "{}",
            path.display()
        );
    }

    let minimal = parse_chart_artifact(r#"{"data":[{"label":"Only","value":1}]}"#)
        .expect("minimal chart uses defaults");
    assert_eq!(minimal.chart_type, ChartType::Bar);
    assert_eq!(minimal.title, "Chart");
    assert!(minimal.sortable && minimal.show_table && minimal.export_csv);
    assert_eq!(minimal.x_key, "label");
    assert_eq!(minimal.series.len(), 1);
    assert_eq!(minimal.series[0].key, "value");
    assert_eq!(minimal.to_csv().as_bytes(), b"label,value\nOnly,1");

    let empty_row = parse_chart_artifact(r#"{"data":[{}]}"#).expect("empty row object is valid");
    assert_eq!(empty_row.chart_type, ChartType::Table);
    assert_eq!(empty_row.title, "Data table");
    assert!(empty_row.columns.is_empty());
    assert_eq!(empty_row.x_key, "label");
    assert_eq!(empty_row.rows.len(), 1);
    assert_eq!(empty_row.to_csv().as_bytes(), b"\n");

    let empty_spec = ChartArtifactSpec {
        chart_type: ChartType::Bar,
        title: None,
        subtitle: None,
        x_label: None,
        y_label: None,
        x_key: None,
        columns: None,
        series: None,
        data: None,
        rows: None,
        sortable: None,
        show_table: None,
        export_csv: None,
    };
    let normalized = normalize_chart_spec(&empty_spec);
    assert_eq!(normalized.chart_type, ChartType::Table);
    assert_eq!(normalized.title, "Data table");
    assert!(normalized.columns.is_empty());
    assert!(normalized.rows.is_empty());
    assert_eq!(normalized.to_csv(), "");
}

#[test]
fn success_fixtures_all_parse_with_expected_csv_bytes() {
    let expectations = [
        ("charts/success/area-data.json", AREA_CSV),
        ("charts/success/bar-data.json", BAR_CSV),
        ("charts/success/columns-empty.json", "label,value\nA,1\nB,2"),
        (
            "charts/success/currency-percent-cells.json",
            MIXED_CELLS_CSV,
        ),
        ("charts/success/data-takes-precedence.json", "x,y\nkept,1"),
        ("charts/success/equivalent-data.json", EQUIVALENT_CSV),
        ("charts/success/equivalent-rows.json", EQUIVALENT_CSV),
        ("charts/success/line-rows.json", LINE_CSV),
        ("charts/success/mixed-values.json", MIXED_VALUES_CSV),
        (
            "charts/success/no-series-table.json",
            "name,status\nAlpha,ok\nBeta,failed",
        ),
        ("charts/success/pie-data.json", PIE_CSV),
        ("charts/success/table-rows.json", TABLE_CSV),
    ];

    let directory = fixture_path("charts/success");
    let actual_files = fs::read_dir(&directory)
        .unwrap_or_else(|error| panic!("{}: {error}", directory.display()))
        .filter(|entry| {
            entry.as_ref().is_ok_and(|entry| {
                entry.path().extension().and_then(|ext| ext.to_str()) == Some("json")
            })
        })
        .count();
    assert_eq!(
        actual_files,
        expectations.len(),
        "every chart success fixture needs an expected CSV"
    );

    for (relative, expected_csv) in expectations {
        let spec = parse_fixture(relative);
        assert!(!spec.title.is_empty(), "{relative}");
        assert!(!spec.rows.is_empty(), "{relative}");
        assert_eq!(
            spec.to_csv().as_bytes(),
            expected_csv.as_bytes(),
            "{relative}"
        );
        assert_eq!(chart_spec_to_csv(&spec), expected_csv, "{relative}");
        assert_eq!(spec.sorted_rows(None, SortDirection::Asc), spec.rows);
    }
}
