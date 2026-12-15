//! The attacks of the 0.1.0 security review, each as a hostile visitor or a race between
//! servers would try it, and what the cart does instead.

mod common;

use common::web::{TOKEN, User, add, cart_of, show, token_of, user};
use common::{Cluster, cluster_of, error, usd};
use laravel::db;
use laravel::foundation::ApplicationBuilder;
use laravel::routing::Router;
use laravel::testing::prelude::*;
use laravel_cart::prelude::*;
use serde_json::json;
use sha2::{Digest, Sha256};

/// `n` servers with sessions, users and the cart, and every feature's provider; with
/// `shipping`, the `fake` driver quotes Standard at 5.00 and Express at 15.00.
async fn shop(n: usize) -> Cluster {
    cluster_of(n, app).await
}

fn app(app: ApplicationBuilder) -> ApplicationBuilder {
    #[cfg(feature = "shipping")]
    let app = app.with_envs([
        ("SHIPPING_DRIVER", "fake"),
        ("SHIPPING_FALLBACK", "none"),
        ("SHIPPING_CACHE_MINUTES", "0"),
    ]);
    app.with_auth(|auth, _| {
        auth.session::<laravel::model::Users<User>>();
    })
    .with_providers(|providers| {
        providers.add(laravel_currency::CurrencyServiceProvider::new());
        #[cfg(feature = "inventory")]
        providers.add(laravel_inventory::InventoryServiceProvider::new());
        #[cfg(feature = "discount")]
        providers.add(laravel_discount::DiscountServiceProvider::new());
        #[cfg(feature = "shipping")]
        providers.add(laravel_shipping_calculator::ShippingServiceProvider::new());
        providers.add(CartServiceProvider::new().user::<User>());
    })
    .with_routing(|routing, _| {
        routing.web(routes);
    })
}

fn routes(route: &mut Router) {
    route.get("/cart", show);
    route.post("/cart/{item}/{quantity}", add);
}

/// One server with laravel-organization's guard on too.
#[cfg(feature = "organization")]
async fn shops() -> Cluster {
    cluster_of(1, |builder| {
        app(builder
            .with_env("ORGANIZATION_PROJECTS", "false")
            .with_providers(|providers| {
                providers.add(laravel_organization::OrganizationServiceProvider::<User>::new());
            }))
    })
    .await
}

#[tokio::test]
async fn a_login_on_one_server_while_checking_out_on_another_pays_the_new_prices() {
    let shop = shop(2).await;
    let cap = Item::new("stale-cap", "Cap", usd("10.00"));
    let _shirt = Item::new("stale-shirt", "Shirt", usd("5.00"));
    let guest = shop.apps[0].post("/cart/stale-shirt/1").await;
    Item::set_price("stale-shirt", usd("50.00"));
    let mut mine = shop
        .on(0, async || {
            let mut mine = Cart::for_user(1).await.unwrap();
            mine.add(&cap, 1).await.unwrap();
            mine
        })
        .await;

    // The guest's 5.00 line is merged in on server 1 while server 0 has the user's cart open.
    let login = shop.apps[1]
        .get("/cart")
        .with_session(json!({ TOKEN: token_of(&guest) }))
        .acting_as(&user(1))
        .await;
    assert!(login.text().ends_with(" 2 USD"), "{}", login.text());

    shop.on(0, async || {
        let refused = mine
            .checkout(async |checkout: Checkout| Ok(checkout.totals.total))
            .await
            .unwrap_err();
        let Error::PricesChanged { changes } = error(&refused) else {
            panic!("not PricesChanged: {refused}");
        };
        let changes: Vec<_> = (changes.iter())
            .map(|change| (change.title.as_str(), change.was, change.now))
            .collect();
        assert_eq!(changes, [("Shirt", usd("5.00"), usd("50.00"))]);
        assert_eq!(mine.count(), 2, "the cart as it's saved");
        let total = mine
            .checkout(async |checkout: Checkout| Ok(checkout.totals.total))
            .await
            .unwrap();
        assert_eq!(total, usd("60.00"));
    })
    .await;
}

