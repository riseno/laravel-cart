//! A test's checks of a cart, each panicking with the cart's lines.

use laravel_currency::Money;

use crate::{Buyable, Cart};

impl Cart {
    /// Panics unless the cart has `quantity` units of `buyable`, over all its options' lines.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example(shirt: Item) -> laravel::Result<()> {
    /// let mut cart = Cart::for_user(42).await?;
    /// cart.add(&shirt, 2).await?;
    /// cart.assert_has(&shirt, 2).assert_count(2);
    /// # Ok(()) }
    /// ```
    ///
    /// # Panics
    ///
    /// When it has another quantity of `buyable`, or none.
    #[track_caller]
    pub fn assert_has<B: Buyable>(&self, buyable: &B, quantity: i64) -> &Self {
        let has = self.quantity_of(buyable);
        assert!(
            has == quantity,
            "The cart has {has} of {} {}, not {quantity}. {}",
            B::KIND,
            buyable.buyable_id(),
            self.described()
        );
        self
    }

    /// Panics if the cart has `buyable`, with any options.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example(shirt: Item) -> laravel::Result<()> {
    /// Cart::for_user(42).await?.assert_missing(&shirt);
    /// # Ok(()) }
    /// ```
    ///
    /// # Panics
    ///
    /// When it has `buyable`.
    #[track_caller]
    pub fn assert_missing<B: Buyable>(&self, buyable: &B) -> &Self {
        let has = self.quantity_of(buyable);
        assert!(
            has == 0,
            "The cart has {has} of {} {}, not none. {}",
            B::KIND,
            buyable.buyable_id(),
            self.described()
        );
        self
    }

    /// Panics unless the cart has `units` units over all its lines, as [`Cart::count`] counts.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// Cart::for_user(42).await?.assert_count(3);
    /// # Ok(()) }
    /// ```
    ///
    /// # Panics
    ///
    /// When it has another number of units.
    #[track_caller]
    pub fn assert_count(&self, units: i64) -> &Self {
        let count = self.count();
        assert!(
            count == units,
            "The cart has {count} units, not {units}. {}",
            self.described()
        );
        self
    }

    /// Panics unless the lines cost `subtotal`, as [`Cart::subtotal`] adds them.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// Cart::for_user(42).await?.assert_subtotal(Money::of("38.00", "USD").unwrap());
    /// # Ok(()) }
    /// ```
    ///
    /// # Panics
    ///
    /// When the subtotal is another, or can't be added up.
    #[track_caller]
    pub fn assert_subtotal(&self, subtotal: Money) -> &Self {
        let has = self.subtotal().map(|has| has.to_string());
        assert!(
            has.as_ref() == Ok(&subtotal.to_string()),
            "The cart's subtotal is {}, not {subtotal}. {}",
            has.unwrap_or_else(|error| error.to_string()),
            self.described()
        );
        self
    }

    /// Panics unless the cart has no lines.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// # async fn example() -> laravel::Result<()> {
    /// Cart::for_user(42).await?.assert_empty();
    /// # Ok(()) }
    /// ```
    ///
    /// # Panics
    ///
    /// When it has a line.
    #[track_caller]
    pub fn assert_empty(&self) -> &Self {
        assert!(
            self.is_empty(),
            "The cart isn't empty. {}",
            self.described()
        );
        self
    }

    /// The units of `buyable` over its lines.
    fn quantity_of<B: Buyable>(&self, buyable: &B) -> i64 {
        let id = buyable.buyable_id();
        self.lines
            .iter()
            .filter(|line| line.buyable_type == B::KIND && line.buyable_id == id)
            .map(|line| line.quantity)
            .sum()
    }

    /// The lines, for a failed assertion's message.
    fn described(&self) -> String {
        if self.is_empty() {
            return "It has no lines.".to_owned();
        }
        let lines: Vec<_> = self
            .lines
            .iter()
            .map(|line| {
                format!(
                    "{} {} x {} at {}",
                    line.buyable_type, line.buyable_id, line.quantity, line.unit_price
                )
            })
            .collect();
        format!("Its lines: {}.", lines.join(", "))
    }
}
