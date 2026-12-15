//! The `web` middleware that tells [`Cart::current`] who the visitor is: a guest, by a token in
//! the session, or a user, through `Auth<U>`.

use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use laravel::auth::{Auth, Authenticatable};
use laravel::axum::extract::FromRequestParts;
use laravel::axum::http::request::Parts;
use laravel::context::Context;
use laravel::http::{Middleware, Next, Request, Response};
use laravel::session::Session;
use laravel_currency::{Currency, CurrencyConfig, VisitorCurrency};

use crate::integrations::organization::current_organization;
use crate::models::sha256_hex;
use crate::{Cart, Merge};

/// The session key of a guest's token. The cart keeps only the token's hash.
pub(crate) const TOKEN: &str = "laravel-cart.token";

/// The logged-in user's id, read when it's called, so a login earlier in the request counts.
type UserId = Arc<
    dyn Fn() -> Pin<Box<dyn Future<Output = laravel::Result<Option<String>>> + Send>> + Send + Sync,
>;

/// How the middleware reads the request's `Auth<U>`, for the `U` the provider was given.
pub(crate) type Logins =
    for<'a> fn(&'a mut Parts) -> Pin<Box<dyn Future<Output = laravel::Result<UserId>> + Send + 'a>>;

/// [`Logins`] for user type `U`: its id as text, `42` for the number 42.
pub(crate) fn login<U: Authenticatable>(
    parts: &mut Parts,
) -> Pin<Box<dyn Future<Output = laravel::Result<UserId>> + Send + '_>> {
    Box::pin(async move {
        let auth = Auth::<U>::from_request_parts(parts, &()).await?;
        let id: UserId = Arc::new(move || {
            let auth = auth.clone();
            Box::pin(async move {
                let Some(id) = auth.id().await? else {
                    return Ok(None);
                };
                Ok(Some(match serde_json::to_value(id)? {
                    serde_json::Value::String(id) => id,
                    id => id.to_string(),
                }))
            })
        });
        Ok(id)
    })
}

/// The request's visitor, as the middleware found them.
#[derive(Clone)]
pub(crate) struct Visitor {
    pub(crate) session: Session,
    /// laravel-currency's choice for the visitor, without its provider `None`.
    pub(crate) currency: Option<Currency>,
    /// Without `.user::<U>()` `None`: every visitor is a guest.
    login: Option<laravel::Result<UserId>>,
    /// The token made for a guest who had none, and the organization it was made in, kept in the
    /// session once a cart is saved with it.
    made: Arc<Mutex<Option<(String, i64)>>>,
    /// The request's merge of a guest's cart, and the cart it merged into: [`Cart::merged`].
    pub(crate) merged: Arc<Mutex<Option<(i64, Merge)>>>,
}

impl Visitor {
    /// The visitor of the current request, or `None` outside one or without the middleware.
    pub(crate) async fn current() -> Option<Self> {
        Context::current()?;
        slot().await.get().cloned()
    }

    /// The logged-in user's id, or `None` for a guest.
    pub(crate) async fn user_id(&self) -> laravel::Result<Option<String>> {
        match &self.login {
            None => Ok(None),
            Some(Ok(id)) => id().await,
            Some(Err(error)) => Err(error.clone()),
        }
    }

    /// The guest's token: the session's, or one made for this request, the same each call.
    pub(crate) fn guest_token(&self) -> String {
        if let Some(token) = self.session.get::<String>(TOKEN) {
            return token;
        }
        let mut made = self.made.lock().unwrap_or_else(PoisonError::into_inner);
        made.get_or_insert_with(|| (laravel::str::random(40), current_organization()))
            .0
            .clone()
    }
}

/// The request's slot for its visitor, the middleware's and the handler's alike.
async fn slot() -> Arc<OnceLock<Visitor>> {
    laravel::once(|| async { Arc::<OnceLock<Visitor>>::default() }).await
}

/// The open key of a guest's cart: a hash of the token, so the token is never stored.
pub(crate) fn guest_key(token: &str) -> String {
    format!("guest:{}", sha256_hex(token))
}

/// Finds the visitor for [`Cart::current`], and keeps a guest's new token in the session once a
/// cart is saved with it, so a look at an empty cart writes nothing.
pub(crate) struct Visitors {
    pub(crate) login: Option<Logins>,
}

impl Middleware for Visitors {
    async fn handle(&self, request: Request, next: Next) -> laravel::Result<Response> {
        let Some(session) = request.extension::<Session>().cloned() else {
            return Ok(next.run(request).await);
        };
        let currency = laravel::config()
            .get::<CurrencyConfig>()
            .is_some()
            .then(|| VisitorCurrency::of(&request));
        let (request, login) = match self.login {
            None => (request, None),
            Some(login) => {
                let (mut parts, body) = request.into_http().into_parts();
                let id = login(&mut parts).await;
                let request = laravel::axum::http::Request::from_parts(parts, body);
                (Request::from_http(request), Some(id))
            }
        };
        let visitor = Visitor {
            session,
            currency,
            login,
            made: Arc::default(),
            merged: Arc::default(),
        };
        let _ = slot().await.set(visitor.clone());

        let response = next.run(request).await;

        let made = visitor
            .made
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some((token, organization_id)) = made {
            let saved = Cart::query()
                .filter(
                    Cart::organization_id.eq(organization_id)
                        & Cart::open_key.eq(guest_key(&token)),
                )
                .count()
                .await?;
            if saved > 0 {
                visitor.session.put(TOKEN, token);
            }
        }
        Ok(response)
    }
}
