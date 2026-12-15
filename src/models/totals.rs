use laravel_currency::Money;
use serde::Serialize;

use crate::{Cart, Error};

/// What a cart costs, in its currency: its lines, less its discounts, plus the chosen shipping.
///
/// ```no_run
/// use laravel_cart::prelude::*;
///
/// # fn example(totals: Totals) {
/// println!("{} - {} = {}", totals.subtotal, totals.discount, totals.total);
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Totals {
    /// The lines' totals.
    pub subtotal: Money,
    /// With `discount`: what laravel-discount takes off; zero without it.
    pub discount: Money,
    /// With `shipping`: the chosen option's price, `None` until one is chosen.
    pub shipping: Option<Money>,
    /// `subtotal - discount + shipping`.
    pub total: Money,
}

impl Totals {
    /// The totals of `subtotal`, less `discount`, plus `shipping`: [`Error::Money`] when one is
    /// in another currency.
    #[allow(dead_code, reason = "cart.totals() (step 4) adds them up")]
    pub(crate) fn new(
        subtotal: Money,
        discount: Money,
        shipping: Option<Money>,
    ) -> Result<Self, Error> {
        let mut total = subtotal.subtract(discount)?;
        if let Some(shipping) = shipping {
            total = total.add(shipping)?;
        }
        Ok(Self {
            subtotal,
            discount,
            shipping,
            total,
        })
    }
}

/// A line whose buyable's price changed since it was added: checkout refuses with
/// [`Error::PricesChanged`] until the customer has seen the new price.
///
/// ```no_run
/// use laravel_cart::prelude::*;
///
/// # fn example(change: PriceChange) {
/// println!("{} was {}, now {}", change.title, change.was, change.now);
/// # }
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct PriceChange {
    /// The line's id.
    pub line: i64,
    /// The line's title.
    pub title: String,
    /// Its unit price when it was added.
    pub was: Money,
    /// Its unit price now, which the line has from now on.
    pub now: Money,
}

/// A checked-out cart, for laravel-orders to make an order from: the cart, closed, with its
/// lines, and what it costs, priced and quoted once more.
///
/// ```no_run
/// use laravel_cart::prelude::*;
///
/// # fn example(checkout: Checkout) {
/// println!("cart {} for {}", checkout.cart.id, checkout.totals.total);
/// # }
/// ```
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Checkout {
    /// The cart, closed, with its lines.
    pub cart: Cart,
    /// What it costs.
    pub totals: Totals,
    /// With `discount`: laravel-discount's pricing of the cart, with its codes, for the order to
    /// reserve.
    #[cfg(feature = "discount")]
    pub pricing: laravel_discount::Pricing,
    /// With `shipping`: what's shipped, `None` when the cart has no address.
    #[cfg(feature = "shipping")]
    pub shipment: Option<laravel_shipping_calculator::Shipment>,
    /// With `shipping`: the chosen option, for the order to confirm with `Shipping::confirm`.
    #[cfg(feature = "shipping")]
    pub shipping: Option<laravel_shipping_calculator::ShippingOption>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::usd;

    #[test]
    fn the_total_is_the_subtotal_less_the_discount_plus_shipping() {
        let totals = Totals::new(usd("50.00"), usd("5.00"), Some(usd("4.99"))).unwrap();
        assert_eq!(totals.total, usd("49.99"));
        let totals = Totals::new(usd("50.00"), usd("0.00"), None).unwrap();
        assert_eq!(totals.total, usd("50.00"));
        let euros = Money::of("1.00", "EUR").unwrap();
        assert!(Totals::new(usd("50.00"), euros, None).is_err());
    }
}
