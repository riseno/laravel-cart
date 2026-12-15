//! Three servers on one database at once: adds to one cart, guests logging in, checkouts of each
//! cart from every server and two prunes, each of which happens once.

mod common;

use common::web::{TOKEN, User, add, cart_of, deleted, show, token_of, user};
use common::{Cluster, cluster_of, usd};
use laravel::testing::prelude::*;
use laravel::time::ToSpan;
use laravel_cart::prelude::*;
use serde_json::json;

/// `n` servers with sessions, users and the cart, and the routes that show it and add to it.
async fn shop(n: usize) -> Cluster {
    cluster_of(n, |app| {
        app.with_auth(|auth, _| {
            auth.session::<laravel::model::Users<User>>();
        })
        .with_providers(|providers| {
            #[cfg(feature = "inventory")]
            providers.add(laravel_inventory::InventoryServiceProvider::new());
            #[cfg(feature = "discount")]
            providers.add(laravel_discount::DiscountServiceProvider::new());
            providers.add(CartServiceProvider::new().user::<User>());
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/cart", show);
                route.post("/cart/{item}/{quantity}", add);
            });
        })
    })
    .await
}

#[tokio::test]
async fn adds_logins_checkouts_and_prunes_at_once_on_three_servers_each_happen_once() {
    let shop = shop(3).await;
    let sock = Item::new("busy-sock", "Sock", usd("4.00"));
    let hat = Item::new("busy-hat", "Hat", usd("9.00"));
    shop.on(0, async || {
        for user in 0..8 {
            let mut cart = Cart::for_user(format!("old-{user}")).await.unwrap();
            cart.add(&sock, 1).await.unwrap();
        }
    })
    .await;
    for app in &shop.apps {
        app.travel(31.days());
    }

    // Six guests with two socks, each logging in as a user with a hat, from two servers.
    let mut logins = Vec::new();
    for guest in 0..6 {
        let app = &shop.apps[guest % 3];
        let mine = app
            .post("/cart/busy-hat/1")
            .acting_as(&user(100 + guest as i64))
            .await;
        let token = token_of(&app.post("/cart/busy-sock/2").await);
        let merged = format!("{} 3 USD", cart_of(&mine.text()));
        for server in [guest, guest + 1] {
            let (app, token, merged) =
                (shop.apps[server % 3].clone(), token.clone(), merged.clone());
            logins.push(tokio::spawn(async move {
                let login = app.get("/cart").with_session(json!({ TOKEN: token }));
                (
                    login.acting_as(&user(100 + guest as i64)).await.text(),
                    merged,
                )
            }));
        }
    }
    // Six carts, each checked out from all three servers: request i checks out cart i / 3.
    for user in 0..6 {
        shop.on(0, async || {
            let mut cart = Cart::for_user(200 + user).await.unwrap();
            cart.add(&sock, 1).await.unwrap();
        })
        .await;
    }
    let mut carts = Vec::new();
    for i in 0..18 {
        carts.push(
            shop.on(i, async || Cart::for_user(200 + i / 3).await.unwrap())
                .await,
        );
    }
    let prunes: Vec<_> = (0..2)
        .map(|i| {
            let app = shop.apps[i].clone();
            tokio::spawn(async move { deleted(app.command("cart:prune").await.error_output()) })
        })
        .collect();

    let (checkouts, adds) = tokio::join!(
        shop.race(18, |i| {
            let mut cart = carts[i].clone();
            Box::pin(async move {
                cart.checkout(async |checkout: Checkout| Ok(checkout.cart.id))
                    .await
            })
        }),
        shop.race(24, |_| {
            let sock = sock.clone();
            Box::pin(async move { Cart::for_user("busy").await?.add(&sock, 1).await })
        }),
    );

    let mut pruned = 0;
    for prune in prunes {
        pruned += prune.await.unwrap();
    }
    assert_eq!(pruned, 8, "each old cart deleted once, and no new one");
    for login in logins {
        let (reply, merged) = login.await.unwrap();
        assert_eq!(reply, merged, "each login sees its guest's cart merged");
    }
    for (i, tries) in checkouts.chunks(3).enumerate() {
        let (won, lost): (Vec<_>, Vec<_>) = tries.iter().partition(|result| result.is_ok());
        assert_eq!(won.len(), 1, "cart {i} checked out once: {tries:?}");
        assert!(
            lost.iter()
                .all(|lost| lost.as_ref().unwrap_err().is_closed()),
            "{lost:?}"
        );
    }
    assert!(adds.iter().all(Result::is_ok), "{adds:?}");
    shop.on(0, async || {
        Cart::for_user("busy").await.unwrap().assert_has(&sock, 24);
        for user in 100..106 {
            let cart = Cart::for_user(user).await.unwrap();
            cart.assert_has(&hat, 1).assert_has(&sock, 2);
        }
        let open = Cart::query().filter(Cart::checked_out_at.is_null());
        assert_eq!(
            open.count().await.unwrap(),
            7,
            "the guests' carts are merged away"
        );
        assert_eq!(Cart::query().count().await.unwrap(), 13);
    })
    .await;
}
