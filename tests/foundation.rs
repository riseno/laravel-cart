//! The tables and models on a migrated database: a cart's lines, its limits, and changes from
//! several servers at once.

mod common;

use common::{cluster, error, usd};
use laravel::db::Json;
use laravel::model::update;
use laravel_cart::prelude::*;

#[tokio::test]
async fn a_cart_reads_back_what_it_wrote() {
    let cluster = cluster(1).await;
    let shirt = Item::new("read-shirt", "Shirt", usd("19.00"))
        .tags(["summer"])
        .weight_grams(200);
    let mug = Item::new("read-mug", "Mug", usd("8.50"));
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(42).await.unwrap();
            assert_eq!((cart.id, cart.count()), (0, 0));
            assert_eq!(cart.subtotal().unwrap(), usd("0.00"));
            assert_eq!(
                Cart::query().count().await.unwrap(),
                0,
                "a look saves nothing"
            );

            let medium = cart.add(&shirt, 2).options([("size", "M")]).await.unwrap();
            let again = cart.add(&shirt, 1).options([("size", "M")]).await.unwrap();
            assert_eq!((again.id, again.quantity), (medium.id, 3), "one line");
            cart.add(&shirt, 1).options([("size", "L")]).await.unwrap();
            update!(Cart::query().filter(Cart::id.eq(cart.id)) { codes: Json(vec!["SUMMER10".to_owned()]) })
                .await
                .unwrap();
            let mug = cart.add(&mug, 1).await.unwrap();
            assert_eq!(cart.codes.0, ["SUMMER10"], "a change reads the row again");

            let mut cart = Cart::for_user(42).await.unwrap();
            assert_eq!(cart.user_id.as_deref(), Some("42"));
            assert_eq!(cart.currency, usd("0").currency);
            let line = cart.line(medium.id).unwrap();
            assert_eq!(
                (line.buyable_type.as_str(), line.buyable_id.as_str()),
                ("items", "read-shirt")
            );
            assert_eq!(
                (line.title.as_str(), line.sku.as_str()),
                ("Shirt", "read-shirt")
            );
            assert_eq!(line.options.0.get("size").map(String::as_str), Some("M"));
            assert_eq!(
                (line.tags.0.clone(), line.weight_grams),
                (vec!["summer".to_owned()], Some(200))
            );
            assert_eq!(line.total().unwrap(), usd("57.00"));
            assert_eq!((cart.lines.len(), cart.count()), (3, 5));
            assert_eq!(cart.subtotal().unwrap(), usd("84.50"));
            let ids: Vec<_> = cart.lines.iter().map(|line| line.id).collect();
            assert!(ids.is_sorted(), "oldest first");

            cart.set_quantity(medium.id, 5).await.unwrap();
            assert_eq!(cart.line(medium.id).unwrap().quantity, 5);
            cart.set_quantity(mug.id, 0).await.unwrap();
            assert!(cart.line(mug.id).is_none(), "0 removes it");
            cart.remove(medium.id).await.unwrap();
            assert_eq!(cart.count(), 1);
            cart.clear().await.unwrap();
            assert!(cart.is_empty());
            assert!(Cart::for_user(42).await.unwrap().is_empty());
        })
        .await;
}

#[tokio::test]
async fn adds_from_several_servers_at_once_are_neither_lost_nor_doubled() {
    let cluster = cluster(3).await;
    let shirt = Item::new("race-shirt", "Shirt", usd("19.00"));
    let added = cluster
        .race(12, move |_| {
            let shirt = shirt.clone();
            Box::pin(async move { Cart::for_user(7).await?.add(&shirt, 1).await })
        })
        .await;
    for result in &added {
        assert!(result.is_ok(), "{result:?}");
    }
    cluster
        .on(0, async || {
            assert_eq!(Cart::query().count().await.unwrap(), 1, "one cart");
            let cart = Cart::for_user(7).await.unwrap();
            assert_eq!(cart.lines.len(), 1);
            assert_eq!(cart.count(), 12);
        })
        .await;
}

#[tokio::test]
async fn a_checked_out_or_pruned_cart_refuses_changes() {
    let cluster = cluster(1).await;
    let shirt = Item::new("closed-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            let line = cart.add(&shirt, 1).await.unwrap();
            update!(Cart::query().filter(Cart::id.eq(cart.id)) { checked_out_at: laravel::now() })
                .await
                .unwrap();
            assert!(cart.add(&shirt, 1).await.unwrap_err().is_closed());
            assert!(cart.set_quantity(line.id, 2).await.unwrap_err().is_closed());
            assert!(cart.clear().await.unwrap_err().is_closed());
            let kept = CartLine::query()
                .filter(CartLine::id.eq(line.id))
                .first()
                .await
                .unwrap();
            assert_eq!(kept.map(|line| line.quantity), Some(1), "nothing changed");

            let mut pruned = Cart::for_user(2).await.unwrap();
            pruned.add(&shirt, 1).await.unwrap();
            Cart::query()
                .filter(Cart::id.eq(pruned.id))
                .delete()
                .await
                .unwrap();
            assert!(pruned.add(&shirt, 1).await.unwrap_err().is_closed());
        })
        .await;
}

