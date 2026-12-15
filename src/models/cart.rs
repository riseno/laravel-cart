use std::collections::BTreeMap;
use std::fmt::Display;
use std::future::{Future, IntoFuture};
use std::pin::Pin;

use laravel::db::{self, Json};
use laravel::model::{HasMany, Relation, create, model, update};
use laravel::time::Timestamp;
use laravel_currency::{Currency, CurrencyConfig, Money};

use super::buyable::Snapshot;
use super::line::options_key;
use crate::integrations::{self, organization::current_organization};
use crate::{Buyable, Buyables, CartLine, Error};

pub(crate) const ATTEMPTS: u32 = 5;
const MOST_UNITS: i64 = 1_000_000_000;
pub(crate) const MOST_LINES: u64 = 250;
const MOST_OPTIONS: usize = 20;
const LONGEST_OPTION: usize = 255;

/// One customer's open cart, in one currency: its lines, and the codes entered, the address and
/// the shipping option chosen. Get a user's with [`Cart::for_user`]; each change is saved, and
/// `cart.lines` is what's saved, oldest first.
///
/// ```no_run
/// use laravel_cart::prelude::*;
///
/// # async fn example(shirt: Item) -> laravel::Result<()> {
/// let mut cart = Cart::for_user(42).await?;
/// cart.add(&shirt, 2).await?;
/// println!("{} items, {}", cart.count(), cart.subtotal()?);
/// # Ok(()) }
/// ```
///
/// With the `organization` feature, a cart belongs to the organization that was current when it
/// was made, and the package's calls find the current organization's only. laravel-organization
/// refuses an app's own read without its scope: read them with `Cart::scoped()`.
#[cfg_attr(
    feature = "organization",
    laravel_organization::belongs_to_organization
)]
#[model(table = "carts", hooks)]
#[non_exhaustive]
pub struct Cart {
    /// `0` until its first line is added.
    pub id: i64,
    /// The organization it belongs to, `0` without the `organization` feature.
    #[default]
    pub organization_id: i64,
    /// The user it's for, `None` for a guest's.
    pub user_id: Option<String>,
    /// `user:{id}` or `guest:{hash of the token}` while it's open, unique in its organization;
    /// `None` once it's closed.
    #[serde(skip)]
    pub(crate) open_key: Option<String>,
    /// The currency of every line.
    pub currency: Currency,
    /// With `discount`: the codes entered.
    pub codes: Json<Vec<String>>,
    /// With `shipping`: where it's shipped, as laravel-shipping-calculator's `Address`.
    #[serde(skip)]
    pub(crate) shipping_address: Option<Json<serde_json::Value>>,
    /// With `shipping`: the chosen option's id.
    pub shipping_option: Option<String>,
    /// With `shipping`: the chosen option's provider, carrier and service, to find it again in
    /// a new quote.
    #[serde(skip)]
    pub(crate) shipping_service: Option<Json<serde_json::Value>>,
    /// When it was checked out; a checked-out cart doesn't change.
    pub checked_out_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// Its lines, oldest first.
    #[has_many(foreign_key = "cart_id")]
    pub lines: HasMany<CartLine>,
}

impl Cart {
    /// The open cart of user `id` in the current organization, with its lines, or a new one that
    /// isn't saved until a line is added: for a job or a command, which has no visitor. A new
    /// cart's currency is `CURRENCY_DEFAULT`.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// let cart = Cart::for_user(42).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for an id that's empty or longer than 64 characters.
    pub async fn for_user(id: impl Display) -> laravel::Result<Self> {
        let id = id.to_string();
        if id.is_empty() || id.chars().count() > 64 {
            return Err(Error::invalid(
                "Your account can't have a cart.",
                format!("Cart::for_user({id:?}) has no cart: give a user id of 1 to 64 characters"),
            )
            .into());
        }
        Self::open(format!("user:{id}"), Some(id), default_currency()?).await
    }

