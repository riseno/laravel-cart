//! [`Item`], a buyable for tests.

mod assertions;

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use laravel_currency::{Currency, Money};

use crate::Buyable;

/// The items made, by id, as a catalogue keeps them.
static CATALOGUE: LazyLock<Mutex<HashMap<String, Item>>> = LazyLock::new(Mutex::default);

/// A buyable kept in memory with a price you set, for tests and examples: a cart can find it again
/// by its id, as it does a product, until [`Item::remove`]. Items are shared by every test in the
/// process, so give each test ids of its own.
///
/// ```
/// use laravel_cart::prelude::*;
///
/// let shirt = Item::new("SHIRT", "Shirt", Money::of("19.00", "USD").unwrap())
///     .tags(["summer"])
///     .weight_grams(200);
/// ```
#[derive(Clone, Debug)]
pub struct Item {
    id: String,
    title: String,
    price: Money,
    tags: Vec<String>,
    weight_grams: Option<i64>,
}

impl Item {
    /// Item `id`, called `title`, at `price`, in the catalogue in place of any item `id` was.
    ///
    /// ```
    /// use laravel_cart::prelude::*;
    ///
    /// let shirt = Item::new("SHIRT", "Shirt", Money::of("19.00", "USD").unwrap());
    /// ```
    pub fn new(id: impl Into<String>, title: impl Into<String>, price: Money) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            price,
            tags: Vec::new(),
            weight_grams: None,
        }
        .keep()
    }

    /// Its tags, for laravel-discount's conditions.
    ///
    /// ```
    /// use laravel_cart::prelude::*;
    ///
    /// let shirt = Item::new("SHIRT", "Shirt", Money::of("19.00", "USD").unwrap()).tags(["summer"]);
    /// ```
    #[must_use]
    pub fn tags(mut self, tags: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.tags = tags.into_iter().map(Into::into).collect();
        self.keep()
    }

    /// What one weighs, for laravel-shipping-calculator.
    ///
    /// ```
    /// use laravel_cart::prelude::*;
    ///
    /// let shirt = Item::new("SHIRT", "Shirt", Money::of("19.00", "USD").unwrap()).weight_grams(200);
    /// ```
    #[must_use]
    pub fn weight_grams(mut self, grams: i64) -> Self {
        self.weight_grams = Some(grams);
        self.keep()
    }

    /// Changes item `id`'s price in the catalogue, so a cart that checks the price of its line
    /// finds `price`; the line keeps the old one until then.
    ///
    /// ```
    /// use laravel_cart::prelude::*;
    ///
    /// Item::new("SHIRT", "Shirt", Money::of("19.00", "USD").unwrap());
    /// Item::set_price("SHIRT", Money::of("21.00", "USD").unwrap());
    /// ```
    pub fn set_price(id: &str, price: Money) {
        if let Some(item) = catalogue().get_mut(id) {
            item.price = price;
        }
    }

    /// Takes item `id` out of the catalogue, so a cart that checks its line finds it gone.
    ///
    /// ```
    /// use laravel_cart::prelude::*;
    ///
    /// Item::new("SHIRT", "Shirt", Money::of("19.00", "USD").unwrap());
    /// Item::remove("SHIRT");
    /// ```
    pub fn remove(id: &str) {
        catalogue().remove(id);
    }

    fn keep(self) -> Self {
        catalogue().insert(self.id.clone(), self.clone());
        self
    }
}

fn catalogue() -> std::sync::MutexGuard<'static, HashMap<String, Item>> {
    CATALOGUE.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Buyable for Item {
    const KIND: &'static str = "items";

    fn buyable_id(&self) -> String {
        self.id.clone()
    }

    async fn title(&self) -> laravel::Result<String> {
        Ok(self.title.clone())
    }

    async fn price(&self, _currency: Currency) -> laravel::Result<Money> {
        Ok(self.price)
    }

    async fn find_buyable(id: &str) -> laravel::Result<Option<Self>> {
        Ok(catalogue().get(id).cloned())
    }

    fn tags(&self) -> Vec<String> {
        self.tags.clone()
    }

    fn weight_grams(&self) -> Option<i64> {
        self.weight_grams
    }
}