#[tokio::test]
async fn a_forged_token_reaches_no_cart() {
    let shop = shop(1).await;
    let app = &shop.apps[0];
    let _shirt = Item::new("forged-shirt", "Shirt", usd("19.00"));
    let guest = app.post("/cart/forged-shirt/1").await;
    let id = cart_of(&guest.text());
    app.post("/cart/forged-shirt/2")
        .acting_as(&user(1))
        .await
        .assert_successful();
    let token = token_of(&guest);
    let hash: String = Sha256::digest(&token)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();

    for forged in [
        json!(format!("guest:{hash}")),
        json!(hash),
        json!("user:1"),
        json!(""),
        json!(42),
        json!({ "token": token }),
        json!([token]),
    ] {
        let look = app
            .get("/cart")
            .with_session(json!({ TOKEN: forged }))
            .await;
        assert_eq!(look.text(), "0 0 USD", "{forged}");
    }
    let again = app.get("/cart").with_cookies_from(&guest).await;
    assert_eq!(again.text(), format!("{id} 1 USD"), "the guest's own token");
}

#[cfg(feature = "inventory")]
#[tokio::test]
async fn twelve_adds_of_three_left_on_three_servers_sell_three() {
    use laravel_inventory::InventoryError;
    use laravel_inventory::testing::{assert_held, variant};

    let shop = shop(3).await;
    let last = shop.on(0, async || variant(3).await).await;
    let adds = shop
        .race(12, |i| {
            let last = last.clone();
            Box::pin(async move { Cart::for_user(i as i64 % 4 + 1).await?.add(&last, 1).await })
        })
        .await;
    let refused: Vec<_> = adds.iter().filter_map(|add| add.as_ref().err()).collect();
    assert_eq!(refused.len(), 9, "{adds:?}");
    for refused in refused {
        assert!(refused.is_not_enough_stock(), "{refused}");
    }
    shop.on(1, async || {
        let mut sold = 0;
        for user in 1..=4 {
            sold += Cart::for_user(user).await.unwrap().count();
        }
        assert_eq!(sold, 3);
        assert_held(&last, 3).await;
    })
    .await;
}

#[tokio::test]
async fn an_add_racing_a_checkout_is_in_the_order_or_refused() {
    let shop = shop(2).await;
    let shirt = Item::new("racing-shirt", "Shirt", usd("19.00"));
    let sock = Item::new("racing-sock", "Sock", usd("2.00"));
    for round in 1..=6 {
        let cart = shop
            .on(0, async || {
                let mut cart = Cart::for_user(round).await.unwrap();
                cart.add(&shirt, 1).await.unwrap();
                cart
            })
            .await;
        let results = shop
            .race(2, |i| {
                let (mut cart, sock) = (cart.clone(), sock.clone());
                Box::pin(async move {
                    if i == 0 {
                        let count = cart
                            .checkout(async |checkout: Checkout| Ok(checkout.cart.count()))
                            .await?;
                        Ok(Some(count))
                    } else {
                        cart.add(&sock, 1).await.map(|_| None)
                    }
                })
            })
            .await;
        let [Ok(Some(count)), added] = &results[..] else {
            panic!("the checkout failed: {results:?}");
        };
        match added {
            Ok(_) => assert_eq!(*count, 2, "the sock added first is in the order"),
            Err(refused) => {
                assert!(refused.is_closed(), "{refused}");
                assert_eq!(*count, 1);
            }
        }
    }
}

