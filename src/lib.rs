#![doc = include_str!("../README.md")]

mod console;
mod error;
mod http;
mod integrations;
mod models;
mod service_provider;
mod testing;

#[cfg(test)]
extern crate self as laravel_cart;
#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;

pub use error::{CartError, Error};
pub use models::*;
pub use service_provider::{CartConfig, CartServiceProvider};
pub use testing::Item;

/// What most code needs: `use laravel_cart::prelude::*;`, with laravel-currency's `Money` and
/// `Currency`, beside the package's own.
pub mod prelude {
    pub use crate::{
        Buyable, Cart, CartConfig, CartError, CartLine, CartServiceProvider, Checkout, Error, Item,
        Lowered, Merge, PriceChange, Totals,
    };
    pub use laravel_currency::{Currency, Money};
}
