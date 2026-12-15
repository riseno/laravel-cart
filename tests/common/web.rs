//! A shop's requests, for the tests that log in: a `User` for the session guard, the routes that
//! show the visitor's cart and add to it, and what their replies and sessions say.

use laravel::auth::{Authenticatable, RememberToken};
use laravel::hash::PasswordHash;
use laravel::model::model;
use laravel::routing::Params;
use laravel::testing::TestResponse;
use laravel_cart::prelude::*;

/// Where the session keeps a guest's token.
pub const TOKEN: &str = "laravel-cart.token";

#[model]
#[derive(Authenticatable)]
pub struct User {
    pub id: i64,
    pub email: String,
    #[serde(skip)]
    pub password: PasswordHash,
    #[serde(skip)]
    pub remember_token: Option<RememberToken>,
}

#[cfg(feature = "organization")]
impl laravel_organization::HasOrganizations for User {}

pub fn user(id: i64) -> User {
    User {
        id,
        email: format!("{id}@example.com"),
        password: "x".into(),
        remember_token: None,
        __connection: Default::default(),
    }
}

/// The cart as `{id} {units} {currency}`.
pub fn reply(cart: &Cart) -> String {
    format!("{} {} {}", cart.id, cart.count(), cart.currency)
}

/// `GET /cart`.
pub async fn show() -> laravel::Result<String> {
    Ok(reply(&Cart::current().await?))
}

/// `POST /cart/{item}/{quantity}`.
pub async fn add(Params((item, quantity)): Params<(String, i64)>) -> laravel::Result<String> {
    let item = Item::find_buyable(&item).await?.expect("the test's item");
    let mut cart = Cart::current().await?;
    cart.add(&item, quantity).await?;
    Ok(reply(&cart))
}

/// The id of the cart a reply names.
pub fn cart_of(reply: &str) -> i64 {
    reply.split(' ').next().unwrap().parse().unwrap()
}

/// The token a guest's response kept in their session.
pub fn token_of(response: &TestResponse) -> String {
    response
        .session(TOKEN)
        .and_then(|token| token.as_str())
        .expect("a token")
        .to_owned()
}

/// The number `cart:prune` printed.
pub fn deleted(output: &str) -> u64 {
    let mut words = output
        .split_whitespace()
        .skip_while(|word| *word != "Deleted");
    words
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{output}"))
}
