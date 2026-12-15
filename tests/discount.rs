//! With `discount`: laravel-discount prices a cart as a basket of its lines, codes and user.

#![cfg(feature = "discount")]

mod common;

use common::{Cluster, cluster_of, usd};
use laravel_cart::prelude::*;
use laravel_discount::{Basket, Discount, DiscountClass, DiscountError, DiscountServiceProvider};

/// `n` servers with both providers.
async fn shop(n: usize) -> Cluster {
    cluster_of(n, |app| {
        app.with_providers(|providers| {
            providers.add(DiscountServiceProvider::new());
            providers.add(CartServiceProvider::new());
        })
    })
    .await
}

/// A code that takes 1% off the order and stacks with the others.
async fn stacking(code: &str) {
    (Discount::code(code).percent(1))
        .combines_with(DiscountClass::Order)
        .await
        .unwrap();
}

/// Customer 42's cart, with a shirt in it.
async fn cart() -> Cart {
    let mut cart = Cart::for_user(42).await.unwrap();
    let shirt = Item::new("shop-shirt", "Shirt", usd("19.00"));
    cart.add(&shirt, 2).await.unwrap();
    cart
}

/// Customer 42's cart's codes, as saved.
async fn saved_codes() -> Vec<String> {
    Cart::for_user(42).await.unwrap().codes.0
}

#[tokio::test]
async fn a_cart_is_priced_with_its_codes() {
    let cluster = shop(1).await;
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

#[tokio::test]
async fn a_code_is_saved_once_in_any_case_and_removed_in_any_case() {
    let cluster = shop(1).await;
    cluster
        .on(0, async || {
            Discount::code("SUMMER10").percent(10).await.unwrap();
            let mut cart = cart().await;

            let pricing = cart.apply_code("summer10").await.unwrap();
            assert_eq!(pricing.discount, usd("3.80"));
            assert_eq!(cart.codes.0, ["SUMMER10"]);
            assert_eq!(saved_codes().await, ["SUMMER10"]);
            cart.apply_code(" Summer10 ").await.unwrap();
            assert_eq!(saved_codes().await, ["SUMMER10"]);

            cart.remove_code("WINTER").await.unwrap();
            assert_eq!(saved_codes().await, ["SUMMER10"]);
            cart.remove_code("Summer10").await.unwrap();
            assert!(cart.codes.0.is_empty());
            assert!(saved_codes().await.is_empty());
        })
        .await;
}

#[tokio::test]
async fn a_code_that_doesnt_exist_is_refused_and_nothing_is_saved() {
    let cluster = shop(1).await;
    cluster
        .on(0, async || {
            let mut look = Cart::for_user(42).await.unwrap();
            let refused = look.apply_code("NOPE").await.unwrap_err();
            assert!(refused.is_code_not_found(), "{refused}");
            look.remove_code("NOPE").await.unwrap();
            assert_eq!(Cart::query().count().await.unwrap(), 0, "no cart is made");

            let mut cart = cart().await;
            assert!(
                cart.apply_code("NOPE")
                    .await
                    .unwrap_err()
                    .is_code_not_found()
            );
            assert!(saved_codes().await.is_empty());
        })
        .await;
}

#[tokio::test]
async fn two_codes_entered_at_once_on_two_servers_are_both_kept() {
    let cluster = shop(2).await;
    cluster
        .on(0, async || {
            stacking("SUMMER").await;
            stacking("SHIRTS").await;
            cart().await;
        })
        .await;
    let applied = cluster
        .race(2, |i| {
            Box::pin(async move {
                let code = ["SUMMER", "SHIRTS"][i];
                Cart::for_user(42).await?.apply_code(code).await
            })
        })
        .await;
    assert!(applied.iter().all(Result::is_ok), "{applied:?}");
    let mut codes = cluster.on(1, saved_codes).await;
    codes.sort();
    assert_eq!(codes, ["SHIRTS", "SUMMER"]);
}

#[tokio::test]
async fn a_cart_has_ten_codes_at_most() {
    let cluster = shop(1).await;
    cluster
        .on(0, async || {
            let mut cart = cart().await;
            for n in 1..=11 {
                stacking(&format!("CODE{n}")).await;
            }
            for n in 1..=10 {
                cart.apply_code(&format!("CODE{n}")).await.unwrap();
            }
            let refused = cart.apply_code("CODE11").await.unwrap_err();
            // The cart's check, with laravel-discount's in scope too.
            assert!(refused.is_invalid_input(), "{refused}");
            cart.apply_code("code10").await.unwrap();
            assert_eq!(saved_codes().await.len(), 10);
        })
        .await;
}

#[tokio::test]
async fn a_code_takes_the_codes_it_displaces_off_the_cart() {
    let cluster = shop(1).await;
    cluster
        .on(0, async || {
            Discount::code("SUMMER10").percent(10).await.unwrap();
            Discount::code("TENOFF").percent(20).await.unwrap();
            let mut cart = cart().await;
            cart.apply_code("SUMMER10").await.unwrap();

            let pricing = cart.apply_code("TENOFF").await.unwrap();
            assert_eq!(pricing.displaced(), ["SUMMER10"]);
            assert_eq!(cart.codes.0, ["TENOFF"]);
            assert_eq!(saved_codes().await, ["TENOFF"]);
            assert!(cart.pricing().await.unwrap().rejected.is_empty());
        })
        .await;
}
