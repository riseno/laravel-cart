//! The `inventory` feature: laravel-inventory's variants are buyables, priced in the cart's
//! currency, and a cart holds stock.

use laravel_currency::{Currency, Money, Rounding};
use laravel_inventory::{HoldsStock, Variant};

use super::organization::current_organization;
use crate::{Buyable, Cart};

/// A variant on a line is its id, title, SKU (its id until one is set) and weight; its price is
/// the one set in the cart's currency, else its base price converted, rounded up.
impl Buyable for Variant {
    const KIND: &'static str = "inventory_variants";

    fn buyable_id(&self) -> String {
        self.id.to_string()
    }

    // ponytail: the variant's title, such as "S / Red"; step 3 decides whether the line needs
    // the product's title too.
    fn title(&self) -> String {
        self.title.clone()
    }

    fn sku(&self) -> String {
        self.sku.clone().unwrap_or_else(|| self.buyable_id())
    }

    async fn price(&self, currency: Currency) -> laravel::Result<Money> {
        self.price.in_currency(currency, Rounding::Up).await
    }

    async fn find_buyable(id: &str) -> laravel::Result<Option<Self>> {
        let Ok(id) = id.parse::<i64>() else {
            return Ok(None);
        };
        Self::query()
            .filter(Self::id.eq(id) & Self::organization_id.eq(current_organization()))
            .first()
            .await
    }

    fn weight_grams(&self) -> Option<i64> {
        self.weight_grams
    }
}

/// `cart.hold(&variant, n)`, `cart.hold_of(&variant)` and `cart.release()`; laravel-orders moves
/// a checked-out cart's holds with `cart.transfer_holds_to(&order)`. A cart holds once it's
/// saved, which its first line does.
impl HoldsStock for Cart {}