#[tokio::test]
async fn a_line_id_reaches_only_its_own_cart() {
    let cluster = cluster(1).await;
    let shirt = Item::new("own-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            let theirs = Cart::for_user(1)
                .await
                .unwrap()
                .add(&shirt, 2)
                .await
                .unwrap();
            let mut mine = Cart::for_user(2).await.unwrap();
            mine.add(&shirt, 1).await.unwrap();

            let refused = mine.set_quantity(theirs.id, 9).await.unwrap_err();
            assert_eq!(error(&refused), Error::LineNotFound { line: theirs.id });
            assert!(
                mine.remove(theirs.id)
                    .await
                    .unwrap_err()
                    .is_line_not_found()
            );
            let mut fresh = Cart::for_user(3).await.unwrap();
            assert!(
                fresh
                    .remove(theirs.id)
                    .await
                    .unwrap_err()
                    .is_line_not_found()
            );
            assert_eq!(
                Cart::for_user(1).await.unwrap().count(),
                2,
                "theirs is as it was"
            );
        })
        .await;
}

#[tokio::test]
async fn a_cart_refuses_what_it_cant_keep() {
    let cluster = cluster(1).await;
    let shirt = Item::new("limit-shirt", "Shirt", usd("19.00"));
    let euros = Item::new("limit-euros", "Scarf", Money::of("5.00", "EUR").unwrap());
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            let invalid = |refused: laravel::Error| match error(&refused) {
                Error::Invalid { reason, .. } => reason,
                other => panic!("not Invalid: {other}"),
            };
            assert_eq!(
                invalid(cart.add(&shirt, 0).await.unwrap_err()),
                "A quantity must be at least 1."
            );
            let many = (0..21).map(|n| (n.to_string(), "x"));
            assert!(
                cart.add(&shirt, 1)
                    .options(many)
                    .await
                    .unwrap_err()
                    .is_invalid_input()
            );
            assert!(
                cart.add(&shirt, 1)
                    .options([("size", "x".repeat(256))])
                    .await
                    .unwrap_err()
                    .is_invalid_input()
            );
            assert!(Cart::for_user("").await.unwrap_err().is_invalid_input());
            assert!(
                Cart::for_user("x".repeat(65))
                    .await
                    .unwrap_err()
                    .is_invalid_input()
            );
            assert_eq!(
                Cart::query().count().await.unwrap(),
                0,
                "a refused add saves nothing"
            );

            let line = cart.add(&shirt, 1_000_000_000).await.unwrap();
            assert_eq!(
                invalid(cart.add(&shirt, 1).await.unwrap_err()),
                "A quantity can't be over 1,000,000,000."
            );
            assert!(
                cart.set_quantity(line.id, -1)
                    .await
                    .unwrap_err()
                    .is_invalid_input()
            );
            assert_eq!(cart.count(), 1_000_000_000);

            assert!(matches!(
                error(&cart.add(&euros, 1).await.unwrap_err()),
                Error::Money(_)
            ));
        })
        .await;
}

#[tokio::test]
async fn a_cart_holds_250_lines_at_most() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            let shirt = Item::new("full-shirt", "Shirt", usd("1.00"));
            for n in 0..250 {
                cart.add(&shirt, 1)
                    .options([("n", n.to_string())])
                    .await
                    .unwrap();
            }
            let refused = cart
                .add(&shirt, 1)
                .options([("n", "250")])
                .await
                .unwrap_err();
            assert!(refused.is_invalid_input());
            assert_eq!(
                cart.add(&shirt, 1)
                    .options([("n", "0")])
                    .await
                    .unwrap()
                    .quantity,
                2
            );
        })
        .await;
}

struct Ticket;

impl Buyable for Ticket {
    const KIND: &'static str = "tickets";

    fn buyable_id(&self) -> String {
        "1".to_owned()
    }

    async fn title(&self) -> laravel::Result<String> {
        Ok("Ticket".to_owned())
    }

    async fn price(&self, _currency: Currency) -> laravel::Result<Money> {
        Ok(usd("25.00"))
    }

    async fn find_buyable(_id: &str) -> laravel::Result<Option<Self>> {
        Ok(None)
    }
}

#[tokio::test]
async fn a_buyable_no_provider_registered_is_refused() {
    let cluster = cluster(1).await;
    cluster
        .on(0, async || {
            let refused = Cart::for_user(1)
                .await
                .unwrap()
                .add(&Ticket, 1)
                .await
                .unwrap_err();
            assert_eq!(
                error(&refused),
                Error::UnknownBuyable {
                    kind: "tickets".to_owned()
                }
            );
        })
        .await;
}
