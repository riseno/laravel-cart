use laravel::errors::Status;
use serde::Serialize;
use serde_json::{Value, json};

use crate::PriceChange;

/// Why a cart couldn't be found, changed or checked out. Its `Display` is for the developer, and
/// says what to do next in code; [`message`](Self::message) is for the customer, in plain words;
/// [`code`](Self::code) names it for a client.
///
/// The package's async calls return a `laravel::Error` that carries it. Returned from a handler
/// with `?`, a line that isn't in the cart answers `404`, a closed cart or a changed price `409`,
/// an empty cart, a shipping address or option to give or a quantity that's wrong `422`, and a setting
/// that's wrong `500`. A request that expects JSON, refused with a 4xx, gets
/// `{"message": .., "error": .., ..}`: the plain message, the code, and the error's fields, even
/// with `APP_DEBUG` off; the developer's message is logged at `debug`. [`CartError`] checks which
/// it is, and [`Error::from_laravel`] gets it back to match on its fields:
///
/// ```no_run
/// use laravel_cart::prelude::*;
///
/// # async fn example(mut cart: Cart, line: i64) -> laravel::Result<()> {
/// match cart.remove(line).await {
///     Ok(()) => { /* show the cart */ }
///     Err(error) if error.is_line_not_found() => { /* it's gone already */ }
///     Err(error) => return Err(error),
/// }
/// # Ok(()) }
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Status, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Error {
    /// `Cart::current()` was called with no visitor: outside a web request, or without the
    /// cart's middleware.
    #[error(
        "Cart::current() has no visitor outside a web request: call Cart::for_user(id) in a job or a command"
    )]
    #[status(500)]
    NoCurrentCart,

    /// The cart has no line `line`: it was removed, or it's another cart's.
    #[error(
        "Line {line} isn't in the cart: it was removed, or it's another cart's; read the line ids from cart.lines"
    )]
    #[status(404)]
    LineNotFound { line: i64 },

    /// The cart was checked out or pruned, so it can't change.
    #[error(
        "The cart was checked out or pruned, so it can't change: get the visitor's cart again with Cart::current()"
    )]
    #[status(409)]
    Closed,

    /// The cart has no lines to check out.
    #[error("The cart has no lines to check out: add one with cart.add(&buyable, quantity)")]
    #[status(422)]
    Empty,

    /// The catalogue's prices of some lines aren't the ones they were added at. The new prices
    /// are saved, so checking out again goes ahead at them.
    #[error(
        "{} line prices changed since they were added, and the new ones are saved: show the customer cart.lines and check out again",
        .changes.len()
    )]
    #[status(409)]
    PricesChanged { changes: Vec<PriceChange> },

    /// The buyable of line `line`, titled `title`, isn't in the catalogue any more.
    #[error("{title} is no longer in the catalogue: remove its line with cart.remove({line})")]
    #[status(409)]
    Unavailable { line: i64, title: String },

    /// A line has a weight, so it ships, and the cart has no shipping address.
    #[error(
        "A line of the cart has a weight, so it ships, but the cart has no address: call cart.ship_to(Address::new(..)) first"
    )]
    #[status(422)]
    AddressMissing,

    /// The cart has a shipping address but no option chosen, or the one chosen was cleared by a
    /// new address.
    #[error(
        "The cart has a shipping address but no shipping option: choose one with cart.choose_shipping(id) from cart.shipping_options()"
    )]
    #[status(422)]
    ShippingNotChosen,

    /// A line's buyable is of a kind no provider registered, so its price can't be checked.
    #[error(
        "No buyable kind `{kind}` is registered: register it with CartServiceProvider::new().buyable::<YourType>()"
    )]
    #[status(500)]
    UnknownBuyable { kind: String },

    /// An argument isn't one the call can take. `reason` says what to fix in a customer's words,
    /// such as "A quantity can't be over 1,000,000,000.", and is the `message` a JSON client
    /// gets; `message` says it for the developer, naming the call.
    ///
    /// ```
    /// use laravel_cart::Error;
    ///
    /// let error = Error::Invalid {
    ///     reason: "A quantity must be at least 1.".into(),
    ///     message: "cart.add(&buyable, 0) adds nothing: give 1 or more, or cart.remove(line)".into(),
    /// };
    /// assert_eq!(error.message(), "A quantity must be at least 1.");
    /// ```
    #[error("{message}")]
    #[status(422)]
    Invalid {
        #[serde(skip)]
        reason: String,
        message: String,
    },

    /// A setting isn't one the package can work with, as `message` says.
    #[error("{setting} {message}")]
    #[status(500)]
    Config { setting: String, message: String },

    /// Money was refused by laravel-currency, as its message says: a price in another currency
    /// than the cart's, or a total too large.
    #[error(transparent)]
    #[status(422)]
    #[serde(skip)]
    Money(#[from] laravel_currency::Error),
}

