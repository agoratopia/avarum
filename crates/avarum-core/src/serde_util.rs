//! Forward-compatible `serde` deserialization helpers for HTTP wire DTOs.

use std::fmt;
use std::marker::PhantomData;

use serde::Deserializer;
use serde::de::{DeserializeOwned, SeqAccess, Visitor};

/// Deserializes a JSON array element-by-element, skipping any element that fails
/// to decode instead of failing the entire collection.
///
/// This protects board and list responses containing internally tagged or
/// evolving enum variants from blanking older desktop clients when a newer
/// server introduces a new row variant. A single aggregated `tracing::warn!` is
/// emitted whenever one or more elements are skipped. JSON `null` is treated as
/// an empty `Vec`.
///
/// # Errors
/// Returns a deserialization error only if the outer field is neither a JSON
/// sequence nor `null`.
pub fn deserialize_lossy_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    struct LossyVecVisitor<T>(PhantomData<fn() -> T>);

    impl<'de, T> Visitor<'de> for LossyVecVisitor<T>
    where
        T: DeserializeOwned,
    {
        type Value = Vec<T>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a sequence of wire items")
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
        where
            A: SeqAccess<'de>,
        {
            let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(4096));
            let mut skipped: usize = 0;
            let mut first_error: Option<String> = None;

            while let Some(raw) = seq.next_element::<serde_json::Value>()? {
                match serde_json::from_value::<T>(raw) {
                    Ok(item) => items.push(item),
                    Err(err) => {
                        skipped = skipped.saturating_add(1);
                        if first_error.is_none() {
                            first_error = Some(err.to_string());
                        }
                    }
                }
            }

            if skipped > 0 {
                tracing::warn!(
                    type_name = std::any::type_name::<T>(),
                    skipped,
                    sample_error = %first_error.unwrap_or_default(),
                    "skipped unrecognized wire items while decoding collection"
                );
            }

            Ok(items)
        }
    }

    deserializer.deserialize_any(LossyVecVisitor(PhantomData))
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::deserialize_lossy_vec;

    #[derive(Debug, PartialEq, Eq, Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum SampleDetail {
        Known { value: u32 },
    }

    #[derive(Debug, PartialEq, Eq, Deserialize)]
    struct SampleRow {
        id: u32,
        detail: SampleDetail,
    }

    #[derive(Debug, PartialEq, Eq, Deserialize)]
    struct SampleBoard {
        #[serde(default, deserialize_with = "deserialize_lossy_vec")]
        rows: Vec<SampleRow>,
    }

    #[test]
    fn skips_unrecognized_tagged_variants_and_keeps_valid_rows() {
        let json = r#"{
            "rows": [
                { "id": 1, "detail": { "type": "known", "value": 42 } },
                { "id": 2, "detail": { "type": "future_variant", "extra": [1, 2, 3] } },
                { "id": 3, "detail": { "type": "known", "value": 99 } }
            ]
        }"#;
        let board: SampleBoard = serde_json::from_str(json).expect("lossy board decode");
        assert_eq!(
            board.rows,
            vec![
                SampleRow {
                    id: 1,
                    detail: SampleDetail::Known { value: 42 },
                },
                SampleRow {
                    id: 3,
                    detail: SampleDetail::Known { value: 99 },
                },
            ]
        );
    }

    #[test]
    fn missing_or_null_field_defaults_to_empty_vec() {
        let missing: SampleBoard = serde_json::from_str("{}").expect("missing field");
        assert_eq!(missing.rows, Vec::new());

        let null: SampleBoard = serde_json::from_str(r#"{"rows": null}"#).expect("null field");
        assert_eq!(null.rows, Vec::new());
    }

    #[test]
    fn best_crafts_board_skips_unrecognized_item_keys() {
        use crate::Venue;
        use crate::best_crafts::{BestCraftsBoard, CraftKind, CraftVenue};

        // BestCraftsBoard skips rows with unrecognized ItemKey while keeping rows with Unknown Venue/CraftKind.
        let best_crafts: BestCraftsBoard = serde_json::from_str(
            r#"{
                "game": "poe1",
                "base_currency": "chaos",
                "rows": [
                    {
                        "id": "bad-item-key",
                        "label": "Future item",
                        "venue": "hideout",
                        "kind": "deterministic",
                        "depth": 1,
                        "from": { "kind": "future_item_variant", "slug": "foo" },
                        "ratio": 1,
                        "out_qty": 1,
                        "cost": 1.0,
                        "value": 2.0,
                        "profit": 1.0,
                        "margin": 1.0,
                        "pay_chance": 1.0
                    },
                    {
                        "id": "bad-aux-item-key",
                        "label": "Craft with unknown aux",
                        "venue": "hideout",
                        "kind": "deterministic",
                        "depth": 1,
                        "from": { "kind": "destroyed" },
                        "ratio": 1,
                        "out_qty": 1,
                        "cost": 10.0,
                        "value": 15.0,
                        "profit": 5.0,
                        "margin": 0.5,
                        "pay_chance": 1.0,
                        "aux": [
                            {
                                "item": { "kind": "future_aux_key" },
                                "name": "Future Orb",
                                "qty": 1.0,
                                "unit_cost": 5.0,
                                "total_cost": 5.0
                            }
                        ]
                    },
                    {
                        "id": "unknown-unit-enums",
                        "label": "New venue craft",
                        "venues": ["future_venue"],
                        "venue": "future_venue",
                        "execution_venue": "future_exec",
                        "kind": "future_craft_kind",
                        "depth": 1,
                        "from": { "kind": "destroyed" },
                        "ratio": 1,
                        "out_qty": 1,
                        "cost": 10.0,
                        "value": 15.0,
                        "profit": 5.0,
                        "margin": 0.5,
                        "pay_chance": 1.0
                    }
                ]
            }"#,
        )
        .expect("best crafts forward compat");
        assert_eq!(best_crafts.rows.len(), 1);
        assert_eq!(best_crafts.rows[0].id, "unknown-unit-enums");
        assert_eq!(best_crafts.rows[0].venue, Venue::Unknown);
        assert_eq!(best_crafts.rows[0].venues, vec![Venue::Unknown]);
        assert_eq!(best_crafts.rows[0].kind, CraftKind::Unknown);
        assert_eq!(best_crafts.rows[0].execution_venue, CraftVenue::Unknown);
    }

    #[test]
    fn invest_board_skips_unrecognized_tagged_rows() {
        use crate::invest::InvestBoard;

        // InvestBoard skips unrecognized tagged detail rows while keeping omitted collections empty.
        let invest: InvestBoard = serde_json::from_str(
            r#"{
                "game": "poe1",
                "base_currency": "chaos",
                "evaluated_at": 1700000000,
                "faustus": [
                    {
                        "id": "future-faustus",
                        "kind": "future_kind",
                        "item_path": "x",
                        "item": "X",
                        "item_icon": null,
                        "buy_market_id": 1,
                        "sell_market_id": 1,
                        "buy_currency": "chaos",
                        "sell_currency": "chaos",
                        "buy_rate": 1.0,
                        "sell_rate": 2.0,
                        "spread": 1.0,
                        "entry_div": 1.0,
                        "liquidity_cap_div": 10.0,
                        "gold": {},
                        "held": 1,
                        "hours": 1,
                        "at": 1700000000,
                        "backing": { "type": "future_backing", "x": 1 }
                    }
                ],
                "buy_now": [
                    {
                        "id": "future-buy-now",
                        "kind": "future_signal",
                        "market": {
                            "id": 1,
                            "ggg_id": "a|b",
                            "orientation": { "currency": "chaos", "side": "buy", "item": "a", "pricing": "b" },
                            "item": "A",
                            "pricing": "B",
                            "item_icon": null,
                            "pricing_icon": null
                        },
                        "entry_price": 1.0,
                        "price_unit": "c",
                        "move_pct": 0.1,
                        "liquidity_div": 5.0,
                        "sized_capital_div": 5.0,
                        "horizon": "1d",
                        "signal_note": "+10%",
                        "hour": 1700000000,
                        "detail": { "type": "future_buy_now_detail" }
                    }
                ],
                "instant": [
                    {
                        "id": "future-instant",
                        "kind": "future_instant",
                        "label": "X",
                        "steps_count": 1,
                        "entry_div": 1.0,
                        "capital_div": 1.0,
                        "pass_profit_div": 0.1,
                        "roi_pct": 0.1,
                        "gold": {},
                        "detail": { "type": "future_instant_detail" }
                    }
                ]
            }"#,
        )
        .expect("invest board skips unknown tagged rows");
        assert_eq!(invest.faustus, Vec::new());
        assert_eq!(invest.buy_now, Vec::new());
        assert_eq!(invest.instant, Vec::new());
    }

    #[test]
    fn unit_enums_and_default_collections_decode_forward_compatibly() {
        use crate::Game;
        use crate::api::{BoardEventKind, BoardInvalidationEvent, ExchangeResponse};
        use crate::conversions::{ConversionKind, ConversionsBoard};
        use crate::encounters::{DropPromptMode, EncounterCategory, EncountersBoard};
        use crate::filter_economy::{FilterCategory, FilterEconomyBoard, PriceSource};
        use crate::push::{PushChannelsResponse, PushProviderKind, PushSeverity};
        use crate::shocks::ShocksBoard;

        let sse: BoardInvalidationEvent = serde_json::from_str(
            r#"{"kind":"future_board","game":"poe1","league":"Covens","revision":7}"#,
        )
        .expect("unknown sse kind");
        assert_eq!(sse.kind, BoardEventKind::Unknown);

        let filter_board: FilterEconomyBoard = serde_json::from_str(
            r#"{
                "game": "poe1",
                "realm": "pc",
                "league": "Covens",
                "base_unit": "c",
                "items": [
                    { "name": "Mystery Orb", "category": "future_cat", "price_source": "future_src" }
                ]
            }"#,
        )
        .expect("filter economy forward compat");
        assert!(!filter_board.is_fresh);
        assert_eq!(filter_board.items.len(), 1);
        assert_eq!(filter_board.items[0].category, FilterCategory::Unknown);
        assert_eq!(filter_board.items[0].price_source, PriceSource::Unknown);
        assert!(!filter_board.items[0].thin);

        let conv_kind: ConversionKind =
            serde_json::from_str(r#""future_conv""#).expect("unknown conversion kind");
        assert_eq!(conv_kind, ConversionKind::Unknown);
        let conv_board: ConversionsBoard =
            serde_json::from_str(r#"{"newest_hour": null, "divine_worth": null}"#)
                .expect("conversions board defaults");
        assert_eq!(conv_board.upgrades, Vec::new());

        let enc_board: EncountersBoard = serde_json::from_str(
            r#"{
                "base_unit": "c",
                "bosses": [
                    {
                        "id": "future-boss",
                        "name": "Future Boss",
                        "category": "future_tier",
                        "prompt_mode": "future_prompt",
                        "logged_runs": 0
                    }
                ]
            }"#,
        )
        .expect("encounters forward compat");
        assert_eq!(enc_board.bosses.len(), 1);
        assert_eq!(enc_board.bosses[0].category, EncounterCategory::Unknown);
        assert_eq!(enc_board.bosses[0].prompt_mode, DropPromptMode::Unknown);

        let push_resp: PushChannelsResponse = serde_json::from_str(
            r#"{
                "channels": [
                    {
                        "id": 1,
                        "provider": "discord_webhook",
                        "base_url": "https://hooks.test.invalid/webhooks/1/x",
                        "topic": "hook",
                        "min_severity": "future_sev",
                        "games": ["poe1", "poe3"],
                        "updated_at": 1700000000
                    }
                ]
            }"#,
        )
        .expect("push channels forward compat");
        assert_eq!(push_resp.channels.len(), 1);
        assert_eq!(push_resp.channels[0].provider, PushProviderKind::Unknown);
        assert_eq!(push_resp.channels[0].min_severity, PushSeverity::Unknown);
        assert!(PushSeverity::Unknown < PushSeverity::Critical);
        assert_eq!(push_resp.channels[0].games, vec![Game::Poe1]);

        let shocks: ShocksBoard =
            serde_json::from_str(r#"{"opens": null, "newest_hour": null}"#).expect("shocks");
        assert!(!shocks.enough);
        assert_eq!(shocks.rows, Vec::new());
        assert_eq!(shocks.dumps, Vec::new());

        let ex: ExchangeResponse =
            serde_json::from_str(r#"{"board": {"newest_hour": null}, "shocks": null}"#)
                .expect("exchange defaults");
        assert!(!ex.ended);
        assert_eq!(ex.board.groups, Vec::new());
    }

    #[test]
    fn remnants_and_gem_outcomes_skip_unrecognized_variants() {
        use crate::gems::GemOutcomesResponse;
        use crate::remnants::RemnantsBoard;

        let remnants: RemnantsBoard = serde_json::from_str(
            r#"{
                "base_unit": "ex",
                "divine_rate": null,
                "market_updated_at": null,
                "catalog_updated_at": null,
                "recipes": [
                    {
                        "recipe_id": "bad",
                        "category": "Currency",
                        "rune_count": 2,
                        "min_level": 1,
                        "max_level": 80,
                        "reward_name": "Foo",
                        "reward_count": 1,
                        "reward_gem_level": 0,
                        "valuation": { "kind": "future_valuation" }
                    },
                    {
                        "recipe_id": "ok",
                        "category": "Currency",
                        "rune_count": 2,
                        "min_level": 1,
                        "max_level": 80,
                        "reward_name": "Bar",
                        "reward_count": 1,
                        "reward_gem_level": 0,
                        "valuation": { "kind": "unpriced_pool" }
                    }
                ]
            }"#,
        )
        .expect("remnants lossy");
        assert_eq!(remnants.recipes.len(), 1);
        assert_eq!(remnants.recipes[0].recipe_id, "ok");

        let gem_outcomes: GemOutcomesResponse = serde_json::from_str(
            r#"{
                "outcomes": [
                    { "state": "Destroyed", "chance": 0.25, "chaos": null },
                    { "state": { "FutureOutcome": { "x": 1 } }, "chance": 0.25, "chaos": 10.0 }
                ]
            }"#,
        )
        .expect("gem outcomes lossy");
        assert_eq!(gem_outcomes.outcomes.len(), 1);
    }

    #[test]
    fn top_level_boards_decode_unknown_pricing_currency() {
        use crate::best_crafts::BestCraftsBoard;
        use crate::invest::InvestBoard;
        use crate::loops::LoopsBoard;
        use crate::pricing::{DivineWorth, PricingCurrency};
        use crate::spreads::SpreadsBoard;

        let best_crafts: BestCraftsBoard = serde_json::from_str(
            r#"{
                "game": "poe1",
                "base_currency": "future_currency",
                "divine_worth": { "rate": 210.0, "currency": "future_currency" },
                "newest_hour": 1700000000,
                "rows": []
            }"#,
        )
        .expect("best crafts unknown currency");
        assert_eq!(best_crafts.base_currency, PricingCurrency::Unknown);
        assert_eq!(
            best_crafts.divine_worth,
            Some(DivineWorth {
                rate: 210.0,
                currency: PricingCurrency::Unknown,
            })
        );

        let invest: InvestBoard = serde_json::from_str(
            r#"{
                "game": "poe2",
                "base_currency": "future_currency",
                "divine_worth": { "rate": 85.0, "currency": "future_currency" },
                "newest_hour": 1700000000,
                "evaluated_at": 1700000100,
                "faustus": [],
                "buy_now": [],
                "instant": []
            }"#,
        )
        .expect("invest unknown currency");
        assert_eq!(invest.base_currency, PricingCurrency::Unknown);
        assert_eq!(
            invest.divine_worth.unwrap().currency,
            PricingCurrency::Unknown
        );

        let spreads: SpreadsBoard = serde_json::from_str(
            r#"{
                "newest_hour": 1700000000,
                "divine_worth": { "rate": 140.0, "currency": "future_currency" },
                "rows": [],
                "cross": []
            }"#,
        )
        .expect("spreads unknown currency");
        assert_eq!(
            spreads.divine_worth.unwrap().currency,
            PricingCurrency::Unknown
        );

        let loops: LoopsBoard = serde_json::from_str(
            r#"{
                "newest_hour": 1700000000,
                "divine_worth": { "rate": 140.0, "currency": "future_currency" },
                "loops": []
            }"#,
        )
        .expect("loops unknown currency");
        assert_eq!(
            loops.divine_worth.unwrap().currency,
            PricingCurrency::Unknown
        );
    }

    #[test]
    fn day_n_overlay_and_resolved_market_handle_unknown_currency() {
        use crate::exchange::ResolvedMarket;
        use crate::league_curves::DayNCurveOverlay;
        use crate::pricing::{PricingCurrency, Side};

        let overlay: DayNCurveOverlay = serde_json::from_str(
            r#"{
                "current_day": 5,
                "current_league_start": 1700000000,
                "pricing_currency": "future_currency",
                "base_unit": "c",
                "prior_leagues": []
            }"#,
        )
        .expect("day_n unknown currency");
        assert_eq!(overlay.pricing_currency, PricingCurrency::Unknown);

        let market: ResolvedMarket = serde_json::from_str(
            r#"{
                "id": 99,
                "ggg_id": "item|future",
                "orientation": {
                    "item": "Metadata/Items/A",
                    "pricing": "Metadata/Items/Currency/Future",
                    "currency": "future_currency",
                    "side": "future_side"
                },
                "item": "Item A",
                "pricing": "Future Orb",
                "item_icon": null,
                "pricing_icon": null
            }"#,
        )
        .expect("resolved market unknown currency and side");
        assert_eq!(market.orientation.currency, Some(PricingCurrency::Unknown));
        assert_eq!(market.orientation.side, Side::Unknown);
        assert_eq!(market.pricing_unit(), "Future Orb");
    }
}
