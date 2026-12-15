//! The `shipping` feature: laravel-shipping-calculator quotes a cart's shipment, and the cart
//! keeps the option chosen.

use laravel::db::Json;
use laravel::model::update;
use laravel_shipping_calculator::{
    Address, Line, Quotes, Shipment, Shipping, ShippingOption, Weight,
};

use super::organization::current_organization;
use crate::{Cart, Error};

impl Cart {
    /// Ships the cart to `address`, saved, and clears the chosen option, which was quoted for
    /// the old one. A new cart is saved first.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    /// use laravel_shipping_calculator::Address;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let mut cart = Cart::for_user(42).await?;
    /// cart.ship_to(Address::new("GB").city("London").postcode("SW1A 1AA")).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Closed`] for a checked-out cart, and the database's.
    pub async fn ship_to(&mut self, address: Address) -> laravel::Result<()> {
        let address = Json(serde_json::to_value(&address)?);
        let organization_id = current_organization();
        self.change(move |id| async move {
            update!(Self::query().filter(Self::id.eq(id) & Self::organization_id.eq(organization_id)) {
                shipping_address: address,
                shipping_option: None,
                shipping_service: None,
            })
            .await?;
            Ok(())
        })
        .await
    }

    /// Where the cart is shipped, `None` until [`ship_to`](Self::ship_to).
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// if let Some(address) = Cart::for_user(42).await?.address() {
    ///     println!("to {}", address.country);
    /// }
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn address(&self) -> Option<Address> {
        let address = self.shipping_address.as_ref()?;
        serde_json::from_value(address.0.clone()).ok()
    }

