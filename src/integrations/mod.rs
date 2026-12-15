//! What the package takes from sibling packages: laravel-organization's current organization;
//! with `inventory`, laravel-inventory's variants as buyables; with `discount`, laravel-discount's
//! pricing; and with `shipping`, laravel-shipping-calculator's quotes.

#[cfg(feature = "discount")]
mod discount;
#[cfg(feature = "inventory")]
mod inventory;
pub(crate) mod organization;
#[cfg(feature = "shipping")]
mod shipping;

use crate::Cart;

/// What the siblings do after a change to `cart`'s lines, in its transaction, with its lines
/// loaded: an error rolls the change back. With `inventory`, the cart holds its lines' stock.
pub(crate) async fn lines_changed(cart: &Cart) -> laravel::Result<()> {
    #[cfg(feature = "inventory")]
    inventory::hold_lines(cart).await?;
    #[cfg(not(feature = "inventory"))]
    let _ = cart;
    Ok(())
}
