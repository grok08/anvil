//! Chart artifact types from `packages/protocol/src/artifacts.ts`.

use std::collections::BTreeMap;

use serde::de;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Number, Value};

use super::{nonempty, optional_non_null, optional_nonempty, trimmed_length};

pub const CHART_ARTIFACT_MIME_TYPE: &str = "application/vnd.anvil.chart+json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChartType {
    #[default]
    Bar,
    Line,
    Area,
    Pie,
    Table,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChartColumnType {
    String,
    Number,
    Currency,
    Percent,
    Date,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartColumn {
    #[serde(deserialize_with = "nonempty")]
    pub key: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub label: Option<String>,
    #[serde(
        rename = "type",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub column_type: Option<ChartColumnType>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartSeries {
    #[serde(deserialize_with = "nonempty")]
    pub key: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub label: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChartRowValue {
    String(String),
    Number(Number),
    Bool(bool),
    Null,
}

impl Serialize for ChartRowValue {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::String(value) => serializer.serialize_str(value),
            Self::Number(value) => value.serialize(serializer),
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Null => serializer.serialize_none(),
        }
    }
}

impl<'de> Deserialize<'de> for ChartRowValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match Value::deserialize(deserializer)? {
            Value::String(value) => Ok(Self::String(value)),
            Value::Number(value) => {
                if !value.as_f64().is_some_and(f64::is_finite) {
                    return Err(de::Error::custom("expected a finite number"));
                }
                Ok(Self::Number(value))
            }
            Value::Bool(value) => Ok(Self::Bool(value)),
            Value::Null => Ok(Self::Null),
            _ => Err(de::Error::custom(
                "chart row value must be a string, number, boolean or null",
            )),
        }
    }
}

pub type ChartRow = BTreeMap<String, ChartRowValue>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChartColumnSpec {
    Name(String),
    Column(ChartColumn),
}

impl Serialize for ChartColumnSpec {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Name(value) => serializer.serialize_str(value),
            Self::Column(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ChartColumnSpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match Value::deserialize(deserializer)? {
            Value::String(value) if value.is_empty() => {
                Err(de::Error::custom("expected a nonempty column name"))
            }
            Value::String(value) => Ok(Self::Name(value)),
            Value::Object(map) => serde_json::from_value(Value::Object(map))
                .map(Self::Column)
                .map_err(de::Error::custom),
            _ => Err(de::Error::custom("invalid chart column")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChartSeriesSpec {
    Name(String),
    Series(ChartSeries),
}

impl Serialize for ChartSeriesSpec {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Name(value) => serializer.serialize_str(value),
            Self::Series(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for ChartSeriesSpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match Value::deserialize(deserializer)? {
            Value::String(value) if value.is_empty() => {
                Err(de::Error::custom("expected a nonempty series name"))
            }
            Value::String(value) => Ok(Self::Name(value)),
            Value::Object(map) => serde_json::from_value(Value::Object(map))
                .map(Self::Series)
                .map_err(de::Error::custom),
            _ => Err(de::Error::custom("invalid chart series")),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChartArtifactSpec {
    #[serde(rename = "type")]
    pub chart_type: ChartType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<Vec<ChartColumnSpec>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub series: Option<Vec<ChartSeriesSpec>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Vec<ChartRow>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<Vec<ChartRow>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sortable: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show_table: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_csv: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChartArtifactSpecRaw {
    #[serde(rename = "type", default)]
    chart_type: ChartType,
    #[serde(default, deserialize_with = "optional_chart_title")]
    title: Option<String>,
    #[serde(default, deserialize_with = "optional_chart_subtitle")]
    subtitle: Option<String>,
    #[serde(default, deserialize_with = "optional_chart_x_label")]
    x_label: Option<String>,
    #[serde(default, deserialize_with = "optional_chart_y_label")]
    y_label: Option<String>,
    #[serde(default, deserialize_with = "optional_nonempty")]
    x_key: Option<String>,
    #[serde(default, deserialize_with = "optional_non_null")]
    columns: Option<Vec<ChartColumnSpec>>,
    #[serde(default, deserialize_with = "optional_non_null")]
    series: Option<Vec<ChartSeriesSpec>>,
    #[serde(default, deserialize_with = "optional_min_one_rows")]
    data: Option<Vec<ChartRow>>,
    #[serde(default, deserialize_with = "optional_min_one_rows")]
    rows: Option<Vec<ChartRow>>,
    #[serde(default, deserialize_with = "optional_non_null")]
    sortable: Option<bool>,
    #[serde(default, deserialize_with = "optional_non_null")]
    show_table: Option<bool>,
    #[serde(default, deserialize_with = "optional_non_null")]
    export_csv: Option<bool>,
}

impl<'de> Deserialize<'de> for ChartArtifactSpec {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = ChartArtifactSpecRaw::deserialize(deserializer)?;
        let has_rows = raw.data.as_ref().is_some_and(|rows| !rows.is_empty())
            || raw.rows.as_ref().is_some_and(|rows| !rows.is_empty());
        if !has_rows {
            return Err(de::Error::custom(
                "chart artifact must contain at least one row in `data` or `rows`",
            ));
        }
        Ok(Self {
            chart_type: raw.chart_type,
            title: raw.title,
            subtitle: raw.subtitle,
            x_label: raw.x_label,
            y_label: raw.y_label,
            x_key: raw.x_key,
            columns: raw.columns,
            series: raw.series,
            data: raw.data,
            rows: raw.rows,
            sortable: raw.sortable,
            show_table: raw.show_table,
            export_csv: raw.export_csv,
        })
    }
}

fn optional_chart_title<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(d)?;
    trimmed_length(&value, "title", 1, 160).map_err(de::Error::custom)?;
    Ok(Some(value))
}

fn optional_chart_subtitle<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(d)?;
    trimmed_length(&value, "subtitle", 0, 320).map_err(de::Error::custom)?;
    Ok(Some(value))
}

fn optional_chart_x_label<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(d)?;
    trimmed_length(&value, "xLabel", 0, 120).map_err(de::Error::custom)?;
    Ok(Some(value))
}

fn optional_chart_y_label<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(d)?;
    trimmed_length(&value, "yLabel", 0, 120).map_err(de::Error::custom)?;
    Ok(Some(value))
}

fn optional_min_one_rows<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<Vec<ChartRow>>, D::Error> {
    let rows = Vec::<ChartRow>::deserialize(d)?;
    if rows.is_empty() {
        return Err(de::Error::custom("expected at least one chart row"));
    }
    Ok(Some(rows))
}
