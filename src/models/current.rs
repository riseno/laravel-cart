//! `Cart::current()`, and merging a guest's cart into their user's on login.

use std::sync::PoisonError;

use laravel::db::Json;
use laravel::model::update;
use serde::Serialize;

use super::cart::{MOST_LINES, default_currency, found};
use crate::http::{TOKEN, Visitor, guest_key};
use crate::integrations::{self, organization::current_organization};
use crate::{Buyables, Cart, CartLine, Error};

impl Cart {
    /// The visitor's open cart in the current organization, with its lines, or a new one that
    /// isn't saved until a line is added, so a look writes nothing: the logged-in user's, the
    /// user being the type given to [`CartServiceProvider::user`](crate::CartServiceProvider::user),
    /// else the guest's, found by a token kept in the session once their cart is saved. A new
    /// cart's currency is the visitor's, as laravel-currency's middleware chose it, else
    /// `CURRENCY_DEFAULT`.
    ///
    /// A user's first call after login whose session still has a guest's cart merges it into
    /// theirs: a line both have keeps the larger quantity and the newer price, a line in another
    /// currency is priced again (or dropped when its buyable is gone), the guest's newest lines
    /// are dropped past 250, and an empty user cart takes the guest's currency and codes. With
    /// `inventory`, the guest's holds are given back and the lines lowered to the stock left,
    /// newest first. A merge that fails is logged at `warn` and tried again on the next request.
    /// With `organization`, each shop's guest cart is merged on the user's first call there: the
    /// session keeps the guest's token until no shop has a cart of it. [`Cart::merged`] says what
    /// the merge changed, to tell the customer.
    ///
    /// ```no_run
    /// use laravel::http::Json;
    /// use laravel_cart::prelude::*;
    ///
    /// async fn show() -> laravel::Result<Json<Vec<CartLine>>> {
    ///     let cart = Cart::current().await?;
    ///     Ok(Json(cart.lines.to_vec()))
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// [`Error::NoCurrentCart`] outside a web request, as in a job or a command: use
    /// [`Cart::for_user`] there. `Auth`'s error when the user's guard can't be read, and
    /// [`Error::Config`] for a `CURRENCY_DEFAULT` that isn't a currency.
    pub async fn current() -> laravel::Result<Self> {
        let visitor = Visitor::current().await.ok_or(Error::NoCurrentCart)?;
        let currency = visitor.currency.map_or_else(default_currency, Ok)?;
        let Some(user_id) = visitor.user_id().await? else {
            return Self::open(guest_key(&visitor.guest_token()), None, currency).await;
        };
        // The guest's cart before the user's, so a merge another server just finished is in it.
        let token = visitor.session.get::<String>(TOKEN);
        let guest = match &token {
            Some(token) => {
                Self::query()
                    .filter(
                        Self::organization_id.eq(current_organization())
                            & Self::open_key.eq(guest_key(token)),
                    )
                    .first()
                    .await?
            }
            None => None,
        };
        let mut cart = Self::for_user(&user_id).await?;
        if cart.id == 0 {
            cart.currency = currency;
        }
        if let Some(guest) = guest {
            match cart.merge(guest.id).await {
                Ok(merge) => {
                    *visitor
                        .merged
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) =
                        merge.map(|merge| (cart.id, merge));
                }
                Err(error) => {
                    tracing::warn!(
                        cart = cart.id,
                        guest = guest.id,
                        %error,
                        "the guest's cart wasn't merged into their user's: it's kept, to merge on their next request"
                    );
                    return Ok(cart);
                }
            }
        }
        if let Some(token) = token
            && !open_anywhere(&token).await?
        {
            visitor.session.forget(TOKEN);
        }
        Ok(cart)
    }

    /// What merging a guest's cart into this one changed, for the request whose
    /// [`Cart::current`] merged it, else `None`: the lines lowered to the stock left and the
    /// lines dropped, so the app can tell the customer.
    ///
    /// ```no_run
    /// use laravel_cart::prelude::*;
    ///
    /// async fn show() -> laravel::Result<String> {
    ///     let cart = Cart::current().await?;
    ///     let dropped = cart.merged().await.map_or(0, |merge| merge.dropped.len());
    ///     Ok(format!("{} items; {dropped} from before you logged in didn't fit", cart.count()))
    /// }
    /// ```
    pub async fn merged(&self) -> Option<Merge> {
        let visitor = Visitor::current().await?;
        let merged = visitor
            .merged
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (cart, merge) = merged.as_ref()?;
        (*cart == self.id).then(|| merge.clone())
    }

    /// Moves guest cart `guest`'s lines into this cart and deletes it, in this cart's change, so
    /// two servers merging at once merge once: the second locks no guest row and merges nothing,
    /// `None`.
    async fn merge(&mut self, guest: i64) -> laravel::Result<Option<Merge>> {
        let organization_id = current_organization();
        self.change(move |cart_id| async move {
            let row = |id: i64| Cart::id.eq(id) & Cart::organization_id.eq(organization_id);
            let open = row(guest) & Cart::checked_out_at.is_null();
            let locked = update!(Cart::query().filter(open.clone()) {
                updated_at: laravel::now(),
            })
            .await?;
            if !found(locked, Cart::query().filter(open)).await? {
                return Ok(None);
            }
            let find = |id: i64| Cart::query().filter(row(id)).first();
            let (Some(guest), Some(mut mine)) = (find(guest).await?, find(cart_id).await?) else {
                return Err(Error::Closed.into());
            };
            let lines = |cart: i64| {
                CartLine::query()
                    .filter(
                        CartLine::cart_id.eq(cart) & CartLine::organization_id.eq(organization_id),
                    )
                    .order_by(CartLine::id.asc())
                    .get()
            };
            let (mine_lines, guest_lines) = (lines(cart_id).await?, lines(guest.id).await?);
            let currency = if mine_lines.is_empty() {
                update!(Cart::query().filter(row(cart_id)) {
                    currency: guest.currency,
                    codes: Json(guest.codes.0.clone()),
                })
                .await?;
                guest.currency
            } else {
                mine.currency
            };

            // Oldest first, so past the limit it's the guest's newest lines that are dropped.
            let mut room = MOST_LINES.saturating_sub(mine_lines.len() as u64);
            let mut merge = Merge::default();
            for mut line in guest_lines {
                if line.unit_price.currency != currency {
                    let found =
                        Buyables::find(&line.buyable_type, &line.buyable_id, currency).await?;
                    let Some(found) = found else {
                        tracing::info!(cart = cart_id, line = line.id, "the merge dropped a guest's line whose buyable is gone");
                        merge.dropped.push(line);
                        continue;
                    };
                    line.unit_price = found.price;
                    line.title = found.title;
                    line.sku = found.sku;
                    line.tags = Json(found.tags);
                    line.weight_grams = found.weight_grams;
                    line.updated_at = laravel::now().timestamp();
                }
                let same = mine_lines.iter().find(|mine| {
                    (&mine.buyable_type, &mine.buyable_id, &mine.options_key)
                        == (&line.buyable_type, &line.buyable_id, &line.options_key)
                });
                let (id, quantity, newer) = match same {
                    Some(mine) if mine.updated_at >= line.updated_at => {
                        (mine.id, mine.quantity.max(line.quantity), mine)
                    }
                    Some(mine) => (mine.id, mine.quantity.max(line.quantity), &line),
                    None if room == 0 => {
                        tracing::info!(cart = cart_id, line = line.id, "the merge dropped a guest's line past the cart's {MOST_LINES} lines");
                        merge.dropped.push(line);
                        continue;
                    }
                    None => {
                        room -= 1;
                        (line.id, line.quantity, &line)
                    }
                };
                newer.unit_price.times(quantity)?;
                update!(CartLine::query().filter(CartLine::id.eq(id) & CartLine::organization_id.eq(organization_id)) {
                    cart_id,
                    quantity,
                    unit_price: newer.unit_price,
                    title: &newer.title,
                    sku: &newer.sku,
                    tags: Json(newer.tags.0.clone()),
                    weight_grams: newer.weight_grams,
                })
                .await?;
            }

            merge.lowered = integrations::merged(&guest, &mut mine).await?;
            Cart::query().filter(row(guest.id)).delete().await?;
            Ok(Some(merge))
        })
        .await
    }
}

