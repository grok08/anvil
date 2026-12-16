//! Wire types shared with the Anvil server.
//!
//! Field names and enum spellings follow the TypeScript Zod schemas in
//! `packages/protocol/src`. Unknown response fields are ignored, matching the
//! Zod object defaults.

use serde::de;
use serde::{Deserialize, Deserializer};

use self::route::RouteDecision;

pub mod api;
pub mod artifacts;
pub mod events;
pub mod flags;
pub mod memory;
pub mod models;
pub mod route;

/// Matches a Zod `z.string().min(1)`.
pub(crate) fn nonempty<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    if value.is_empty() {
        return Err(de::Error::custom("expected a nonempty string"));
    }
    Ok(value)
}

/// Matches a present optional string: absent fields bypass this through
/// Serde's `default`, while explicit `null` fails like Zod `.optional()`.
pub(crate) fn optional_nonempty<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<String>, D::Error> {
    nonempty(d).map(Some)
}

/// Matches an optional, non-nullable field of any type (`.optional()`).
pub(crate) fn optional_non_null<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

/// Matches a required nullable string (`z.string().min(1).nullable()`).
///
/// Without a `default`, a missing key is rejected before this runs. Explicit
/// `null` becomes `None`; a present string must be nonempty.
pub(crate) fn nullable_nonempty<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<String>, D::Error> {
    match Option::<String>::deserialize(d)? {
        Some(value) if value.is_empty() => Err(de::Error::custom("expected a nonempty string")),
        other => Ok(other),
    }
}

/// Matches a required nullable field of any type (`.nullable()`).
///
/// Without a `default`, missing keys are rejected. Explicit `null` becomes
/// `None`; present values deserialize as `T`.
pub(crate) fn required_nullable<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d)
}

/// Matches `z.array(z.string().min(1))`, including an empty array.
pub(crate) fn nonempty_string_items<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Vec<String>, D::Error> {
    let values = Vec::<String>::deserialize(d)?;
    if values.iter().any(String::is_empty) {
        return Err(de::Error::custom("expected nonempty strings"));
    }
    Ok(values)
}

/// Matches `z.array(z.string().min(1)).min(1)`.
pub(crate) fn nonempty_string_list<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Vec<String>, D::Error> {
    let values = nonempty_string_items(d)?;
    if values.is_empty() {
        return Err(de::Error::custom("expected at least one string"));
    }
    Ok(values)
}

/// Matches `z.number().min(0).max(1)`.
pub(crate) fn unit_interval<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let value = f64::deserialize(d)?;
    if !(0.0..=1.0).contains(&value) {
        return Err(de::Error::custom("expected a number between 0 and 1"));
    }
    Ok(value)
}

/// Matches an optional `.min(0).max(1)` number.
pub(crate) fn optional_unit_interval<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<f64>, D::Error> {
    unit_interval(d).map(Some)
}

pub(crate) fn validate_route(route: RouteDecision) -> Result<RouteDecision, &'static str> {
    if route.search_queries.len() > 4 || route.search_queries.iter().any(String::is_empty) {
        return Err("expected at most four nonempty search queries");
    }
    if route.candidate_skill_names.iter().any(String::is_empty) {
        return Err("empty candidate skill name");
    }
    Ok(route)
}

pub(crate) fn checked_route_nullable<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<RouteDecision>, D::Error> {
    match Option::<RouteDecision>::deserialize(d)? {
        Some(route) => validate_route(route).map(Some).map_err(de::Error::custom),
        None => Ok(None),
    }
}

/// Validates that a trimmed string stays within the Zod trim/min/max bounds.
pub(crate) fn trimmed_length(
    value: &str,
    label: &str,
    min: usize,
    max: usize,
) -> Result<(), String> {
    let length = value.trim().chars().count();
    if length < min {
        return Err(format!("{label} must not be blank"));
    }
    if length > max {
        return Err(format!("{label} exceeds {max} characters"));
    }
    Ok(())
}
