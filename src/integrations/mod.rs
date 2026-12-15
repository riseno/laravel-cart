//! What the package takes from sibling packages: laravel-organization's current organization;
//! with `inventory`, laravel-inventory's variants as buyables; and with `discount`,
//! laravel-discount's pricing.

#[cfg(feature = "discount")]
mod discount;
#[cfg(feature = "inventory")]
mod inventory;
pub(crate) mod organization;

use crate::Cart;

/// What the siblings do after a change to `cart`'s lines, in its transaction, with its lines
/// loaded: an error rolls the change back.
// ponytail: nothing yet; step 3 holds the lines' stock here.
#[allow(clippy::unused_async, reason = "step 3 awaits the holds here")]
pub(crate) async fn lines_changed(_cart: &Cart) -> laravel::Result<()> {
    Ok(())
}