impl Error {
    /// The error of a setting that's wrong, as `message` says.
    pub(crate) fn config(setting: &str, message: impl Into<String>) -> Self {
        Self::Config {
            setting: setting.to_owned(),
            message: message.into(),
        }
    }

    /// The error of an argument that's wrong: `reason` for the customer, `message` for the
    /// developer.
    pub(crate) fn invalid(reason: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Invalid {
            reason: reason.into(),
            message: message.into(),
        }
    }

    /// What to tell the customer, in plain words, unlike the developer's `Display`. It's the
    /// `message` a JSON client gets.
    ///
    /// ```
    /// use laravel_cart::Error;
    ///
    /// let gone = Error::LineNotFound { line: 7 };
    /// assert_eq!(gone.message(), "That item isn't in your cart any more.");
    /// assert!(gone.to_string().contains("cart.lines"));
    /// ```
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::NoCurrentCart => "Your cart can't be found right now.".to_owned(),
            Self::LineNotFound { .. } => "That item isn't in your cart any more.".to_owned(),
            Self::Closed => {
                "This cart has already been checked out or has expired. Please refresh the page."
                    .to_owned()
            }
            Self::Empty => "Your cart is empty.".to_owned(),
            Self::PricesChanged { .. } => {
                "Some prices in your cart have changed. Please check them and try again.".to_owned()
            }
            Self::Unavailable { title, .. } => format!("{title} is no longer available."),
            Self::AddressMissing => "Add a shipping address.".to_owned(),
            Self::ShippingNotChosen => "Choose how to ship your order.".to_owned(),
            Self::UnknownBuyable { .. } => "Your cart can't be checked right now.".to_owned(),
            Self::Config { .. } => "The cart isn't set up yet.".to_owned(),
            Self::Invalid { reason, .. } => reason.clone(),
            Self::Money(error) => error.to_string(),
        }
    }

    /// The body a JSON client gets: the plain [`message`](Self::message), the
    /// [`code`](Self::code) as `error`, and the error's fields but a `message` of its own, which
    /// the plain message says.
    pub(crate) fn body(&self) -> Value {
        let mut body = json!({ "message": self.message(), "error": self.code() });
        if let Ok(Value::Object(tagged)) = serde_json::to_value(self)
            && let Some((_, Value::Object(fields))) = tagged.into_iter().next()
        {
            for (field, value) in fields {
                if field != "message" {
                    body[field] = value;
                }
            }
        }
        body
    }

    /// The package's error inside a `laravel::Error`, as the async calls return it.
    ///
    /// ```
    /// use laravel_cart::Error;
    ///
    /// let error: laravel::Error = Error::LineNotFound { line: 7 }.into();
    ///
    /// assert!(matches!(Error::from_laravel(&error), Some(Error::LineNotFound { line: 7 })));
    /// ```
    #[must_use]
    pub fn from_laravel(error: &laravel::Error) -> Option<&Self> {
        error.downcast_ref::<Self>()
    }
}

