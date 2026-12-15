use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use laravel_currency::{Currency, Money};

use crate::{Error, Item};

/// Anything a cart can hold, as Cashier's `Billable` is anything that pays: it says its kind, id,
/// title and price in a currency, and the cart keeps a copy of them on the line, so a cart reads
/// without the catalogue. laravel-inventory's `Variant` is one with the `inventory` feature, and
/// [`Item`] is one for tests; register yours with
/// [`CartServiceProvider::buyable`](crate::CartServiceProvider::buyable), so a cart can find it
/// again to check its price.
///
/// ```
/// use laravel_cart::prelude::*;
///
/// struct Ticket {
///     id: i64,
///     event: String,
/// }
///
/// impl Buyable for Ticket {
///     const KIND: &'static str = "tickets";
///
///     fn buyable_id(&self) -> String {
///         self.id.to_string()
///     }
///
///     async fn title(&self) -> laravel::Result<String> {
///         Ok(format!("Ticket for {}", self.event))
///     }
///
///     async fn price(&self, currency: Currency) -> laravel::Result<Money> {
///         Ok(Money::of("25.00", currency)?)
///     }
///
///     async fn find_buyable(id: &str) -> laravel::Result<Option<Self>> {
///         Ok(None) // find it in your catalogue
///     }
/// }
/// ```
pub trait Buyable: Send + Sync + Sized + 'static {
    /// What kind it is, kept on the line as `buyable_type`: a table name, such as `"products"`.
    /// Two buyables of one kind can't share an id.
    const KIND: &'static str;

    /// Its id among its kind, kept on the line as `buyable_id`: up to 64 characters.
    fn buyable_id(&self) -> String;

    /// What the customer sees on the line.
    fn title(&self) -> impl Future<Output = laravel::Result<String>> + Send;

    /// Its SKU, kept on the line; its id by default.
    fn sku(&self) -> String {
        self.buyable_id()
    }

    /// What one costs in `currency`, the cart's: a price in another currency is refused with
    /// [`Error::Money`], and one below zero with [`Error::Invalid`].
    fn price(&self, currency: Currency) -> impl Future<Output = laravel::Result<Money>> + Send;

    /// The buyable with `id`, or `None` when it's gone from the catalogue: how a cart checks the
    /// price of a line it has.
    fn find_buyable(id: &str) -> impl Future<Output = laravel::Result<Option<Self>>> + Send;

    /// Its tags, kept on the line for laravel-discount's conditions; none by default.
    fn tags(&self) -> Vec<String> {
        Vec::new()
    }

    /// What one weighs, kept on the line for laravel-shipping-calculator; `None` by default.
    fn weight_grams(&self) -> Option<i64> {
        None
    }
}

/// What a line keeps of its buyable: the copy a cart reads without the catalogue.
#[derive(Clone, Debug)]
pub(crate) struct Snapshot {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) sku: String,
    pub(crate) price: Money,
    pub(crate) tags: Vec<String>,
    pub(crate) weight_grams: Option<i64>,
}

impl Snapshot {
    /// `buyable` as a line in `currency` keeps it.
    pub(crate) async fn of<B: Buyable>(buyable: &B, currency: Currency) -> laravel::Result<Self> {
        let price = buyable.price(currency).await?;
        if price.currency != currency {
            return Err(Error::Money(laravel_currency::Error::CurrencyMismatch {
                expected: currency,
                found: price.currency,
            })
            .into());
        }
        if price.is_negative() {
            return Err(Error::invalid(
                "This item can't be bought right now.",
                format!(
                    "{} {} has a price below zero, {price}: Buyable::price must give zero or more",
                    B::KIND,
                    buyable.buyable_id()
                ),
            )
            .into());
        }
        Ok(Self {
            id: buyable.buyable_id(),
            title: buyable.title().await?,
            sku: buyable.sku(),
            price,
            tags: buyable.tags(),
            weight_grams: buyable.weight_grams(),
        })
    }
}

/// Finds a buyable of one kind by its id, as a line in a currency keeps it.
pub(crate) type Lookup =
    fn(String, Currency) -> Pin<Box<dyn Future<Output = laravel::Result<Option<Snapshot>>> + Send>>;

/// The [`Lookup`] of `B`.
pub(crate) fn lookup<B: Buyable>(
    id: String,
    currency: Currency,
) -> Pin<Box<dyn Future<Output = laravel::Result<Option<Snapshot>>> + Send>> {
    Box::pin(async move {
        let Some(buyable) = B::find_buyable(&id).await? else {
            return Ok(None);
        };
        Ok(Some(Snapshot::of(&buyable, currency).await?))
    })
}

/// The kinds of buyable the provider registered, so a cart can find a line's buyable again.
pub(crate) struct Buyables(HashMap<&'static str, Lookup>);

impl Buyables {
    /// [`Item`], laravel-inventory's `Variant` with `inventory`, and `yours`.
    pub(crate) fn new(yours: impl IntoIterator<Item = (&'static str, Lookup)>) -> Self {
        let mut kinds = HashMap::from([(Item::KIND, lookup::<Item> as Lookup)]);
        #[cfg(feature = "inventory")]
        kinds.insert(
            laravel_inventory::Variant::KIND,
            lookup::<laravel_inventory::Variant>,
        );
        kinds.extend(yours);
        Self(kinds)
    }

    /// The lookup of `kind`: [`Error::UnknownBuyable`] when no provider registered it.
    pub(crate) async fn lookup_of(kind: &str) -> laravel::Result<Lookup> {
        let buyables = laravel::resolve::<Self>().await.map_err(|_| {
            Error::config(
                "CartServiceProvider",
                "isn't registered: add providers.add(CartServiceProvider::new()) to the application",
            )
        })?;
        Ok(*buyables.0.get(kind).ok_or_else(|| Error::UnknownBuyable {
            kind: kind.to_owned(),
        })?)
    }

    /// The buyable of `kind` with `id`, as a line in `currency` keeps it, or `None` when it's
    /// gone from the catalogue.
    pub(crate) async fn find(
        kind: &str,
        id: &str,
        currency: Currency,
    ) -> laravel::Result<Option<Snapshot>> {
        Self::lookup_of(kind).await?(id.to_owned(), currency).await
    }
}
