use std::fmt;

use laravel::auth::Authenticatable;
use laravel::config::{Config, Env, Section};
use laravel::container::{Container, Registrar};
use laravel::foundation::ServiceProvider;
use laravel::http::{IntoResponse, Json};

use crate::http::{Logins, Visitors, login};
use crate::models::{Buyables, Lookup, lookup};
use crate::{Buyable, Error};

laravel::db::migrations!(pub(crate) fn migrations = "database/migrations");

/// Registers carts: the `carts` and `cart_lines` migrations, the buyables reprice can find again,
/// the `web` middleware that finds [`Cart::current`](crate::Cart::current)'s visitor, and
/// `cart:prune`, scheduled hourly; and renders the package's refusals as JSON for a request that
/// expects it. Booting fails, with an error that names what to fix, for a setting out of range.
///
/// ```no_run
/// use laravel::Application;
/// use laravel_cart::prelude::*;
///
/// let app = Application::configure().with_providers(|providers| {
///     providers.add(CartServiceProvider::new());
/// });
/// # let _ = app;
/// ```
#[derive(Clone, Default)]
pub struct CartServiceProvider {
    buyables: Vec<(&'static str, Lookup)>,
    login: Option<Logins>,
}

impl CartServiceProvider {
    /// The provider, with [`Item`](crate::Item) and, with `inventory`, laravel-inventory's
    /// `Variant` as buyables already.
    ///
    /// ```
    /// let provider = laravel_cart::CartServiceProvider::new();
    /// ```
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buyables: Vec::new(),
            login: None,
        }
    }

    /// Registers a buyable of yours, so a cart can find it again by its
    /// [`KIND`](Buyable::KIND) and id to check its price. A cart refuses to add a buyable whose
    /// kind isn't registered.
    ///
    /// ```
    /// use laravel_cart::prelude::*;
    ///
    /// struct Product {
    ///     id: i64,
    ///     name: String,
    ///     price: Money,
    /// }
    ///
    /// impl Buyable for Product {
    ///     const KIND: &'static str = "products";
    ///
    ///     fn buyable_id(&self) -> String {
    ///         self.id.to_string()
    ///     }
    ///
    ///     async fn title(&self) -> laravel::Result<String> {
    ///         Ok(self.name.clone())
    ///     }
    ///
    ///     async fn price(&self, _currency: Currency) -> laravel::Result<Money> {
    ///         Ok(self.price)
    ///     }
    ///
    ///     async fn find_buyable(_id: &str) -> laravel::Result<Option<Self>> {
    ///         Ok(None) // find it in your catalogue
    ///     }
    /// }
    ///
    /// let provider = CartServiceProvider::new().buyable::<Product>();
    /// ```
    #[must_use]
    pub fn buyable<B: Buyable>(mut self) -> Self {
        self.buyables.push((B::KIND, lookup::<B>));
        self
    }

    /// The app's user type, the `U` of its `Auth<U>`, so [`Cart::current`](crate::Cart::current)
    /// finds a logged-in user's cart, and merges their guest cart into it on login. Without it,
    /// every visitor is a guest.
    ///
    /// ```
    /// use laravel::auth::{Authenticatable, RememberToken};
    /// use laravel::hash::PasswordHash;
    /// use laravel::model::model;
    /// use laravel_cart::prelude::*;
    ///
    /// #[model]
    /// #[derive(Authenticatable)]
    /// pub struct User {
    ///     pub id: i64,
    ///     pub email: String,
    ///     #[serde(skip)]
    ///     pub password: PasswordHash,
    ///     #[serde(skip)]
    ///     pub remember_token: Option<RememberToken>,
    /// }
    ///
    /// let provider = CartServiceProvider::new().user::<User>();
    /// ```
    #[must_use]
    pub fn user<U: Authenticatable>(mut self) -> Self {
        self.login = Some(login::<U>);
        self
    }
}

impl fmt::Debug for CartServiceProvider {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kinds: Vec<_> = self.buyables.iter().map(|(kind, _)| kind).collect();
        formatter
            .debug_struct("CartServiceProvider")
            .field("buyables", &kinds)
            .field("user", &self.login.is_some())
            .finish()
    }
}

impl ServiceProvider for CartServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        // A refusal tells a JSON client what it is and why, in plain words, and leaves the
        // developer's message, which names the calls to make, to the log.
        app.errors().render(|refusal: &Error, request, status| {
            if status.is_server_error() {
                return None;
            }
            // The message may echo a title or an option the customer chose: one line in the log.
            let message = refusal.to_string().replace(char::is_control, " ");
            tracing::debug!(error = refusal.code(), "{message}");
            request
                .expects_json()
                .then(|| (status, Json(refusal.body())).into_response())
        });
        app.instance(Buyables::new(self.buyables.iter().copied()));
        let login = self.login;
        app.middleware().web(|web| {
            web.append(Visitors { login });
        });
        crate::console::register(app);
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        app.config().section::<CartConfig>().check()?;
        Ok(())
    }
}

/// The package's settings, read from these variables, then changed in code if the app likes:
///
/// | Variable | Default | What it sets |
/// | --- | --- | --- |
/// | `CART_KEEP_DAYS` | `30` | How many days a cart nobody changes is kept, and a checked-out one after checkout: 1 to 365 |
///
/// Boot refuses a setting out of range. Hold times are laravel-inventory's
/// (`INVENTORY_HOLD_MINUTES`), not the cart's.
///
/// ```no_run
/// use laravel::Application;
/// use laravel_cart::prelude::*;
///
/// # fn example() {
/// Application::configure().with_config(|config, _env| {
///     config.section_mut::<CartConfig>().keep_days = 7;
/// });
/// # }
/// ```
#[derive(Clone, Debug, Section)]
#[non_exhaustive]
pub struct CartConfig {
    /// How many days a cart nobody changes is kept, and a checked-out one after checkout: 1 to
    /// 365.
    #[env("CART_KEEP_DAYS", default = 30)]
    pub keep_days: u32,
}

impl CartConfig {
    /// The settings' error, if one is out of range.
    fn check(&self) -> Result<(), Error> {
        if !(1..=365).contains(&self.keep_days) {
            return Err(Error::config(
                "CART_KEEP_DAYS",
                format!("is {}: give 1 to 365, such as 30", self.keep_days),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_a_keep_time_out_of_range() {
        let config = |keep_days| CartConfig { keep_days };
        assert!(config(30).check().is_ok());
        assert!(config(365).check().is_ok());
        assert_eq!(
            config(0).check().unwrap_err().to_string(),
            "CART_KEEP_DAYS is 0: give 1 to 365, such as 30"
        );
        assert!(config(366).check().is_err());
    }
}
