use laravel::db::{self, Json};
use laravel::model::update;
use laravel_currency::{Currency, Money};
use serde::Serialize;

use super::cart::{ATTEMPTS, found};
use crate::integrations::{self, organization::current_organization};
use crate::{Buyables, Cart, CartLine, Error};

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

impl Cart {
    /// What the cart costs: its subtotal; with `discount`, less what laravel-discount takes off;
    /// and with `shipping`, plus the chosen option's price, quoted again: none when its service
    /// isn't offered any more.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let totals = Cart::for_user(42).await?.totals().await?;
    /// println!("{} to pay", totals.total);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Money`] for a total too large; laravel-discount's and laravel-shipping-calculator's,
    /// with their features; and the database's.
    pub async fn totals(&self) -> laravel::Result<Totals> {
        Ok(self.priced().await?.totals)
    }

    /// Finds each saved line's buyable again, in the cart's currency, and saves its price, title,
    /// SKU, tags and weight: awaited, it's the lines whose price moved, as checkout refuses them.
    /// It reads the lines as they're saved, so one merged in on another server is repriced too.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// for change in Cart::for_user(42).await?.reprice().await? {
    ///     println!("{} was {}, now {}", change.title, change.was, change.now);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`] for a buyable gone from the catalogue, and nothing is saved;
    /// [`Error::UnknownBuyable`] for a kind no provider registered; [`Error::Money`] for a price in
    /// another currency; and [`Error::Closed`] for a checked-out cart.
    pub async fn reprice(&mut self) -> laravel::Result<Vec<PriceChange>> {
        if self.id == 0 {
            return Ok(Vec::new());
        }
        let currency = self.currency;
        self.change(move |id| async move { Self::reprice_saved(id, currency).await })
            .await
    }

