//! Pure parsers and URL builders for GGG static trade metadata
//! (`/api/trade[2]/data/{stats,items,static}`).
//!
//! Used by `avarum-desktop` to fetch and normalize static trade catalogs directly
//! from `www.pathofexile.com` with local disk caching.

use std::collections::HashSet;

use serde_json::Value;
use thiserror::Error;

use crate::Game;
use crate::price_check::{
    TradeCatalogKind, TradeCurrencyEntry, TradeItemEntry, TradeStatEntry, TradeStatGroup,
    TradeStatOption,
};

/// Errors returned when decoding raw GGG `/api/trade[2]/data/*` JSON payloads.
#[derive(Debug, Error)]
pub enum TradeDataParseError {
    /// Raw payload was not valid JSON.
    #[error("trade catalog JSON decode failed: {0}")]
    Json(#[from] serde_json::Error),
    /// Payload JSON lacked an expected top-level structure.
    #[error("unexpected trade catalog shape: {0}")]
    UnexpectedShape(String),
    /// Payload parsed cleanly but produced zero usable entries.
    #[error("empty trade catalog payload: {0}")]
    EmptyResult(String),
}

/// Builds the GGG static trade data URL for `(game, kind)` against `origin`.
pub fn trade_data_url(origin: &str, game: Game, kind: TradeCatalogKind) -> String {
    let base = origin.trim_end_matches('/');
    let api_prefix = match game {
        Game::Poe1 => "api/trade/data",
        Game::Poe2 => "api/trade2/data",
    };
    format!("{base}/{api_prefix}/{}", kind.as_str())
}

/// Parses a raw GGG `/api/trade[2]/data/stats` JSON payload into normalized [`TradeStatGroup`]s.
///
/// # Errors
/// Returns [`TradeDataParseError`] if the response cannot be decoded or yields zero stat entries.
pub fn parse_stats_body(body: &[u8]) -> Result<Vec<TradeStatGroup>, TradeDataParseError> {
    let root: Value = serde_json::from_slice(body)?;
    let groups_raw = root
        .get("result")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            TradeDataParseError::UnexpectedShape("trade stats missing result array".into())
        })?;

    let mut groups = Vec::with_capacity(groups_raw.len());
    let mut total_entries = 0usize;

    for group in groups_raw {
        let label = group
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Other")
            .to_owned();
        let fallback_type = group
            .get("id")
            .and_then(Value::as_str)
            .map_or("explicit", str::trim);

        let Some(entries_raw) = group.get("entries").and_then(Value::as_array) else {
            continue;
        };
        let mut entries = Vec::with_capacity(entries_raw.len());
        for entry in entries_raw {
            let Some(id) = entry
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(text) = entry
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let stat_type = entry
                .get("type")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(fallback_type)
                .to_owned();

            let options = entry
                .get("option")
                .and_then(|o| o.get("options"))
                .and_then(Value::as_array)
                .map_or_default(|arr| {
                    arr.iter()
                        .filter_map(|opt| {
                            let opt_id = opt.get("id").and_then(|v| {
                                v.as_i64()
                                    .or_else(|| v.as_str()?.trim().parse::<i64>().ok())
                            })?;
                            let opt_text = opt
                                .get("text")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())?;
                            Some(TradeStatOption {
                                id: opt_id,
                                text: opt_text.to_owned(),
                            })
                        })
                        .collect()
                });

            entries.push(TradeStatEntry {
                id: id.to_owned(),
                text: text.to_owned(),
                stat_type,
                options,
            });
        }

        total_entries += entries.len();
        if !entries.is_empty() {
            groups.push(TradeStatGroup { label, entries });
        }
    }

    if total_entries == 0 {
        return Err(TradeDataParseError::EmptyResult(
            "trade stats yielded zero entries".into(),
        ));
    }
    Ok(groups)
}

/// Parses a raw GGG `/api/trade[2]/data/items` JSON payload into normalized [`TradeItemEntry`]s.
///
/// # Errors
/// Returns [`TradeDataParseError`] if the response cannot be decoded or yields zero items.
pub fn parse_items_body(body: &[u8]) -> Result<Vec<TradeItemEntry>, TradeDataParseError> {
    let root: Value = serde_json::from_slice(body)?;
    let groups_raw = root
        .get("result")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            TradeDataParseError::UnexpectedShape("trade items missing result array".into())
        })?;

    let mut out = Vec::new();
    for group in groups_raw {
        let category = group
            .get("label")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Other")
            .to_owned();
        let Some(entries_raw) = group.get("entries").and_then(Value::as_array) else {
            continue;
        };
        for entry in entries_raw {
            let Some(base_type) = entry
                .get("type")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let disc = entry
                .get("disc")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    disc.as_ref().and_then(|_| {
                        entry
                            .get("text")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty() && *s != base_type)
                            .map(str::to_owned)
                    })
                });
            let unique = entry
                .get("flags")
                .and_then(|f| f.get("unique"))
                .and_then(Value::as_bool)
                .unwrap_or(false);

            out.push(TradeItemEntry {
                base_type: base_type.to_owned(),
                name,
                category: category.clone(),
                unique,
                disc,
            });
        }
    }

    if out.is_empty() {
        return Err(TradeDataParseError::EmptyResult(
            "trade items yielded zero entries".into(),
        ));
    }
    Ok(out)
}

