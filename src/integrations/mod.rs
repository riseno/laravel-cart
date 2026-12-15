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

use crate::{Cart, Lowered};

/// What the siblings do after a change to `cart`'s lines, in its transaction, with its lines
/// loaded: an error rolls the change back. With `inventory`, the cart holds its lines' stock;
/// with `shipping`, it finds the chosen option again in a quote of the new lines.
pub(crate) async fn lines_changed(cart: &mut Cart) -> laravel::Result<()> {
    #[cfg(feature = "inventory")]
    inventory::hold_lines(cart).await?;
    #[cfg(feature = "shipping")]
    cart.refind_shipping().await?;
    #[cfg(not(any(feature = "inventory", feature = "shipping")))]
    let _ = cart;
    Ok(())
}

/// What the siblings do when guest cart `guest` is merged into `cart`, in its transaction, its
/// lines moved: with `inventory`, the guest's holds are given back and `cart`'s lines lowered to
/// the stock left, which it returns.
pub(crate) async fn merged(guest: &Cart, cart: &mut Cart) -> laravel::Result<Vec<Lowered>> {
    #[cfg(feature = "inventory")]
    {
        inventory::release(guest).await?;
        inventory::fit_stock(cart).await
    }
    #[cfg(not(feature = "inventory"))]
    {
        let _ = (guest, cart);
        Ok(Vec::new())
    }
}

/// What the siblings do when `cart` is pruned, in its transaction: with `inventory`, its holds
/// are given back.
pub(crate) async fn pruned(cart: &Cart) -> laravel::Result<()> {
    #[cfg(feature = "inventory")]
    inventory::release(cart).await?;
    #[cfg(not(feature = "inventory"))]
    let _ = cart;
    Ok(())
}
