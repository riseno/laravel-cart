//! With `discount`: laravel-discount prices a cart as a basket of its lines, codes and user.

#![cfg(feature = "discount")]

mod common;

use common::{cluster_of, usd};
use laravel_cart::prelude::*;
use laravel_discount::{Basket, Discount, DiscountServiceProvider};

#[tokio::test]
async fn a_cart_is_priced_with_its_codes() {
    let cluster = cluster_of(1, |app| {
        app.with_providers(|providers| {
            providers.add(DiscountServiceProvider::new());
            providers.add(CartServiceProvider::new());
        })
    })
    .await;
    cluster
        .on(0, async || {
            Discount::code("SUMMER10").percent(10).await.unwrap();
            let shirt = Item::new("shop-shirt", "Shirt", usd("19.00")).tags(["summer"]);
            let mut cart = Cart::for_user(42).await.unwrap();
            cart.add(&shirt, 2).await.unwrap();
            cart.codes.0.push("summer10".into());

            let basket = Basket::from(&cart);
            let line = &basket.lines[0];
            assert_eq!(
                (line.id.as_str(), line.quantity, &line.unit, &line.tags),
                ("shop-shirt", 2, &usd("19.00"), &vec!["summer".to_owned()])
            );
            assert_eq!(
                (basket.customer.as_deref(), basket.codes),
                (Some("42"), vec!["summer10".to_owned()])
            );

            let pricing = cart.pricing().await.unwrap();
            assert_eq!(
                (pricing.subtotal, pricing.discount, pricing.total),
                (usd("38.00"), usd("3.80"), usd("34.20"))
            );
            assert!(pricing.rejected.is_empty());
        })
        .await;
}