/// Parses a raw GGG `/api/trade[2]/data/static` JSON payload into normalized [`TradeCurrencyEntry`]s.
///
/// # Errors
/// Returns [`TradeDataParseError`] if the response cannot be decoded or yields zero entries.
pub fn parse_static_body(body: &[u8]) -> Result<Vec<TradeCurrencyEntry>, TradeDataParseError> {
    let root: Value = serde_json::from_slice(body)?;
    let groups_raw = root
        .get("result")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            TradeDataParseError::UnexpectedShape("trade static missing result array".into())
        })?;

    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for group in groups_raw {
        let Some(entries_raw) = group.get("entries").and_then(Value::as_array) else {
            continue;
        };
        for entry in entries_raw {
            let Some(id) = entry
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(text) = entry
                .get("text")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if seen.insert(id.to_owned()) {
                out.push(TradeCurrencyEntry {
                    id: id.to_owned(),
                    text: text.to_owned(),
                });
            }
        }
    }

    if out.is_empty() {
        return Err(TradeDataParseError::EmptyResult(
            "trade static yielded zero entries".into(),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trade_data_url_distinguishes_poe1_and_poe2() {
        assert_eq!(
            trade_data_url(
                "https://www.pathofexile.com/",
                Game::Poe1,
                TradeCatalogKind::Stats
            ),
            "https://www.pathofexile.com/api/trade/data/stats"
        );
        assert_eq!(
            trade_data_url(
                "https://www.pathofexile.com",
                Game::Poe2,
                TradeCatalogKind::Items
            ),
            "https://www.pathofexile.com/api/trade2/data/items"
        );
        assert_eq!(
            trade_data_url(
                "https://www.pathofexile.com",
                Game::Poe2,
                TradeCatalogKind::Static
            ),
            "https://www.pathofexile.com/api/trade2/data/static"
        );
    }

    #[test]
    fn parses_stats_options_items_uniques_and_dedups_static_currencies() {
        let stats_raw = br#"{"result":[{"id":"enchant","label":"Enchant","entries":[{"id":"enchant.stat_1","text":"Added Small Passive Skills grant: #","type":"enchant","option":{"options":[{"id":1,"text":"12% increased Cold Damage"},{"id":"2","text":"12% increased Fire Damage"}]}}]}]}"#;
        let groups = parse_stats_body(stats_raw).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].entries[0].options.len(), 2);
        assert_eq!(
            groups[0].entries[0].options[0].text,
            "12% increased Cold Damage"
        );
        assert_eq!(groups[0].entries[0].options[1].id, 2);

        let items_raw = br#"{"result":[{"label":"Accessories","entries":[{"type":"Heavy Belt"},{"name":"Mageblood","type":"Heavy Belt","flags":{"unique":true}}]},{"label":"Gems","entries":[{"type":"Eye of Winter","text":"Eye of Winter of Transience","disc":"alt_y"}]}]}"#;
        let items = parse_items_body(items_raw).unwrap();
        assert_eq!(items.len(), 3);
        assert!(!items[0].unique);
        assert!(items[1].unique);
        assert_eq!(items[1].name.as_deref(), Some("Mageblood"));
        assert_eq!(items[1].disc, None);
        assert_eq!(items[2].base_type, "Eye of Winter");
        assert_eq!(
            items[2].name.as_deref(),
            Some("Eye of Winter of Transience")
        );
        assert_eq!(items[2].disc.as_deref(), Some("alt_y"));

        let static_raw = br#"{"result":[{"entries":[{"id":"divine","text":"Divine Orb"},{"id":"divine","text":"Duplicate Divine"}]}]}"#;
        let currencies = parse_static_body(static_raw).unwrap();
        assert_eq!(currencies.len(), 1);
        assert_eq!(currencies[0].text, "Divine Orb");
    }

    #[test]
    fn rejects_empty_or_malformed_trade_catalog_payloads() {
        assert!(matches!(
            parse_stats_body(br#"{"result":[]}"#),
            Err(TradeDataParseError::EmptyResult(_))
        ));
        assert!(matches!(
            parse_items_body(br#"{"result":[]}"#),
            Err(TradeDataParseError::EmptyResult(_))
        ));
        assert!(matches!(
            parse_static_body(br#"{"result":[]}"#),
            Err(TradeDataParseError::EmptyResult(_))
        ));
        assert!(matches!(
            parse_stats_body(br#"{"wrong":1}"#),
            Err(TradeDataParseError::UnexpectedShape(_))
        ));
        assert!(matches!(
            parse_items_body(b"not-json"),
            Err(TradeDataParseError::Json(_))
        ));
    }
}
