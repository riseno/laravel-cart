//! Totals, repricing and checkout: a cart closed in one transaction, with what it costs, for the
//! closure that makes the order.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{Cluster, cluster_of, error, usd};
use laravel_cart::prelude::*;

/// `n` servers with the package's provider, and with `discount`, laravel-discount's, as
/// checkout prices the cart with it.
async fn shop(n: usize) -> Cluster {
    cluster_of(n, |app| {
        app.with_providers(|providers| {
            #[cfg(feature = "discount")]
            providers.add(laravel_discount::DiscountServiceProvider::new());
            providers.add(CartServiceProvider::new());
        })
    })
    .await
}

#[tokio::test]
async fn a_carts_totals_are_its_subtotal_until_a_discount_or_shipping() {
    let cluster = shop(1).await;
    let shirt = Item::new("totals-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            cart.add(&shirt, 2).await.unwrap();
            let totals = cart.totals().await.unwrap();
            assert_eq!(
                (
                    totals.subtotal,
                    totals.discount,
                    totals.shipping,
                    totals.total
                ),
                (usd("38.00"), usd("0.00"), None, usd("38.00"))
            );
        })
        .await;
}

#[cfg(feature = "discount")]
#[tokio::test]
async fn with_discount_the_totals_take_off_the_codes() {
    let cluster = shop(1).await;
    let shirt = Item::new("discounted-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            laravel_discount::Discount::code("TOTALS10")
                .percent(10)
                .await
                .unwrap();
            let mut cart = Cart::for_user(1).await.unwrap();
            cart.add(&shirt, 2).await.unwrap();
            cart.codes.0.push("totals10".into());
            let totals = cart.totals().await.unwrap();
            assert_eq!(
                (totals.subtotal, totals.discount, totals.total),
                (usd("38.00"), usd("3.80"), usd("34.20"))
            );
        })
        .await;
}

#[tokio::test]
async fn reprice_saves_what_the_catalogue_says_now() {
    let cluster = shop(1).await;
    let shirt = Item::new("reprice-shirt", "Shirt", usd("19.00"))
        .tags(["summer"])
        .weight_grams(200);
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            let line = cart.add(&shirt, 2).await.unwrap();
            assert!(cart.reprice().await.unwrap().is_empty(), "nothing moved");

            // The catalogue's item, replaced.
            let _ = Item::new("reprice-shirt", "Blue shirt", usd("21.00"))
                .tags(["sale"])
                .weight_grams(250);
            let changes = cart.reprice().await.unwrap();
            assert_eq!(changes.len(), 1);
            let change = &changes[0];
            assert_eq!(
                (change.line, change.title.as_str(), change.was, change.now),
                (line.id, "Blue shirt", usd("19.00"), usd("21.00"))
            );
            let saved = Cart::for_user(1).await.unwrap();
            let saved = saved.line(line.id).unwrap();
            assert_eq!(
                (
                    saved.unit_price,
                    saved.title.as_str(),
                    &saved.tags.0,
                    saved.weight_grams
                ),
                (
                    usd("21.00"),
                    "Blue shirt",
                    &vec!["sale".to_owned()],
                    Some(250)
                )
            );
            assert_eq!(cart.line(line.id).unwrap().unit_price, usd("21.00"));
            assert!(cart.reprice().await.unwrap().is_empty(), "seen once");
        })
        .await;
}

#[tokio::test]
async fn reprice_refuses_a_buyable_gone_and_saves_nothing() {
    let cluster = shop(1).await;
    let shirt = Item::new("gone-shirt", "Shirt", usd("19.00"));
    let mug = Item::new("gone-mug", "Mug", usd("8.00"));
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            let shirt_line = cart.add(&shirt, 1).await.unwrap();
            let mug_line = cart.add(&mug, 1).await.unwrap();
            Item::set_price("gone-shirt", usd("21.00"));
            Item::remove("gone-mug");

            let refused = cart.reprice().await.unwrap_err();
            assert_eq!(
                error(&refused),
                Error::Unavailable {
                    line: mug_line.id,
                    title: "Mug".into()
                }
            );
            assert_eq!(error(&refused).message(), "Mug is no longer available.");
            let saved = Cart::for_user(1).await.unwrap();
            assert_eq!(saved.line(shirt_line.id).unwrap().unit_price, usd("19.00"));
            assert!(
                cart.checkout(async |_| Ok(()))
                    .await
                    .unwrap_err()
                    .is_line_unavailable()
            );
        })
        .await;
}

#[tokio::test]
async fn checkout_refuses_an_empty_cart() {
    let cluster = shop(1).await;
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            let refused = cart.checkout(async |_| -> laravel::Result<()> {
                panic!("an empty cart doesn't reach f")
            });
            assert!(refused.await.unwrap_err().is_empty());
        })
        .await;
}

#[tokio::test]
async fn checkout_refuses_changed_prices_then_goes_ahead_at_them() {
    let cluster = shop(1).await;
    let shirt = Item::new("changed-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            cart.add(&shirt, 2).await.unwrap();
            Item::set_price("changed-shirt", usd("21.00"));

            let refused = cart.checkout(async |_| -> laravel::Result<()> {
                panic!("changed prices don't reach f")
            });
            let Error::PricesChanged { changes } = error(&refused.await.unwrap_err()) else {
                panic!("not PricesChanged");
            };
            assert_eq!(
                (changes[0].was, changes[0].now),
                (usd("19.00"), usd("21.00"))
            );
            assert!(cart.checked_out_at.is_none(), "still open");

            let total = cart
                .checkout(async |checkout: Checkout| Ok(checkout.totals.total))
                .await
                .unwrap();
            assert_eq!(total, usd("42.00"));
        })
        .await;
}