    /// The open cart of `key` in the current organization, or a new one of `user_id` in
    /// `currency`, unsaved.
    pub(crate) async fn open(
        key: String,
        user_id: Option<String>,
        currency: Currency,
    ) -> laravel::Result<Self> {
        let organization_id = current_organization();
        let found = Self::query()
            .filter(Self::organization_id.eq(organization_id) & Self::open_key.eq(&key))
            .first()
            .await?;
        let mut cart = found.unwrap_or_else(|| {
            let now = laravel::now().timestamp();
            // ponytail: laravel-rust 0.3 has no unsaved model but this literal, with its hidden
            // connection and its lines unloaded, so they're loaded below by a query that finds none.
            Self {
                id: 0,
                organization_id,
                user_id,
                open_key: Some(key),
                currency,
                codes: Json(Vec::new()),
                shipping_address: None,
                shipping_option: None,
                shipping_service: None,
                checked_out_at: None,
                created_at: now,
                updated_at: now,
                lines: HasMany::default(),
                __connection: Default::default(),
            }
        });
        cart.load_lines().await?;
        Ok(cart)
    }

    /// The line `id`, if the cart has it.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example(line: i64) -> laravel::Result<()> {
    /// let cart = Cart::for_user(42).await?;
    /// if let Some(line) = cart.line(line) {
    ///     println!("{}", line.title);
    /// }
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn line(&self, id: i64) -> Option<&CartLine> {
        self.lines.iter().find(|line| line.id == id)
    }

    /// What the lines cost at the prices they were added at: zero in the cart's currency when
    /// it's empty, or [`Error::Money`] when it's too large.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// println!("{}", Cart::for_user(42).await?.subtotal()?);
    /// # Ok(()) }
    /// ```
    pub fn subtotal(&self) -> Result<Money, Error> {
        self.lines
            .iter()
            .try_fold(Money::zero(self.currency)?, |subtotal, line| {
                Ok(subtotal.add(line.total()?)?)
            })
    }

