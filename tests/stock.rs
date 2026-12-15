//! With `inventory`: a cart holds the stock of its lines' variants, so two customers can't both
//! buy the last one.

#![cfg(feature = "inventory")]

mod common;

use common::{Cluster, cluster_of, usd};
use laravel_cart::prelude::*;
use laravel_inventory::testing::{assert_held, variant};
use laravel_inventory::{InventoryError, InventoryServiceProvider, Product};

/// `n` servers with both providers.
async fn shop(n: usize) -> Cluster {
    cluster_of(n, |app| {
        app.with_providers(|providers| {
            providers.add(InventoryServiceProvider::new());
            providers.add(CartServiceProvider::new());
        })
    })
    .await
}

#[tokio::test]
async fn a_cart_holds_each_variants_total_and_releases_what_leaves() {
    let cluster = shop(1).await;
    cluster
        .on(0, async || {
            let (shirt, mug) = (variant(10).await, variant(10).await);
            let mut cart = Cart::for_user(42).await.unwrap();
            let plain = cart.add(&shirt, 2).await.unwrap();
            assert_held(&shirt, 2).await;
            cart.add(&shirt, 1).await.unwrap();
            assert_held(&shirt, 3).await;
            let engraved = cart
                .add(&shirt, 4)
                .options([("engraving", "A")])
                .await
                .unwrap();
            assert_held(&shirt, 7).await;
            let mug_line = cart.add(&mug, 1).await.unwrap();

            cart.set_quantity(engraved.id, 0).await.unwrap();
            assert_held(&shirt, 3).await;
            cart.remove(plain.id).await.unwrap();
            assert_held(&shirt, 0).await;
            assert_held(&mug, 1).await;
            cart.set_quantity(mug_line.id, 0).await.unwrap();
            assert_held(&mug, 0).await;

            cart.add(&shirt, 1).await.unwrap();
            cart.add(&mug, 2).await.unwrap();
            cart.clear().await.unwrap();
            assert_held(&shirt, 0).await;
            assert_held(&mug, 0).await;
        })
        .await;
}

#[tokio::test]
async fn not_enough_stock_refuses_the_change_and_nothing_changes() {
    let cluster = shop(1).await;
    cluster
        .on(0, async || {
            let shirt = variant(3).await;
            let mut cart = Cart::for_user(42).await.unwrap();
            let line = cart.add(&shirt, 2).await.unwrap();

            let refused = cart.add(&shirt, 2).await.unwrap_err();
            assert!(refused.is_not_enough_stock(), "{refused}");
            let refused = cart
                .add(&shirt, 2)
                .options([("engraving", "A")])
                .await
                .unwrap_err();
            assert!(refused.is_not_enough_stock(), "{refused}");
            let refused = cart.set_quantity(line.id, 4).await.unwrap_err();
            assert!(refused.is_not_enough_stock(), "{refused}");

            let saved = Cart::for_user(42).await.unwrap();
            for cart in [&cart, &saved] {
                let quantities: Vec<_> = cart.lines.iter().map(|line| line.quantity).collect();
                assert_eq!(quantities, [2]);
            }
            assert_held(&shirt, 2).await;
        })
        .await;
}

#[tokio::test]
async fn two_servers_adding_the_last_one_at_once_sell_it_once() {
    let cluster = shop(2).await;
    let last = cluster.on(0, async || variant(1).await).await;
    let adds = cluster
        .race(2, |i| {
            let last = last.clone();
            Box::pin(async move { Cart::for_user(i as i64 + 1).await?.add(&last, 1).await })
        })
        .await;
    let refused: Vec<_> = adds.iter().filter_map(|add| add.as_ref().err()).collect();
    assert_eq!(refused.len(), 1, "one add wins: {adds:?}");
    assert!(refused[0].is_not_enough_stock(), "{}", refused[0]);
    cluster
        .on(1, async || {
            assert_held(&last, 1).await;
            let carts = Cart::query().count().await.unwrap();
            assert_eq!(carts, 1, "the refused add saves no cart");
        })
        .await;
}

#[tokio::test]
async fn a_variants_line_is_titled_with_its_products_title() {
    let cluster = shop(1).await;
    cluster
        .on(0, async || {
            let shirt = Product::make("T-shirt")
                .price(usd("19.00"))
                .option("Size", ["M"])
                .option("Colour", ["Red"])
                .stock(1)
                .active()
                .await
                .unwrap();
            let red = shirt.variant(["M", "Red"]).await.unwrap().unwrap();
            let mut cart = Cart::for_user(42).await.unwrap();
            assert_eq!(cart.add(&red, 1).await.unwrap().title, "T-shirt / M / Red");
            // A product with no options has one variant, titled as it is.
            let plain = variant(1).await;
            assert_eq!(cart.add(&plain, 1).await.unwrap().title, "Test product");
        })
        .await;
}

#[cfg(feature = "organization")]
#[tokio::test]
async fn another_shops_variant_isnt_found() {
    use common::organization;
    use laravel_organization::Organization;

    let cluster = shop(1).await;
    cluster
        .on(0, async || {
            organization(2, "Leith").make_current();
            let leiths = variant(5).await;
            organization(1, "Bow").make_current();
            let mut cart = Cart::for_user(42).await.unwrap();
            let refused = cart.add(&leiths, 1).await.unwrap_err();
            assert!(refused.is_line_unavailable(), "{refused}");
            assert!(Cart::for_user(42).await.unwrap().lines.is_empty());
            Organization::forget_current();
            assert_held(&leiths, 0).await;
        })
        .await;
}