#[tokio::test]
async fn checkout_closes_the_cart_and_the_next_is_a_new_one() {
    let cluster = shop(1).await;
    let shirt = Item::new("closing-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            cart.add(&shirt, 2).await.unwrap();
            let mut stale = Cart::for_user(1).await.unwrap();

            let checkout = cart
                .checkout(async |checkout: Checkout| Ok(checkout))
                .await
                .unwrap();
            assert_eq!(checkout.cart.id, cart.id);
            assert_eq!(checkout.cart.lines.len(), 1);
            assert!(checkout.cart.checked_out_at.is_some());
            assert_eq!(checkout.totals.total, usd("38.00"));
            assert!(cart.checked_out_at.is_some(), "the cart is the closed one");

            let saved = Cart::query()
                .filter(Cart::id.eq(cart.id))
                .first()
                .await
                .unwrap()
                .unwrap();
            assert!(saved.checked_out_at.is_some());
            assert!(cart.add(&shirt, 1).await.unwrap_err().is_closed());
            let refused = stale.checkout(async |_| -> laravel::Result<()> {
                panic!("a closed cart doesn't reach f")
            });
            assert!(refused.await.unwrap_err().is_closed());

            let next = Cart::for_user(1).await.unwrap();
            assert_ne!(next.id, cart.id);
            assert!(next.is_empty() && next.checked_out_at.is_none());
        })
        .await;
}

#[tokio::test]
async fn an_error_from_f_leaves_the_cart_open_as_it_was() {
    let cluster = shop(1).await;
    let shirt = Item::new("declined-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            let line = cart.add(&shirt, 2).await.unwrap();

            let declined = cart
                .checkout(async |_| -> laravel::Result<()> {
                    Err(laravel::Error::msg("the card was declined"))
                })
                .await
                .unwrap_err();
            assert_eq!(declined.to_string(), "the card was declined");
            assert!(cart.checked_out_at.is_none());

            let saved = Cart::for_user(1).await.unwrap();
            assert_eq!(saved.id, cart.id, "the same cart, open");
            assert_eq!(saved.line(line.id).unwrap().quantity, 2);
            assert!(saved.checked_out_at.is_none());
            cart.checkout(async |_| Ok(())).await.unwrap();
        })
        .await;
}

#[tokio::test]
async fn two_checkouts_at_once_on_two_servers_run_f_once() {
    let cluster = shop(2).await;
    let shirt = Item::new("racing-shirt", "Shirt", usd("19.00"));
    let mut carts = Vec::new();
    for server in 0..2 {
        let shirt = shirt.clone();
        carts.push(
            cluster
                .on(server, async move || {
                    let mut cart = Cart::for_user(1).await.unwrap();
                    if cart.is_empty() {
                        cart.add(&shirt, 1).await.unwrap();
                    }
                    cart
                })
                .await,
        );
    }
    assert_eq!(carts[0].id, carts[1].id, "one cart, open on both servers");

    let ran = Arc::new(AtomicUsize::new(0));
    let results = cluster
        .race(2, |server| {
            let (mut cart, ran) = (carts[server].clone(), ran.clone());
            Box::pin(async move {
                cart.checkout(async move |checkout: Checkout| {
                    ran.fetch_add(1, Ordering::SeqCst);
                    Ok(checkout.cart.id)
                })
                .await
            })
        })
        .await;

    assert_eq!(ran.load(Ordering::SeqCst), 1, "f ran once");
    let (won, lost): (Vec<_>, Vec<_>) = results.into_iter().partition(Result::is_ok);
    assert_eq!(won.len(), 1);
    assert!(lost[0].as_ref().unwrap_err().is_closed(), "{lost:?}");
}

#[tokio::test]
async fn a_checkout_that_writes_what_is_there_finds_its_cart() {
    // MySQL counts an update that writes what's there as no row: on a stopped clock checkout
    // locks the cart with the `updated_at` its last change gave it.
    let cluster = shop(1).await;
    cluster.apps[0].freeze_time();
    let count = cluster
        .on(0, async || {
            let mug = Item::new("still-mug", "Mug", usd("12.00"));
            let mut cart = Cart::for_user(1).await.unwrap();
            cart.add(&mug, 2).await.unwrap();
            cart.checkout(async |checkout: Checkout| Ok(checkout.cart.count()))
                .await
                .unwrap()
        })
        .await;
    assert_eq!(count, 2);
}

#[cfg(feature = "discount")]
#[tokio::test]
async fn checkout_takes_off_a_code_that_doesnt_apply_and_refuses_with_its_error() {
    let cluster = shop(1).await;
    use laravel::model::update;

    let shirt = Item::new("coded-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            cart.add(&shirt, 1).await.unwrap();
            update!(Cart::query().filter(Cart::id.eq(cart.id)) {
                codes: laravel::db::Json(vec!["NOPE".to_owned()]),
            })
            .await
            .unwrap();
            let mut cart = Cart::for_user(1).await.unwrap();

            let refused = cart.checkout(async |_| -> laravel::Result<()> {
                panic!("a code that doesn't apply doesn't reach f")
            });
            let refused = refused.await.unwrap_err();
            assert!(
                matches!(
                    refused.downcast_ref::<laravel_discount::Error>(),
                    Some(laravel_discount::Error::CodeNotFound { code }) if code == "NOPE"
                ),
                "{refused}"
            );
            assert!(cart.codes.0.is_empty(), "it's taken off");
            assert!(
                Cart::for_user(1).await.unwrap().codes.0.is_empty(),
                "and saved"
            );
            cart.checkout(async |_| Ok(())).await.unwrap();
        })
        .await;
}