/// What merging a guest's cart into their user's on login changed: [`Cart::merged`].
#[derive(Clone, Debug, Default, Serialize)]
#[non_exhaustive]
pub struct Merge {
    /// With `inventory`, the lines lowered to the stock left, newest first: one lowered to 0 is
    /// taken out of the cart.
    pub lowered: Vec<Lowered>,
    /// The guest's lines not merged: past the cart's 250 lines, or in another currency with
    /// their buyable gone.
    pub dropped: Vec<CartLine>,
}

/// A line a merge lowered to the stock left: [`Merge::lowered`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct Lowered {
    /// The line's id.
    pub line: i64,
    /// The line's title.
    pub title: String,
    /// Its quantity before the merge lowered it.
    pub from: i64,
    /// Its quantity after: 0 when it was taken out.
    pub to: i64,
}

/// Whether guest token `token` has an open cart in any organization: the session keeps it until
/// none has, so each shop merges its own on the user's first request there.
async fn open_anywhere(token: &str) -> laravel::Result<bool> {
    let open = Cart::query()
        .filter(Cart::open_key.eq(guest_key(token)))
        .exists();
    #[cfg(feature = "organization")]
    return laravel_organization::without_organization_scope(open).await;
    #[cfg(not(feature = "organization"))]
    open.await
}