#[cfg(feature = "inventory")]
#[tokio::test]
async fn a_checkout_that_fails_keeps_the_holds_and_a_closed_cart_changes_nothing() {
    use laravel_inventory::testing::{assert_held, variant};

    let shop = shop(2).await;
    let shirt = shop.on(0, async || variant(5).await).await;
    let (mut cart, stale) = shop
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            cart.add(&shirt, 2).await.unwrap();
            let refused = cart
                .checkout(async |_| -> laravel::Result<()> { Err(Error::Empty.into()) })
                .await
                .unwrap_err();
            assert!(refused.is_empty(), "{refused}");
            assert_held(&shirt, 2).await;
            (cart.clone(), cart)
        })
        .await;
    shop.on(1, async || cart.checkout(async |_| Ok(())).await.unwrap())
        .await;
    shop.on(0, async || {
        let (mut stale, mut cleared) = (stale.clone(), stale);
        assert!(stale.add(&shirt, 3).await.unwrap_err().is_closed());
        assert!(cleared.clear().await.unwrap_err().is_closed());
        assert_held(&shirt, 2).await;
    })
    .await;
}

#[cfg(all(feature = "organization", feature = "inventory"))]
#[tokio::test]
async fn prune_gives_back_every_shops_holds() {
    use laravel::time::ToSpan;
    use laravel_inventory::testing::{assert_held, variant};

    let shops = shops().await;
    let held = shops
        .on(0, async || {
            let mut held = Vec::new();
            for (id, name) in [(1, "Bow"), (2, "Leith")] {
                let shop = common::organization(id, name);
                let shirt = shop
                    .execute(|| async {
                        let shirt = variant(5).await;
                        Cart::for_user(1).await?.add(&shirt, 2).await?;
                        assert_held(&shirt, 2).await;
                        Ok::<_, laravel::Error>(shirt)
                    })
                    .await
                    .unwrap();
                held.push((shop, shirt));
            }
            held
        })
        .await;
    shops.apps[0].travel(31.days());
    shops.apps[0]
        .command("cart:prune")
        .await
        .assert_error_output_contains("Deleted 2 carts.");
    shops
        .on(0, async || {
            for (shop, shirt) in &held {
                shop.execute(|| async {
                    assert_held(shirt, 0).await;
                    Ok::<_, laravel::Error>(())
                })
                .await
                .unwrap();
            }
        })
        .await;
}

#[cfg(all(feature = "organization", feature = "discount"))]
#[tokio::test]
async fn another_shops_code_isnt_found() {
    let shops = shops().await;
    let shirt = Item::new("leith-coded-shirt", "Shirt", usd("19.00"));
    shops
        .on(0, async || {
            let leith = common::organization(2, "Leith");
            leith
                .execute(|| laravel_discount::Discount::code("LEITH10").percent(10))
                .await
                .unwrap();
            common::organization(1, "Bow")
                .execute(|| async {
                    let mut cart = Cart::for_user(1).await?;
                    cart.add(&shirt, 1).await?;
                    let refused = cart.apply_code("leith10").await.unwrap_err();
                    assert!(
                        matches!(
                            refused.downcast_ref::<laravel_discount::Error>(),
                            Some(laravel_discount::Error::CodeNotFound { .. })
                        ),
                        "{refused}"
                    );
                    assert!(Cart::for_user(1).await?.codes.0.is_empty());
                    Ok::<_, laravel::Error>(())
                })
                .await
                .unwrap();
        })
        .await;
}

#[cfg(feature = "discount")]
#[tokio::test]
async fn a_checkout_refuses_a_code_another_server_made_stop_applying() {
    let shop = shop(2).await;
    let shirt = Item::new("minimum-shirt", "Shirt", usd("19.00"));
    let mut stale = shop
        .on(0, async || {
            laravel_discount::Discount::code("OVER30")
                .percent(10)
                .min_subtotal(usd("30.00"))
                .await
                .unwrap();
            let mut cart = Cart::for_user(1).await.unwrap();
            cart.add(&shirt, 2).await.unwrap();
            cart.apply_code("over30").await.unwrap();
            cart
        })
        .await;
    shop.on(1, async || {
        let mut cart = Cart::for_user(1).await.unwrap();
        let line = cart.lines[0].id;
        cart.set_quantity(line, 1).await.unwrap();
    })
    .await;

    shop.on(0, async || {
        let refused = stale
            .checkout(async |checkout: Checkout| Ok(checkout.totals.total))
            .await
            .unwrap_err();
        assert!(
            matches!(
                refused.downcast_ref::<laravel_discount::Error>(),
                Some(laravel_discount::Error::MinimumSubtotal { code, .. }) if code == "OVER30"
            ),
            "{refused}"
        );
        assert!(stale.codes.0.is_empty(), "it's taken off");
        assert!(
            Cart::for_user(1).await.unwrap().codes.0.is_empty(),
            "and saved"
        );
        let total = stale
            .checkout(async |checkout: Checkout| Ok(checkout.totals.total))
            .await
            .unwrap();
        assert_eq!(total, usd("19.00"));
    })
    .await;
}