    /// Checks the cart out: in one transaction, it closes the cart, prices and quotes it once
    /// more, and calls `f` with the [`Checkout`], such as to make the order. An error from `f`
    /// rolls it all back, so the cart is open as it was; awaited, it's what `f` gives. The next
    /// `Cart::current()` is a new cart. `f` is cloned to try again when the database asks to.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let mut cart = Cart::for_user(42).await?;
    /// let total = cart
    ///     .checkout(async |checkout: Checkout| Ok(checkout.totals.total))
    ///     .await?;
    /// println!("ordered for {total}");
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Empty`] for a cart with no lines; [`Error::PricesChanged`] when a saved line's
    /// price moved, such as one merged in on another server, with the new prices saved, so check
    /// out again; [`Error::Unavailable`] for a buyable gone from the catalogue; with `discount`,
    /// laravel-discount's error of a code that doesn't apply any more, which is taken off; with
    /// `shipping`, [`Error::AddressMissing`] for a line with a weight and no address,
    /// [`Error::ShippingNotChosen`] for an address with no option chosen, and
    /// laravel-shipping-calculator's `OptionGone` when the chosen option isn't offered now;
    /// [`Error::Closed`] for a cart checked out already, such as on another server; and `f`'s.
    pub async fn checkout<T, F>(&mut self, f: F) -> laravel::Result<T>
    where
        F: AsyncFnOnce(Checkout) -> laravel::Result<T> + Clone,
    {
        if self.is_empty() {
            return Err(Error::Empty.into());
        }
        let id = self.id;
        // A refusal that saved new prices or took codes off commits them, so the transaction
        // gives it as its value.
        let (cart, value) = db::transaction_with_attempts(ATTEMPTS, async move |_| {
            let organization_id = current_organization();
            let open = || {
                Self::id.eq(id)
                    & Self::organization_id.eq(organization_id)
                    & Self::checked_out_at.is_null()
            };
            let locked = update!(Self::query().filter(open()) {
                updated_at: laravel::now(),
            })
            .await?;
            if !found(locked, Self::query().filter(open())).await? {
                return Err(Error::Closed.into());
            }
            let mut cart = Self::query()
                .filter(open())
                .first()
                .await?
                .ok_or(Error::Closed)?;
            let changes = Self::reprice_saved(id, cart.currency).await?;
            cart.load_lines().await?;
            if !changes.is_empty() {
                return Ok((cart, Err(Error::PricesChanged { changes }.into())));
            }
            if cart.is_empty() {
                return Err(Error::Empty.into());
            }
            #[cfg(feature = "discount")]
            {
                let rejected = cart.pricing().await?.rejected;
                if let Some(first) = rejected.first() {
                    let refused = first.error.clone().into();
                    cart.codes
                        .0
                        .retain(|code| rejected.iter().all(|gone| gone.code != *code));
                    update!(Self::query().filter(open()) {
                        codes: Json(cart.codes.0.clone()),
                    })
                    .await?;
                    return Ok((cart, Err(refused)));
                }
            }
            integrations::lines_changed(&mut cart).await?;
            #[cfg(feature = "shipping")]
            match (&cart.shipping_address, &cart.shipping_option) {
                (None, _) if cart.lines.iter().any(|line| line.weight_grams.is_some()) => {
                    return Err(Error::AddressMissing.into());
                }
                (Some(_), None) => return Err(Error::ShippingNotChosen.into()),
                _ => {}
            }
            let now = laravel::now();
            cart.checked_out_at = Some(now.timestamp());
            cart.open_key = None;
            update!(Self::query().filter(open()) {
                checked_out_at: now,
                open_key: None,
            })
            .await?;
            let checkout = cart.priced().await?;
            #[cfg(feature = "shipping")]
            if let (Some(option), None) = (&cart.shipping_option, &checkout.shipping) {
                return Err(laravel_shipping_calculator::Error::OptionGone {
                    option: option.clone(),
                }
                .into());
            }
            let value = f(checkout).await?;
            Ok((cart, Ok(value)))
        })
        .await?;
        *self = cart;
        value
    }

    /// Finds the buyable of each of cart `id`'s saved lines again, in `currency`, and saves its
    /// price, title, SKU, tags and weight: the lines whose price moved. It runs in its callers'
    /// transaction, so a buyable gone rolls back what it saved. It reads the saved lines, not a
    /// copy's, so a line merged or added on another server is repriced too.
    async fn reprice_saved(id: i64, currency: Currency) -> laravel::Result<Vec<PriceChange>> {
        let organization_id = current_organization();
        let saved =
            move || CartLine::cart_id.eq(id) & CartLine::organization_id.eq(organization_id);
        let lines = CartLine::query()
            .filter(saved())
            .order_by(CartLine::id.asc())
            .get()
            .await?;
        let mut changes = Vec::new();
        for line in lines {
            let snapshot = Buyables::find(&line.buyable_type, &line.buyable_id, currency)
                .await?
                .ok_or_else(|| Error::Unavailable {
                    line: line.id,
                    title: line.title.clone(),
                })?;
            if snapshot.price != line.unit_price {
                changes.push(PriceChange {
                    line: line.id,
                    title: snapshot.title.clone(),
                    was: line.unit_price,
                    now: snapshot.price,
                });
            }
            update!(CartLine::query().filter(CartLine::id.eq(line.id) & saved()) {
                unit_price: snapshot.price,
                title: &snapshot.title,
                sku: &snapshot.sku,
                tags: Json(snapshot.tags),
                weight_grams: snapshot.weight_grams,
            })
            .await?;
        }
        Ok(changes)
    }

    /// The cart priced and quoted as it is now: the [`Checkout`] it would check out as.
    async fn priced(&self) -> laravel::Result<Checkout> {
        #[cfg(feature = "discount")]
        let pricing = self.pricing().await?;
        #[cfg(feature = "discount")]
        let discount = pricing.discount;
        #[cfg(not(feature = "discount"))]
        let discount = Money::zero(self.currency)?;
        #[cfg(feature = "shipping")]
        let (shipment, shipping) = {
            #[cfg(feature = "discount")]
            let free_shipping = pricing.free_shipping;
            #[cfg(not(feature = "discount"))]
            let free_shipping = false;
            let shipment = self.shipment_for(free_shipping)?;
            let shipping = self.chosen_shipping(shipment.as_ref()).await?;
            (shipment, shipping)
        };
        #[cfg(feature = "shipping")]
        let price = shipping.as_ref().map(|option| option.price);
        #[cfg(not(feature = "shipping"))]
        let price = None;
        Ok(Checkout {
            cart: self.clone(),
            totals: Totals::new(self.subtotal()?, discount, price)?,
            #[cfg(feature = "discount")]
            pricing,
            #[cfg(feature = "shipping")]
            shipment,
            #[cfg(feature = "shipping")]
            shipping,
        })
    }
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
