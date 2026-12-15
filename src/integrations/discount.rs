//! The `discount` feature: laravel-discount prices a cart, with the codes it has.

use laravel_discount::{Basket, Discount, Line, Pricing};

use crate::Cart;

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
    /// laravel-discount's, such as `Invalid` for a line it can't price, and the database's.
    pub async fn pricing(&self) -> laravel::Result<Pricing> {
        Discount::price(self).await
    }
}
