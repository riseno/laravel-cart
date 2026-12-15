//! The `discount` feature: laravel-discount prices a cart, with the codes it has.

use laravel::db::{Builder, Json};
use laravel::model::update;
use laravel_discount::{Basket, Discount, DiscountConfig, Line, Pricing};

use super::organization::current_organization;
use crate::{Cart, Error};

const MOST_CODES: usize = 10;

/// A cart's lines in order, each by its SKU with its tags; its codes; and its user, whom
/// per-customer limits count by. A guest's cart has no customer.
///
/// ```no_run
/// use laravel_cart::prelude::*;
/// use laravel_discount::Discount;
///
/// # async fn example() -> laravel::Result<()> {
/// let cart = Cart::for_user(42).await?;
/// let pricing = Discount::apply("SUMMER10", &cart).await?;   // the cart's codes, and this one
/// println!("{} to pay", pricing.total);
/// # Ok(()) }
/// ```
impl From<&Cart> for Basket {
    fn from(cart: &Cart) -> Self {
        let mut basket = Self::new(cart.currency);
        for line in cart.lines.iter() {
            basket = basket.line(
                Line::new(&line.sku, line.quantity, line.unit_price).tags(line.tags.0.clone()),
            );
        }
        if let Some(user) = &cart.user_id {
            basket = basket.customer(user);
        }
        cart.codes
            .0
            .iter()
            .fold(basket, |basket, code| basket.code(code))
    }
}

impl Cart {
    /// What laravel-discount takes off the cart, with its codes and the shop's automatic
    /// discounts. It's read-only: laravel-orders reserves the codes when it places the order. A
    /// code that doesn't apply any more is in `pricing.rejected`, with why.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let pricing = Cart::for_user(42).await?.pricing().await?;
    /// println!("{} off, {} to pay", pricing.discount, pricing.total);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// laravel-discount's, such as `Invalid` for a line it can't price; [`Error::Config`] when
    /// its provider isn't registered; and the database's.
    pub async fn pricing(&self) -> laravel::Result<Pricing> {
        registered()?;
        Discount::price(self).await
    }

    /// Enters `code`, in any case, and saves it once laravel-discount says the cart can have
    /// it: to the cart's pricing with it. A code the cart has already changes nothing. The codes
    /// it took the place of are in `pricing.displaced()`, and are taken off the cart.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    /// use laravel_discount::DiscountError;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let mut cart = Cart::for_user(42).await?;
    /// match cart.apply_code("summer10").await {
    ///     Ok(pricing) => {
    ///         println!("{} off", pricing.discount);
    ///         for code in pricing.displaced() {
    ///             println!("{code} removed");
    ///         }
    ///     }
    ///     Err(error) if error.is_code_not_found() => { /* say there's no such code */ }
    ///     Err(error) => return Err(error),
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// laravel-discount's, saying why the cart can't have `code`, such as `CodeNotFound`,
    /// `Expired`, `UsedUp` or `DoesntCombine`, and nothing is saved. [`Error::Invalid`] for an
    /// 11th code, [`Error::Closed`] for a checked-out cart, and [`Error::Config`] when
    /// laravel-discount's provider isn't registered.
    pub async fn apply_code(&mut self, code: &str) -> laravel::Result<Pricing> {
        registered()?;
        let pricing = Discount::apply(code, &*self).await?;
        let (organization_id, code) = (current_organization(), normalize(code));
        let displaced = pricing.displaced().to_vec();
        self.change(move |id| async move {
            let mut codes = saved_codes(id, organization_id).await?;
            if codes.contains(&code) {
                return Ok(());
            }
            codes.retain(|kept| !displaced.contains(kept));
            if codes.len() >= MOST_CODES {
                return Err(Error::invalid(
                    format!("You can't enter more than {MOST_CODES} codes."),
                    format!("A cart has {MOST_CODES} codes at most: remove one with cart.remove_code(code) first"),
                )
                .into());
            }
            codes.push(code);
            update!(row(id, organization_id) {
                codes: Json(codes),
            })
            .await?;
            Ok(())
        })
        .await?;
        Ok(pricing)
    }

    /// Takes `code` out, in any case. A code the cart hasn't changes nothing.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// Cart::for_user(42).await?.remove_code("SUMMER10").await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Closed`] for a checked-out cart.
    pub async fn remove_code(&mut self, code: &str) -> laravel::Result<()> {
        if self.id == 0 {
            return Ok(());
        }
        let (organization_id, code) = (current_organization(), normalize(code));
        self.change(move |id| async move {
            let mut codes = saved_codes(id, organization_id).await?;
            let entered = codes.len();
            codes.retain(|kept| *kept != code);
            if codes.len() < entered {
                update!(row(id, organization_id) {
                    codes: Json(codes),
                })
                .await?;
            }
            Ok(())
        })
        .await
    }
}

/// [`Error::Config`] that says to register laravel-discount's provider, whose tables it prices
/// with, when it isn't.
fn registered() -> Result<(), Error> {
    if laravel::config().get::<DiscountConfig>().is_some() {
        return Ok(());
    }
    Err(Error::config(
        "DiscountServiceProvider",
        "isn't registered, so the cart can't be priced with its discounts: add providers.add(laravel_discount::DiscountServiceProvider::new()) before the cart's provider",
    ))
}

/// Cart `id`'s row, whose codes a change reads and writes, so none entered meanwhile is lost.
fn row(id: i64, organization_id: i64) -> Builder<Cart> {
    Cart::query().filter(Cart::id.eq(id) & Cart::organization_id.eq(organization_id))
}

/// Cart `id`'s codes as saved.
async fn saved_codes(id: i64, organization_id: i64) -> laravel::Result<Vec<String>> {
    Ok(row(id, organization_id)
        .first()
        .await?
        .ok_or(Error::Closed)?
        .codes
        .0)
}

/// A code as laravel-discount compares it, and the cart stores it: trimmed, in capitals.
fn normalize(code: &str) -> String {
    code.trim().to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::{cluster, usd};
    use crate::{CartError, Item};

    #[tokio::test]
    async fn without_laravel_discounts_provider_pricing_says_what_to_register() {
        let cluster = cluster(1).await;
        cluster
            .on(0, async || {
                let mut cart = Cart::for_user(42).await.unwrap();
                cart.add(&Item::new("bare-mug", "Mug", usd("8.00")), 1)
                    .await
                    .unwrap();
                for refused in [
                    cart.totals().await.unwrap_err(),
                    cart.apply_code("SUMMER10").await.unwrap_err(),
                ] {
                    assert!(refused.is_misconfigured(), "{refused}");
                    assert!(
                        refused.to_string().contains("DiscountServiceProvider"),
                        "{refused}"
                    );
                }
            })
            .await;
    }
}