    /// What laravel-shipping-calculator quotes: the lines, with their quantities and weights,
    /// to the cart's address, for its subtotal. With `discount`, it ships free when a code or an
    /// automatic discount says. `None` without an address or a line.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// if let Some(shipment) = Cart::for_user(42).await?.shipment().await? {
    ///     println!("{:?}", shipment.weight());
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Money`] for a subtotal too large; with `discount`, laravel-discount's; and the
    /// database's.
    #[cfg_attr(
        not(feature = "discount"),
        allow(
            clippy::unused_async,
            reason = "with `discount`, it awaits the pricing"
        )
    )]
    pub async fn shipment(&self) -> laravel::Result<Option<Shipment>> {
        #[cfg(feature = "discount")]
        let free_shipping = self.pricing().await?.free_shipping;
        #[cfg(not(feature = "discount"))]
        let free_shipping = false;
        self.shipment_for(free_shipping)
    }

    /// The options laravel-shipping-calculator offers for [`shipment`](Self::shipment), cheapest
    /// first, each with the id [`choose_shipping`](Self::choose_shipping) takes.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// for option in Cart::for_user(42).await?.shipping_options().await?.options {
    ///     println!("{} {}: {}", option.id, option.service, option.price);
    /// }
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] without an address or a line; laravel-shipping-calculator's, such as
    /// `NoOptions` when nothing ships there; and [`shipment`](Self::shipment)'s.
    pub async fn shipping_options(&self) -> laravel::Result<Quotes> {
        let Some(shipment) = self.shipment().await? else {
            return Err(self.unquotable().into());
        };
        Shipping::quote(&shipment).await
    }

    /// Chooses option `id` of [`shipping_options`](Self::shipping_options), found in a fresh
    /// quote, and saves it: awaited, it's the option. A new address clears it. A change to the
    /// lines finds it again by its provider, carrier and service in a new quote, and saves its
    /// new id, or clears it when that service isn't offered any more.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example(id: &str) -> laravel::Result<()> {
    /// let option = Cart::for_user(42).await?.choose_shipping(id).await?;
    /// println!("{} for {}", option.service, option.price);
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// laravel-shipping-calculator's `OptionGone` when the quote hasn't option `id`, and
    /// [`shipping_options`](Self::shipping_options)'s; [`Error::Closed`] for a checked-out cart.
    pub async fn choose_shipping(&mut self, id: &str) -> laravel::Result<ShippingOption> {
        let quotes = self.shipping_options().await?;
        let option = quotes.find(id).cloned().ok_or_else(|| {
            laravel_shipping_calculator::Error::OptionGone {
                option: id.to_owned(),
            }
        })?;
        let (organization_id, id) = (current_organization(), option.id.clone());
        let service = Json(service(&option));
        self.change(move |cart| async move {
            update!(Self::query().filter(Self::id.eq(cart) & Self::organization_id.eq(organization_id)) {
                shipping_option: id,
                shipping_service: service,
            })
            .await?;
            Ok(())
        })
        .await?;
        Ok(option)
    }

    /// [`shipment`](Self::shipment), shipped free when `free_shipping`.
    pub(crate) fn shipment_for(&self, free_shipping: bool) -> laravel::Result<Option<Shipment>> {
        let Some(address) = self.address().filter(|_| !self.is_empty()) else {
            return Ok(None);
        };
        let mut shipment = Shipment::to(address, self.subtotal()?).free_shipping(free_shipping);
        for line in self.lines.iter() {
            let mut shipped = Line::new(&line.sku, line.quantity, line.unit_price);
            if let Some(grams) = line.weight_grams {
                shipped = shipped.weight(Weight::g(grams)?);
            }
            shipment = shipment.line(shipped);
        }
        Ok(Some(shipment))
    }

    /// The chosen option, found by its service in a fresh quote of `shipment`: `None` when none
    /// is chosen, or it's gone.
    pub(crate) async fn chosen_shipping(
        &self,
        shipment: Option<&Shipment>,
    ) -> laravel::Result<Option<ShippingOption>> {
        let (Some(chosen), Some(shipment)) = (&self.shipping_service, shipment) else {
            return Ok(None);
        };
        let quotes = Shipping::quote(shipment).await?;
        Ok((quotes.options.into_iter()).find(|option| service(option) == chosen.0))
    }

    /// Finds the chosen option again in a quote of the lines as they are, a new shipment with
    /// new ids, and saves its id, or clears it when its service isn't offered any more. A quote
    /// that fails keeps it, and a cart with no lines has nothing to quote.
    pub(crate) async fn refind_shipping(&mut self) -> laravel::Result<()> {
        if self.shipping_service.is_none() {
            return Ok(());
        }
        let Some(shipment) = self.shipment_for(false)? else {
            return Ok(());
        };
        let found = match self.chosen_shipping(Some(&shipment)).await {
            Ok(found) => found,
            Err(error)
                if matches!(
                    error.downcast_ref(),
                    Some(laravel_shipping_calculator::Error::NoOptions { .. })
                ) =>
            {
                None
            }
            Err(error) => {
                tracing::warn!(cart = self.id, %error, "the chosen shipping option wasn't quoted again for the new lines: it's kept");
                return Ok(());
            }
        };
        let id = found.map(|option| option.id);
        if id == self.shipping_option {
            return Ok(());
        }
        let row = Self::query()
            .filter(Self::id.eq(self.id) & Self::organization_id.eq(self.organization_id));
        if let Some(id) = &id {
            update!(row {
                shipping_option: id
            })
            .await?;
        } else {
            update!(row {
                shipping_option: None,
                shipping_service: None,
            })
            .await?;
            self.shipping_service = None;
        }
        self.shipping_option = id;
        Ok(())
    }

    /// Why the cart has no shipment to quote.
    fn unquotable(&self) -> Error {
        if self.shipping_address.is_none() {
            Error::invalid(
                "Add a shipping address first.",
                "The cart has no address to quote: call cart.ship_to(Address::new(..)) first",
            )
        } else {
            Error::invalid(
                "Add an item to your cart first.",
                "The cart has no lines to ship: add one with cart.add(&buyable, quantity) first",
            )
        }
    }
}

/// What an option's id is made of besides the shipment: its provider, its carrier, and its code,
/// else its service.
fn service(option: &ShippingOption) -> serde_json::Value {
    let service = option.code.as_deref().unwrap_or(&option.service);
    serde_json::json!([option.provider, option.carrier, service])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Item;
    use crate::common::{cluster, usd};

    #[tokio::test]
    async fn ships_each_line_and_weighs_those_that_say() {
        let cluster = cluster(1).await;
        let shirt = Item::new("unit-shirt", "Shirt", usd("19.00")).weight_grams(200);
        let card = Item::new("unit-card", "Gift card", usd("10.00"));
        cluster
            .on(0, async || {
                let mut cart = Cart::for_user(1).await.unwrap();
                cart.add(&shirt, 2).await.unwrap();
                cart.add(&card, 1).await.unwrap();
                assert_eq!(cart.shipment_for(false).unwrap(), None, "no address");

                cart.ship_to(Address::new("GB")).await.unwrap();
                let shipment = cart.shipment_for(true).unwrap().unwrap();
                assert!(shipment.free_shipping);
                assert_eq!(shipment.subtotal, usd("48.00"));
                let weights: Vec<_> = shipment
                    .lines
                    .iter()
                    .map(|line| (line.id.as_str(), line.weight.clone()))
                    .collect();
                assert_eq!(
                    weights,
                    [
                        ("unit-shirt", Some(Weight::g(200).unwrap())),
                        ("unit-card", None)
                    ]
                );
                assert_eq!(
                    cart.chosen_shipping(Some(&shipment)).await.unwrap(),
                    None,
                    "none chosen"
                );
            })
            .await;
    }
}