/// The checks of [`CartError`], one per variant, each with its doc comment and example.
macro_rules! checks {
    ($($method:ident => $variant:ident,)*) => {
        /// Checks on a `laravel::Error` for each error, so the common case needs no `match`:
        /// `error.is_closed()`. It's in the prelude. [`Error::from_laravel`] gets the error back,
        /// to match on its fields. No check shares a name with a sibling package's, so
        /// laravel-discount's, laravel-inventory's and laravel-shipping-calculator's checks can be
        /// in scope with it: the cart's are `is_line_unavailable`, `is_invalid_input`,
        /// `is_misconfigured` and `is_money_refused`, where theirs are `is_unavailable`,
        /// `is_invalid`, `is_config` and `is_money`.
        ///
        /// ```no_run
        /// use laravel_cart::prelude::*;
        ///
        /// # async fn example(mut cart: Cart, line: i64) -> laravel::Result<()> {
        /// match cart.set_quantity(line, 3).await {
        ///     Err(error) if error.is_closed() => { /* get the visitor's cart again */ }
        ///     result => { result?; }
        /// }
        /// # Ok(()) }
        /// ```
        pub trait CartError {
            $(
                #[doc = concat!("Whether this is [`Error::", stringify!($variant), "`].")]
                ///
                /// ```
                /// use laravel_cart::prelude::*;
                ///
                #[doc = concat!("fn refused(error: &laravel::Error) -> bool {\n    error.", stringify!($method), "()\n}")]
                /// ```
                fn $method(&self) -> bool;
            )*
        }

        impl Error {
            /// The error's name for a client, as JSON's `error` gives it: its check's name
            /// without `is_`, such as `line_not_found` for
            /// [`is_line_not_found`](CartError::is_line_not_found).
            ///
            /// ```
            /// use laravel_cart::Error;
            ///
            /// assert_eq!(Error::LineNotFound { line: 7 }.code(), "line_not_found");
            /// ```
            #[must_use]
            pub fn code(&self) -> &'static str {
                match self {
                    $(Self::$variant { .. } => &stringify!($method)[3..],)*
                }
            }
        }

        impl CartError for laravel::Error {
            $(
                fn $method(&self) -> bool {
                    matches!(self.downcast_ref(), Some(Error::$variant { .. }))
                }
            )*
        }
    };
}

checks! {
    is_no_current_cart => NoCurrentCart,
    is_line_not_found => LineNotFound,
    is_closed => Closed,
    is_empty => Empty,
    is_prices_changed => PricesChanged,
    is_line_unavailable => Unavailable,
    is_address_missing => AddressMissing,
    is_shipping_not_chosen => ShippingNotChosen,
    is_unknown_buyable => UnknownBuyable,
    is_invalid_input => Invalid,
    is_misconfigured => Config,
    is_money_refused => Money,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::usd;

    #[test]
    fn gives_json_clients_a_code_a_plain_message_and_the_fields() {
        let changed = Error::PricesChanged {
            changes: vec![PriceChange {
                line: 3,
                title: "Shirt".into(),
                was: usd("19.00"),
                now: usd("21.00"),
            }],
        };
        assert_eq!(
            changed.body(),
            json!({
                "message": "Some prices in your cart have changed. Please check them and try again.",
                "error": "prices_changed",
                "changes": [{
                    "line": 3,
                    "title": "Shirt",
                    "was": { "amount": 1900, "currency": "USD" },
                    "now": { "amount": 2100, "currency": "USD" },
                }],
            })
        );
        assert!(changed.to_string().starts_with("1 line prices changed"));

        assert_eq!(
            Error::Closed.body(),
            json!({
                "message": "This cart has already been checked out or has expired. Please refresh the page.",
                "error": "closed",
            })
        );
        assert_eq!(
            Error::Unavailable {
                line: 3,
                title: "Shirt".into()
            }
            .body(),
            json!({ "message": "Shirt is no longer available.", "error": "line_unavailable", "line": 3, "title": "Shirt" })
        );
        assert_eq!(
            Error::ShippingNotChosen.body(),
            json!({ "message": "Choose how to ship your order.", "error": "shipping_not_chosen" })
        );
        assert_eq!(
            Error::invalid(
                "A quantity must be at least 1.",
                "cart.add(&buyable, 0) adds nothing: give 1 or more"
            )
            .body(),
            json!({ "message": "A quantity must be at least 1.", "error": "invalid_input" }),
            "the customer is told why, and the developer's message stays in the log"
        );
        assert_eq!(
            Error::UnknownBuyable {
                kind: "products".into()
            }
            .message(),
            "Your cart can't be checked right now."
        );
        assert!(Error::NoCurrentCart.to_string().contains("Cart::for_user"));

        let money = Error::Money(laravel_currency::Error::Overflow).body();
        assert_eq!(money["error"], "money_refused");
        assert!(money["message"].as_str().unwrap().contains("too large"));
    }
}