    /// How many units the lines have, not how many lines.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// println!("{} items", Cart::for_user(42).await?.count());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn count(&self) -> i64 {
        self.lines.iter().map(|line| line.quantity).sum()
    }

    /// Whether it has no lines.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// if Cart::for_user(42).await?.is_empty() { /* show the shop */ }
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Adds `quantity` of `buyable`, at its price in the cart's currency, when awaited: to its
    /// line, with the fresh price, title and SKU, when the cart has the buyable with the same
    /// options, else as a new line. A new cart is saved with it, so a refused add saves none.
    /// Awaited, it's the line.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example(shirt: Item) -> laravel::Result<()> {
    /// let mut cart = Cart::for_user(42).await?;
    /// cart.add(&shirt, 1).options([("size", "M")]).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] for a quantity under 1 or over 1,000,000,000, or a line that would be
    /// over it; more than 20 options, or one over 255 characters; and a 251st line.
    /// [`Error::UnknownBuyable`] for a kind no provider registered, [`Error::Money`] for a price
    /// in another currency or a line total too large, and [`Error::Closed`] for a checked-out
    /// cart. With `inventory`, laravel-inventory's `NotEnoughStock` for a variant with fewer
    /// left, and [`Error::Config`] for one when its provider isn't registered.
    pub fn add<'a, B: Buyable>(&'a mut self, buyable: &'a B, quantity: i64) -> PendingAdd<'a, B> {
        PendingAdd {
            cart: self,
            buyable,
            quantity,
            options: BTreeMap::new(),
        }
    }

    /// Sets line `line`'s quantity; `0` removes it. The price stays the one it was added at.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example(line: i64) -> laravel::Result<()> {
    /// Cart::for_user(42).await?.set_quantity(line, 3).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::LineNotFound`] when the cart hasn't line `line`, [`Error::Invalid`] for a
    /// quantity under 0 or over 1,000,000,000, [`Error::Money`] for a line total too large, and
    /// [`Error::Closed`] for a checked-out cart. With `inventory`, as for [`add`](Self::add).
    pub async fn set_quantity(&mut self, line: i64, quantity: i64) -> laravel::Result<()> {
        if quantity == 0 {
            return self.remove(line).await;
        }
        check_quantity(quantity, &format!("cart.set_quantity({line}, {quantity})"))?;
        if self.id == 0 {
            return Err(Error::LineNotFound { line }.into());
        }
        if let Some(found) = self.line(line) {
            found.unit_price.times(quantity)?;
        }
        let organization_id = current_organization();
        self.change(move |cart_id| async move {
            let row = CartLine::id.eq(line)
                & CartLine::cart_id.eq(cart_id)
                & CartLine::organization_id.eq(organization_id);
            let updated = update!(CartLine::query().filter(row.clone()) {
                quantity,
            })
            .await?;
            if !found(updated, CartLine::query().filter(row)).await? {
                return Err(Error::LineNotFound { line }.into());
            }
            Ok(())
        })
        .await
    }

    /// Removes line `line`.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example(line: i64) -> laravel::Result<()> {
    /// Cart::for_user(42).await?.remove(line).await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::LineNotFound`] when the cart hasn't line `line`, and [`Error::Closed`] for a
    /// checked-out cart.
    pub async fn remove(&mut self, line: i64) -> laravel::Result<()> {
        if self.id == 0 {
            return Err(Error::LineNotFound { line }.into());
        }
        let organization_id = current_organization();
        self.change(move |cart_id| async move {
            let removed = CartLine::query()
                .filter(
                    CartLine::id.eq(line)
                        & CartLine::cart_id.eq(cart_id)
                        & CartLine::organization_id.eq(organization_id),
                )
                .delete()
                .await?;
            if removed == 0 {
                return Err(Error::LineNotFound { line }.into());
            }
            Ok(())
        })
        .await
    }

    /// Removes every line.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// Cart::for_user(42).await?.clear().await?;
    /// # Ok(()) }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::Closed`] for a checked-out cart.
    pub async fn clear(&mut self) -> laravel::Result<()> {
        if self.id == 0 {
            return Ok(());
        }
        let organization_id = current_organization();
        self.change(move |cart_id| async move {
            CartLine::query()
                .filter(
                    CartLine::cart_id.eq(cart_id) & CartLine::organization_id.eq(organization_id),
                )
                .delete()
                .await?;
            Ok(())
        })
        .await
    }

    /// Loads the lines again, oldest first.
    pub(crate) async fn load_lines(&mut self) -> laravel::Result<()> {
        let organization_id = current_organization();
        self.load(Self::lines.query(|lines| {
            lines
                .filter(CartLine::organization_id.eq(organization_id))
                .order_by(CartLine::id.asc())
        }))
        .await
    }

    /// Runs `work`, given the cart's id, in one transaction whose first statement locks the cart's
    /// row, so changes to one cart take turns on every server, then reads the row and its lines
    /// again, so the cart is what's saved. A new cart is saved first, in the transaction, so a
    /// refused change saves no cart; two servers saving one visitor's first cart save one, as
    /// the open key is unique and the loser finds the winner's. A checked-out or pruned cart
    /// locks no row: [`Error::Closed`], as does another organization's, whatever its
    /// `organization_id` says.
    pub(crate) async fn change<T, F, W>(&mut self, work: W) -> laravel::Result<T>
    where
        T: Send,
        F: Future<Output = laravel::Result<T>> + Send,
        W: FnOnce(i64) -> F + Clone + Send,
    {
        let (id, key, user_id, currency) = (
            self.id,
            self.open_key.clone().unwrap_or_default(),
            self.user_id.clone(),
            self.currency,
        );
        let (cart, value) = db::transaction_with_attempts(ATTEMPTS, async move |_| {
            let organization_id = current_organization();
            let id = match id {
                // The insert first, as SQLite fails a transaction that reads before it writes
                // beside another, in a savepoint, as a failed statement aborts PostgreSQL's.
                0 => match db::transaction(async |_| {
                    create!(Self {
                        organization_id,
                        open_key: Some(key.clone()),
                        user_id,
                        currency,
                        codes: Json(Vec::new()),
                        ..
                    })
                    .await
                })
                .await
                {
                    Ok(cart) => cart.id,
                    // A locking read, as MySQL's snapshot predates the winner's row, for update,
                    // as two shared locks waiting to update the row deadlock.
                    Err(error) if db::is_unique_violation(&error) => {
                        Self::query()
                            .filter(
                                Self::organization_id.eq(organization_id) & Self::open_key.eq(key),
                            )
                            .lock_for_update()
                            .first()
                            .await?
                            .ok_or(error)?
                            .id
                    }
                    Err(error) => return Err(error),
                },
                id => id,
            };
            let open = Self::id.eq(id)
                & Self::organization_id.eq(organization_id)
                & Self::checked_out_at.is_null();
            let locked = update!(Self::query().filter(open.clone()) {
                updated_at: laravel::now(),
            })
            .await?;
            if !found(locked, Self::query().filter(open)).await? {
                return Err(Error::Closed.into());
            }
            let value = work(id).await?;
            let mut cart = Self::query()
                .filter(Self::id.eq(id) & Self::organization_id.eq(organization_id))
                .first()
                .await?
                .ok_or(Error::Closed)?;
            cart.load_lines().await?;
            integrations::lines_changed(&mut cart).await?;
            Ok((cart, value))
        })
        .await?;
        *self = cart;
        Ok(value)
    }
}

