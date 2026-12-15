use std::collections::BTreeMap;
use std::fmt::Write as _;

use laravel::db::Json;
use laravel::model::model;
use laravel::time::Timestamp;
use laravel_currency::Money;
use sha2::{Digest, Sha256};

use crate::Error;

/// One buyable in a cart, with the options the customer chose and a quantity. It keeps a copy of
/// the buyable, its title, SKU, tags, weight and unit price, taken when it was added, so a cart
/// reads without the catalogue. Lines come from [`Cart::add`](crate::Cart::add) and are read from
/// `cart.lines`, oldest first.
///
/// ```no_run
/// use laravel_cart::prelude::*;
///
/// # async fn example() -> laravel::Result<()> {
/// let cart = Cart::for_user(42).await?;
/// for line in cart.lines.iter() {
///     println!("{} × {} at {}: {}", line.quantity, line.title, line.unit_price, line.total()?);
/// }
/// # Ok(()) }
/// ```
///
/// With the `organization` feature, laravel-organization refuses a read without its scope: read
/// lines through their cart, or with `CartLine::scoped()`.
#[cfg_attr(
    feature = "organization",
    laravel_organization::belongs_to_organization
)]
#[model(table = "cart_lines", hooks)]
#[non_exhaustive]
pub struct CartLine {
    pub id: i64,
    /// The cart it's in.
    pub cart_id: i64,
    /// The organization it belongs to, its cart's; `0` without the `organization` feature.
    #[default]
    pub organization_id: i64,
    /// Its buyable's [`KIND`](crate::Buyable::KIND), such as `"inventory_variants"`.
    pub buyable_type: String,
    /// Its buyable's id among its kind.
    pub buyable_id: String,
    pub sku: String,
    /// What the customer sees.
    pub title: String,
    /// The options the customer chose, such as `{"size": "M"}`: other options are another line.
    pub options: Json<BTreeMap<String, String>>,
    /// The hash of `options`, so one buyable with the same options is one line.
    #[serde(skip)]
    pub(crate) options_key: String,
    /// Its buyable's tags, for laravel-discount's conditions.
    pub tags: Json<Vec<String>>,
    /// How many: 1 to 1,000,000,000.
    pub quantity: i64,
    /// What one costs, in the cart's currency: its buyable's price when it was added or repriced.
    #[embed]
    pub unit_price: Money,
    /// What one weighs, for laravel-shipping-calculator.
    pub weight_grams: Option<i64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl CartLine {
    /// What the line costs: its unit price times its quantity, or [`Error::Money`] when that's
    /// too large.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example(shirt: Item) -> laravel::Result<()> {
    /// let line = Cart::for_user(42).await?.add(&shirt, 2).await?;
    /// println!("{}", line.total()?);
    /// # Ok(()) }
    /// ```
    pub fn total(&self) -> Result<Money, Error> {
        Ok(self.unit_price.times(self.quantity)?)
    }
}

/// The key of `options`, a SHA-256 of their JSON, so the unique index of one buyable's line in a
/// cart is short however many options it has.
pub(crate) fn options_key(options: &BTreeMap<String, String>) -> String {
    sha256_hex(serde_json::to_string(options).unwrap_or_default())
}

/// The SHA-256 of `text`, in hex.
pub(crate) fn sha256_hex(text: impl AsRef<[u8]>) -> String {
    Sha256::digest(text)
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_options_have_the_same_key_in_any_order() {
        let options = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect::<BTreeMap<_, _>>()
        };
        let medium = options_key(&options(&[("size", "M"), ("colour", "red")]));
        assert_eq!(
            medium,
            options_key(&options(&[("colour", "red"), ("size", "M")]))
        );
        assert_ne!(
            medium,
            options_key(&options(&[("size", "L"), ("colour", "red")]))
        );
        assert_eq!(options_key(&BTreeMap::new()).len(), 64);
    }
}