#[cfg(feature = "shipping")]
#[tokio::test]
async fn checkout_refuses_an_address_with_no_option_chosen() {
    use laravel_shipping_calculator::Address;

    let shop = shop(2).await;
    let shirt = Item::new("unshipped-shirt", "Shirt", usd("19.00")).weight_grams(200);
    let mut cart = shop
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            cart.add(&shirt, 1).await.unwrap();
            cart.ship_to(Address::new("gb").city("London"))
                .await
                .unwrap();
            let refused = cart.checkout(async |_| Ok(())).await.unwrap_err();
            assert!(refused.is_shipping_not_chosen(), "{refused}");
            assert_eq!(error(&refused).message(), "Choose how to ship your order.");
            let standard = cart.shipping_options().await.unwrap().options[0].id.clone();
            cart.choose_shipping(&standard).await.unwrap();
            cart
        })
        .await;

    // Another server ships it elsewhere before this one checks out, which clears the option.
    shop.on(1, async || {
        let mut cart = Cart::for_user(1).await.unwrap();
        cart.ship_to(Address::new("gb").city("Leeds"))
            .await
            .unwrap();
    })
    .await;
    shop.on(0, async || {
        let refused = cart.checkout(async |_| Ok(())).await.unwrap_err();
        assert!(refused.is_shipping_not_chosen(), "{refused}");
        assert!(cart.checked_out_at.is_none());
    })
    .await;
}

#[tokio::test]
async fn a_price_below_zero_is_refused() {
    let shop = shop(1).await;
    let shirt = Item::new("above-zero-shirt", "Shirt", usd("50.00"));
    let refund = Item::new("below-zero-refund", "Refund", usd("-40.00"));
    let gift = Item::new("zero-gift", "Gift", usd("0.00"));
    shop.on(0, async || {
        let mut cart = Cart::for_user(1).await.unwrap();
        cart.add(&shirt, 1).await.unwrap();
        cart.add(&gift, 1).await.unwrap();
        let refused = cart.add(&refund, 1).await.unwrap_err();
        assert!(refused.is_invalid_input(), "{refused}");
        assert_eq!(
            error(&refused).message(),
            "This item can't be bought right now."
        );
        assert_eq!(cart.count(), 2);

        Item::set_price("above-zero-shirt", usd("-1.00"));
        let refused = cart.checkout(async |_| Ok(())).await.unwrap_err();
        assert!(refused.is_invalid_input(), "{refused}");
        assert!(cart.checked_out_at.is_none());
    })
    .await;
}

#[tokio::test]
async fn a_refusal_tells_the_customer_why_and_keeps_the_developers_message() {
    let shop = cluster_of(1, |builder| app(builder.with_env("APP_DEBUG", "false"))).await;
    let app = &shop.apps[0];
    let _shirt = Item::new("refused-shirt", "Shirt", usd("19.00"));
    app.post("/cart/refused-shirt/0")
        .header("accept", "application/json")
        .await
        .assert_status(422)
        .assert_exact_json(json!({
            "message": "A quantity must be at least 1.",
            "error": "invalid_input",
        }));
    app.post("/cart/refused-shirt/0")
        .await
        .assert_status(422)
        .assert_dont_see("changes nothing");
    let carts = shop
        .on(0, async || db::table("carts").count().await.unwrap())
        .await;
    assert_eq!(carts, 0);
}