/// An add to a cart, made when it's awaited: to the line. [`Cart::add`] starts one.
#[derive(Debug)]
#[must_use = "an add does nothing until it's awaited"]
pub struct PendingAdd<'a, B: Buyable> {
    cart: &'a mut Cart,
    buyable: &'a B,
    quantity: i64,
    options: BTreeMap<String, String>,
}

impl<B: Buyable> PendingAdd<'_, B> {
    /// The options the customer chose, such as a size: the same buyable with other options is
    /// another line. Up to 20, each name and value up to 255 characters.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example(mut cart: Cart, shirt: Item) -> laravel::Result<()> {
    /// cart.add(&shirt, 1).options([("size", "M"), ("colour", "red")]).await?;
    /// # Ok(()) }
    /// ```
    pub fn options(
        mut self,
        options: impl IntoIterator<Item = (impl Into<String>, impl Into<String>)>,
    ) -> Self {
        self.options = options
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        self
    }

    async fn add(self) -> laravel::Result<CartLine> {
        let Self {
            cart,
            buyable,
            quantity,
            options,
        } = self;
        check_quantity(quantity, &format!("cart.add(&buyable, {quantity})"))?;
        check_options(&options)?;
        Buyables::lookup_of(B::KIND).await?;
        let snapshot = Snapshot::of(buyable, cart.currency).await?;
        snapshot.price.times(quantity)?;

        let organization_id = current_organization();
        let key = options_key(&options);
        let line = cart
            .change(move |cart_id| async move {
                let found = CartLine::query()
                    .filter(
                        CartLine::cart_id.eq(cart_id)
                            & CartLine::organization_id.eq(organization_id)
                            & CartLine::buyable_type.eq(B::KIND)
                            & CartLine::buyable_id.eq(&snapshot.id)
                            & CartLine::options_key.eq(&key),
                    )
                    .first()
                    .await?;
                if let Some(line) = found {
                    let total = line.quantity + quantity;
                    check_quantity(total, &format!("cart.add(&buyable, {quantity})"))?;
                    snapshot.price.times(total)?;
                    update!(CartLine::query().filter(
                        CartLine::id.eq(line.id) & CartLine::organization_id.eq(organization_id)
                    ) {
                        quantity += quantity,
                        unit_price: snapshot.price,
                        title: &snapshot.title,
                        sku: &snapshot.sku,
                        tags: Json(snapshot.tags.clone()),
                        weight_grams: snapshot.weight_grams,
                    })
                    .await?;
                    return Ok(line.id);
                }
                let lines = CartLine::query()
                    .filter(
                        CartLine::cart_id.eq(cart_id)
                            & CartLine::organization_id.eq(organization_id),
                    )
                    .count()
                    .await?;
                if lines >= MOST_LINES {
                    return Err(Error::invalid(
                        "Your cart is full: remove an item to add another.",
                        format!("A cart has {MOST_LINES} lines at most: remove one with cart.remove(line) first"),
                    )
                    .into());
                }
                let line = create!(CartLine {
                    cart_id,
                    organization_id,
                    buyable_type: B::KIND,
                    buyable_id: &snapshot.id,
                    sku: &snapshot.sku,
                    title: &snapshot.title,
                    options: Json(options.clone()),
                    options_key: &key,
                    tags: Json(snapshot.tags.clone()),
                    quantity,
                    unit_price: snapshot.price,
                    weight_grams: snapshot.weight_grams,
                })
                .await?;
                Ok(line.id)
            })
            .await?;
        cart.line(line)
            .cloned()
            .ok_or_else(|| Error::LineNotFound { line }.into())
    }
}

