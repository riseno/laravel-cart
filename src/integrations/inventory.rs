//! The `inventory` feature: laravel-inventory's variants are buyables, priced in the cart's
//! currency, and a cart holds stock.

use std::collections::BTreeMap;

use laravel_currency::{Currency, Money, Rounding};
use laravel_inventory::{HoldsStock, InventoryConfig, Variant};

use super::organization::current_organization;
use crate::{Buyable, Cart, Error};

/// A variant on a line is its id, its title alone (such as "S / Red", or its product's for a
/// product with no options), its SKU (its id until one is set) and weight; its price is the one
/// set in the cart's currency, else its base price converted, rounded up.
impl Buyable for Variant {
    const KIND: &'static str = "inventory_variants";

    fn buyable_id(&self) -> String {
        self.id.to_string()
    }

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

/// Each change to a cart's lines holds their variants' stock, and gives back the stock of the
/// ones taken out; `cart.hold_of(&variant)` reads a line's hold. laravel-orders moves a
/// checked-out cart's holds with `cart.transfer_holds_to(&order)`.
///
/// ```no_run
/// use laravel_cart::prelude::*;
/// use laravel_inventory::{HoldsStock, Variant};
///
/// # async fn example(shirt: Variant) -> laravel::Result<()> {
/// let mut cart = Cart::for_user(42).await?;
/// cart.add(&shirt, 2).await?;   // Err(NotEnoughStock) when fewer than 2 are left
/// assert_eq!(cart.hold_of(&shirt).await?.map(|hold| hold.quantity), Some(2));
/// # Ok(()) }
/// ```
impl HoldsStock for Cart {}

/// Holds each variant on `cart`'s lines, its total across them, in id order, and releases the
/// ones no longer on a line, or every hold when no line is a variant. A checked-out cart holds
/// nothing more: checkout holds before it closes the cart, and moves the holds to the order.
/// Without laravel-inventory's provider there's no stock to hold, nor a table to hold it in.
pub(super) async fn hold_lines(cart: &Cart) -> laravel::Result<()> {
    if cart.checked_out_at.is_some() || laravel::config().get::<InventoryConfig>().is_none() {
        return Ok(());
    }
    let lines: Vec<_> = (cart.lines.iter())
        .filter(|line| line.buyable_type == Variant::KIND)
        .collect();
    if lines.is_empty() {
        cart.release().await?;
        return Ok(());
    }
    let held = cart.holds().get().await?;
    let ids: Vec<i64> = (lines.iter().filter_map(|line| line.buyable_id.parse().ok()))
        .chain(held.iter().map(|hold| hold.variant_id))
        .collect();
    let variants: BTreeMap<i64, Variant> = Variant::query()
        .filter(Variant::id.is_in(ids) & Variant::organization_id.eq(current_organization()))
        .get()
        .await?
        .into_iter()
        .map(|variant| (variant.id, variant))
        .collect();

    let mut totals = BTreeMap::<i64, i64>::new();
    for line in lines {
        let id = (line.buyable_id.parse().ok())
            .filter(|id| variants.contains_key(id))
            .ok_or_else(|| Error::Unavailable {
                line: line.id,
                title: line.title.clone(),
            })?;
        *totals.entry(id).or_default() += line.quantity;
    }
    for (id, total) in &totals {
        cart.hold(&variants[id], *total).await?;
    }
    // A variant that was deleted took its hold with it.
    for hold in held
        .iter()
        .filter(|hold| !totals.contains_key(&hold.variant_id))
    {
        if let Some(variant) = variants.get(&hold.variant_id) {
            cart.release().only(variant).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use laravel::model::update;
    use laravel_inventory::InventoryServiceProvider;
    use laravel_inventory::testing::{assert_held, variant};

    use super::*;
    use crate::common::cluster_of;
    use crate::{CartLine, CartServiceProvider};

    #[tokio::test]
    async fn a_closed_cart_holds_nothing_more() {
        let cluster = cluster_of(1, |app| {
            app.with_providers(|providers| {
                providers.add(InventoryServiceProvider::new());
                providers.add(CartServiceProvider::new());
            })
        })
        .await;
        cluster
            .on(0, async || {
                let shirt = variant(10).await;
                let mut cart = Cart::for_user(42).await.unwrap();
                let line = cart.add(&shirt, 2).await.unwrap();
                update!(Cart::query().filter(Cart::id.eq(cart.id)) {
                    checked_out_at: laravel::now(),
                })
                .await
                .unwrap();
                update!(CartLine::query().filter(CartLine::id.eq(line.id)) { quantity: 5 })
                    .await
                    .unwrap();

                let mut closed = Cart::query()
                    .filter(Cart::id.eq(cart.id))
                    .first()
                    .await
                    .unwrap()
                    .unwrap();
                closed.load_lines().await.unwrap();
                hold_lines(&closed).await.unwrap();
                assert_held(&shirt, 2).await;
            })
            .await;
    }
}
