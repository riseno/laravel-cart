//! The `inventory` feature: laravel-inventory's variants are buyables, priced in the cart's
//! currency, and a cart holds stock.

use std::collections::BTreeMap;

use laravel::model::update;
use laravel_currency::{Currency, Money, Rounding};
use laravel_inventory::{HoldsStock, InventoryConfig, Product, Variant};

use super::organization::current_organization;
use crate::{Buyable, Cart, CartLine, Error, Lowered};

/// A variant on a line is its id, its product's title then its own (such as "T-shirt / S / Red",
/// or the product's alone for a product with no options), its SKU (its id until one is set) and
/// weight; its price is the one set in the cart's currency, else its base price converted,
/// rounded up.
impl Buyable for Variant {
    const KIND: &'static str = "inventory_variants";

    fn buyable_id(&self) -> String {
        self.id.to_string()
    }

    async fn title(&self) -> laravel::Result<String> {
        Ok(match Product::find(self.product_id).await? {
            Some(product) if product.title != self.title => {
                format!("{} / {}", product.title, self.title)
            }
            _ => self.title.clone(),
        })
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
/// Without laravel-inventory's provider a cart of other buyables holds nothing, as there's no
/// table to hold in, and a variant's line is refused with what to register.
pub(super) async fn hold_lines(cart: &Cart) -> laravel::Result<()> {
    if cart.checked_out_at.is_some() {
        return Ok(());
    }
    let lines: Vec<_> = (cart.lines.iter())
        .filter(|line| line.buyable_type == Variant::KIND)
        .collect();
    if lines.is_empty() {
        return release(cart).await;
    }
    if !registered() {
        return Err(Error::config(
            "InventoryServiceProvider",
            "isn't registered, so the cart can't hold its variants' stock: add providers.add(laravel_inventory::InventoryServiceProvider::new()) before the cart's provider",
        )
        .into());
    }
    let held = cart.holds().get().await?;
    let ids = (lines.iter().filter_map(|line| line.buyable_id.parse().ok()))
        .chain(held.iter().map(|hold| hold.variant_id));
    let variants = variants(ids).await?;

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

/// Lowers `cart`'s lines to the stock left for it once a guest's are merged in, newest first,
/// and takes out a line lowered to 0 or of a variant gone or not for sale, so the merge holds
/// what's left instead of failing on every request; returns the lines it lowered.
// ponytail: stock taken by another cart between this and the hold that follows fails the merge,
// which is tried again on the next request.
pub(super) async fn fit_stock(cart: &mut Cart) -> laravel::Result<Vec<Lowered>> {
    let mut lowered = Vec::new();
    if !registered() {
        return Ok(lowered);
    }
    cart.load_lines().await?;
    let lines: Vec<_> = (cart.lines.iter())
        .filter(|line| line.buyable_type == Variant::KIND)
        .collect();
    let variants = variants(lines.iter().filter_map(|line| line.buyable_id.parse().ok())).await?;
    let mut totals = BTreeMap::<&str, i64>::new();
    for line in &lines {
        *totals.entry(&line.buyable_id).or_default() += line.quantity;
    }
    for (id, total) in totals {
        let left = match id.parse().ok().and_then(|id| variants.get(&id)) {
            None => 0,
            Some(variant) => match cart.hold(variant, total).await {
                Ok(_) => continue,
                Err(error) => match error.downcast_ref() {
                    Some(laravel_inventory::Error::NotEnoughStock { available, .. }) => {
                        (*available).max(0)
                    }
                    Some(laravel_inventory::Error::NotForSale { .. }) => 0,
                    _ => return Err(error),
                },
            },
        };
        let mut over = total - left;
        for line in lines.iter().rev().filter(|line| line.buyable_id == id) {
            let cut = over.min(line.quantity);
            if cut == 0 {
                break;
            }
            over -= cut;
            let row = CartLine::query().filter(
                CartLine::id.eq(line.id) & CartLine::organization_id.eq(line.organization_id),
            );
            if cut == line.quantity {
                row.delete().await?;
            } else {
                update!(row {
                    quantity: line.quantity - cut
                })
                .await?;
            }
            tracing::info!(
                cart = cart.id,
                line = line.id,
                quantity = line.quantity - cut,
                "the merge lowered a line to the stock left"
            );
            lowered.push(Lowered {
                line: line.id,
                title: line.title.clone(),
                from: line.quantity,
                to: line.quantity - cut,
            });
        }
    }
    Ok(lowered)
}

/// Gives back `cart`'s holds; without laravel-inventory's provider it holds none.
pub(super) async fn release(cart: &Cart) -> laravel::Result<()> {
    if registered() {
        cart.release().await?;
    }
    Ok(())
}

/// Whether laravel-inventory's provider is registered, with its tables.
fn registered() -> bool {
    laravel::config().get::<InventoryConfig>().is_some()
}

/// The current organization's variants of `ids`, by id.
async fn variants(ids: impl IntoIterator<Item = i64>) -> laravel::Result<BTreeMap<i64, Variant>> {
    let ids: Vec<i64> = ids.into_iter().collect();
    Ok(Variant::query()
        .filter(Variant::id.is_in(ids) & Variant::organization_id.eq(current_organization()))
        .get()
        .await?
        .into_iter()
        .map(|variant| (variant.id, variant))
        .collect())
}

#[cfg(test)]
mod tests {
    use laravel::testing::prelude::*;
    use laravel::time::ToSpan;
    use laravel_inventory::InventoryServiceProvider;
    use laravel_inventory::testing::{assert_held, variant};

    use super::*;
    use crate::common::{cluster, cluster_of, usd};
    use crate::{CartError, CartServiceProvider, Item};

    #[tokio::test]
    async fn without_laravel_inventorys_provider_a_variants_line_is_refused_with_what_to_register()
    {
        let cluster = cluster(1).await;
        cluster
            .on(0, async || {
                let mut cart = Cart::for_user(42).await.unwrap();
                let shirt = Item::new("bare-shirt", "Shirt", usd("19.00"));
                let line = cart.add(&shirt, 1).await.unwrap();
                update!(CartLine::query().filter(CartLine::id.eq(line.id)) {
                    buyable_type: Variant::KIND,
                })
                .await
                .unwrap();

                let refused = cart.set_quantity(line.id, 2).await.unwrap_err();
                assert!(refused.is_misconfigured(), "{refused}");
                assert!(
                    refused.to_string().contains("InventoryServiceProvider"),
                    "{refused}"
                );
            })
            .await;
        cluster.apps[0].travel(31.days());
        cluster.apps[0]
            .command("cart:prune")
            .await
            .assert_error_output_contains("Deleted 1 cart.");
    }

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