impl<'a, B: Buyable> IntoFuture for PendingAdd<'a, B> {
    type Output = laravel::Result<CartLine>;
    type IntoFuture = Pin<Box<dyn Future<Output = Self::Output> + Send + 'a>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.add())
    }
}

/// Whether an update that counted `changed` rows found any of `rows`. MySQL counts the rows an
/// update changed, not the rows it matched, so one that writes what's there, as a clock that
/// hasn't moved since the last change does, counts 0, though it locks the rows all the same.
pub(crate) async fn found<M>(changed: u64, rows: db::Builder<M>) -> laravel::Result<bool> {
    Ok(changed > 0 || rows.exists().await?)
}

/// A new cart's currency outside a request: `CURRENCY_DEFAULT`, or US dollars without
/// laravel-currency's provider.
pub(crate) fn default_currency() -> Result<Currency, Error> {
    let code = laravel::config()
        .get::<CurrencyConfig>()
        .map_or_else(|| "USD".to_owned(), |config| config.default.clone());
    Currency::of(&code).map_err(|_| {
        Error::config(
            "CURRENCY_DEFAULT",
            format!("is {code:?}: give an ISO 4217 code, such as USD"),
        )
    })
}

/// [`Error::Invalid`] for a quantity under 1 or over 1,000,000,000, in `call`.
fn check_quantity(quantity: i64, call: &str) -> Result<(), Error> {
    if quantity < 1 {
        return Err(Error::invalid(
            "A quantity must be at least 1.",
            format!("{call} changes nothing: give a quantity of 1 or more, or cart.remove(line)"),
        ));
    }
    if quantity > MOST_UNITS {
        return Err(Error::invalid(
            "A quantity can't be over 1,000,000,000.",
            format!("{call} makes a line of {quantity}: give 1,000,000,000 at most"),
        ));
    }
    Ok(())
}

/// [`Error::Invalid`] for more than 20 options, or a name or value that's empty or over 255
/// characters.
fn check_options(options: &BTreeMap<String, String>) -> Result<(), Error> {
    if options.len() > MOST_OPTIONS {
        return Err(Error::invalid(
            "An item can't have that many options.",
            format!(
                ".options(..) gives {} options: give {MOST_OPTIONS} at most",
                options.len()
            ),
        ));
    }
    let long = |text: &str| text.chars().count() > LONGEST_OPTION;
    if let Some((name, value)) = options
        .iter()
        .find(|(name, value)| name.is_empty() || long(name) || long(value))
    {
        return Err(Error::invalid(
            "An option can't be that long.",
            format!(
                ".options(..) gives a name of {} characters and a value of {}: give each name 1 to {LONGEST_OPTION} characters, and each value up to {LONGEST_OPTION}",
                name.chars().count(),
                value.chars().count()
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_quantity_out_of_range() {
        assert!(check_quantity(1, "cart.add(&buyable, 1)").is_ok());
        assert!(check_quantity(MOST_UNITS, "cart.add(&buyable, 1)").is_ok());
        assert_eq!(
            check_quantity(0, "cart.add(&buyable, 0)")
                .unwrap_err()
                .message(),
            "A quantity must be at least 1."
        );
        assert_eq!(
            check_quantity(MOST_UNITS + 1, "cart.set_quantity(3, 1000000001)")
                .unwrap_err()
                .to_string(),
            "cart.set_quantity(3, 1000000001) makes a line of 1000000001: give 1,000,000,000 at most"
        );
    }

    #[test]
    fn refuses_too_many_or_too_long_options() {
        let options = |count: usize, value: &str| {
            (0..count)
                .map(|n| (format!("option {n}"), value.to_owned()))
                .collect::<BTreeMap<_, _>>()
        };
        assert!(check_options(&options(MOST_OPTIONS, "M")).is_ok());
        assert!(check_options(&options(1, &"x".repeat(LONGEST_OPTION))).is_ok());
        assert!(check_options(&options(MOST_OPTIONS + 1, "M")).is_err());
        assert!(check_options(&options(1, &"x".repeat(LONGEST_OPTION + 1))).is_err());
        assert!(check_options(&BTreeMap::from([(String::new(), "M".to_owned())])).is_err());
    }
}
