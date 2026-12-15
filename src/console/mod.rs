//! `cart:prune`, which deletes the carts kept past `CART_KEEP_DAYS`, scheduled hourly on every
//! server: it's safe on all of them at once.

use laravel::console::{Console, clap};
use laravel::container::Registrar;
use laravel::db;
use laravel::time::{Dates, ToSpan};

use crate::{Cart, CartConfig};

/// How many carts one query reads to delete.
const BATCH: u64 = 500;

/// Delete the carts nobody changed for `CART_KEEP_DAYS` days, and the checked-out ones that long
/// after checkout.
#[derive(clap::Parser)]
#[command(name = "cart:prune")]
pub(crate) struct Prune;

#[laravel::console::command]
impl Prune {
    async fn handle(self, console: &mut Console) -> laravel::Result<()> {
        #[cfg(feature = "organization")]
        let deleted = laravel_organization::without_organization_scope(prune()).await?;
        #[cfg(not(feature = "organization"))]
        let deleted = prune().await?;
        console.success(format!(
            "Deleted {deleted} cart{}.",
            if deleted == 1 { "" } else { "s" }
        ));
        Ok(())
    }
}

/// Deletes the old carts of every organization, oldest first, each where its `updated_at` is
/// still what was read, so two servers delete it once and a cart changed meanwhile is kept. Its
/// lines go with it, by the foreign key, and with `inventory` its holds are given back.
async fn prune() -> laravel::Result<u64> {
    let keep_days = laravel::config()
        .get::<CartConfig>()
        .map_or(30, |config| config.keep_days);
    let cutoff = laravel::now()
        .minus(i64::from(keep_days).days())
        .timestamp();
    let mut deleted = 0;
    loop {
        let old = Cart::query()
            .filter(
                (Cart::checked_out_at.is_null() & Cart::updated_at.lt(cutoff))
                    | Cart::checked_out_at.lt(cutoff),
            )
            .order_by(Cart::updated_at.asc())
            .limit(BATCH)
            .get()
            .await?;
        let before = deleted;
        for cart in &old {
            deleted += db::transaction(async move |_| {
                // Above 0, not 1: SQLite's count takes in the lines the delete cascades to.
                let gone = Cart::query()
                    .filter(
                        Cart::id.eq(cart.id)
                            & Cart::organization_id.eq(cart.organization_id)
                            & Cart::updated_at.eq(cart.updated_at),
                    )
                    .delete()
                    .await?
                    > 0;
                #[cfg(feature = "inventory")]
                if gone {
                    laravel_inventory::HoldsStock::release(cart).await?;
                }
                Ok(u64::from(gone))
            })
            .await?;
        }
        // A full batch that deletes none was deleted, or changed, by another server, which goes on.
        if (old.len() as u64) < BATCH || deleted == before {
            return Ok(deleted);
        }
    }
}

/// Registers the command and schedules it hourly.
pub(crate) fn register(app: &mut Registrar) {
    app.commands().add::<Prune>();
    app.schedule().command("cart:prune").hourly();
}
