//! With `shipping`: laravel-shipping-calculator quotes a cart's shipment, and the cart keeps
//! the address and the option chosen.

#![cfg(feature = "shipping")]

mod common;

use common::{Cluster, cluster_of, error, usd};
use laravel_cart::prelude::*;
use laravel_shipping_calculator::{
    Address, Shipping, ShippingOption, ShippingServiceProvider, Weight,
};

/// `n` servers quoting with the `fake` driver: Standard at 5.00 and Express at 15.00. With
/// `discount`, laravel-discount prices the cart.
async fn shop(n: usize) -> Cluster {
    cluster_of(n, |app| {
        app.with_envs([
            ("SHIPPING_DRIVER", "fake"),
            ("SHIPPING_FALLBACK", "none"),
            ("SHIPPING_CACHE_MINUTES", "0"),
        ])
        .with_providers(|providers| {
            #[cfg(feature = "discount")]
            providers.add(laravel_discount::DiscountServiceProvider::new());
            providers.add(ShippingServiceProvider::new());
            providers.add(CartServiceProvider::new());
        })
    })
    .await
}

/// `error`'s laravel-shipping-calculator error.
fn shipping_error(error: &laravel::Error) -> &laravel_shipping_calculator::Error {
    error
        .downcast_ref()
        .unwrap_or_else(|| panic!("not laravel-shipping-calculator's error: {error}"))
}

#[tokio::test]
async fn a_cart_keeps_its_address_and_the_option_chosen() {
    let cluster = shop(1).await;
    let shirt = Item::new("shipped-shirt", "Shirt", usd("19.00")).weight_grams(200);
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            assert_eq!(cart.address(), None);
            assert_eq!(cart.shipment().await.unwrap(), None);
            let unquoted = cart.shipping_options().await.unwrap_err();
            assert!(unquoted.is_invalid_input());
            assert_eq!(error(&unquoted).message(), "Add a shipping address first.");

            let london = Address::new("gb").city("London");
            cart.ship_to(london.clone()).await.unwrap();
            assert_eq!(cart.address(), Some(london.clone()));
            let unquoted = cart.shipping_options().await.unwrap_err();
            assert_eq!(
                error(&unquoted).message(),
                "Add an item to your cart first."
            );

            cart.add(&shirt, 2).await.unwrap();
            let shipment = cart.shipment().await.unwrap().unwrap();
            assert_eq!(
                (
                    &shipment.destination,
                    shipment.subtotal,
                    shipment.free_shipping
                ),
                (&london, usd("38.00"), false)
            );
            let line = &shipment.lines[0];
            assert_eq!(
                (line.id.as_str(), line.quantity, line.unit, &line.weight),
                (
                    "shipped-shirt",
                    2,
                    usd("19.00"),
                    &Some(Weight::g(200).unwrap())
                )
            );
            assert_eq!(shipment.weight(), Some(Weight::g(400).unwrap()));

            let quotes = cart.shipping_options().await.unwrap();
            let offered: Vec<_> = quotes
                .options
                .iter()
                .map(|option| (option.service.as_str(), option.price))
                .collect();
            assert_eq!(
                offered,
                [("Standard", usd("5.00")), ("Express", usd("15.00"))]
            );

            let express = &quotes.options[1];
            let chosen = cart.choose_shipping(&express.id).await.unwrap();
            assert_eq!(&chosen, express);
            assert_eq!(cart.shipping_option.as_ref(), Some(&express.id));
            let saved = Cart::for_user(1).await.unwrap();
            assert_eq!(saved.shipping_option.as_ref(), Some(&express.id));
            assert_eq!(saved.address(), Some(london));
            let totals = saved.totals().await.unwrap();
            assert_eq!(
                (totals.shipping, totals.total),
                (Some(usd("15.00")), usd("53.00"))
            );

            let gone = cart.choose_shipping("nope").await.unwrap_err();
            assert!(matches!(
                shipping_error(&gone),
                laravel_shipping_calculator::Error::OptionGone { option } if option == "nope"
            ));

            cart.ship_to(Address::new("US")).await.unwrap();
            assert_eq!(
                cart.shipping_option, None,
                "a new address clears the option"
            );
            assert_eq!(Cart::for_user(1).await.unwrap().shipping_option, None);
            assert_eq!(cart.totals().await.unwrap().shipping, None);
        })
        .await;
}

#[tokio::test]
async fn a_change_to_the_lines_keeps_the_chosen_service_while_its_offered() {
    let cluster = shop(1).await;
    let shirt = Item::new("regone-shirt", "Shirt", usd("19.00")).weight_grams(200);
    cluster
        .on(0, async || {
            let mut cart = Cart::for_user(1).await.unwrap();
            let line = cart.add(&shirt, 1).await.unwrap();
            cart.ship_to(Address::new("GB")).await.unwrap();
            let standard = cart.shipping_options().await.unwrap().options[0].clone();
            cart.choose_shipping(&standard.id).await.unwrap();

            cart.set_quantity(line.id, 3).await.unwrap();
            let requoted = cart.shipping_options().await.unwrap().options[0].clone();
            assert_eq!(requoted.service, "Standard");
            assert_ne!(requoted.id, standard.id, "a new shipment, a new id");
            assert_eq!(cart.shipping_option.as_ref(), Some(&requoted.id));
            let saved = Cart::for_user(1).await.unwrap();
            assert_eq!(saved.shipping_option.as_ref(), Some(&requoted.id));
            let totals = cart.totals().await.unwrap();
            assert_eq!(
                (totals.shipping, totals.total),
                (Some(usd("5.00")), usd("62.00"))
            );

            Shipping::fake().await.respond(
                "fake",
                [ShippingOption::new("Express", usd("15.00")).carrier("Fake")],
            );
            cart.set_quantity(line.id, 2).await.unwrap();
            assert_eq!(cart.shipping_option, None, "Standard isn't offered");
            assert_eq!(Cart::for_user(1).await.unwrap().shipping_option, None);
            assert_eq!(cart.totals().await.unwrap().shipping, None);
            let refused = cart.checkout(async |_| -> laravel::Result<()> {
                panic!("a cart with no option doesn't reach f")
            });
            assert!(refused.await.unwrap_err().is_shipping_not_chosen());

            let express = cart.shipping_options().await.unwrap().options[0].clone();
            cart.choose_shipping(&express.id).await.unwrap();
            let checkout = cart
                .checkout(async |checkout: Checkout| Ok(checkout))
                .await
                .unwrap();
            assert_eq!(checkout.shipping, Some(express));
            assert_eq!(checkout.totals.total, usd("53.00"));
        })
        .await;
}

#[tokio::test]
async fn a_weighed_line_checks_out_only_with_an_address() {
    let cluster = shop(1).await;
    let shirt = Item::new("unaddressed-shirt", "Shirt", usd("19.00")).weight_grams(220);
    let card = Item::new("unaddressed-card", "Gift card", usd("10.00"));
    cluster
        .on(0, async || {
            let mut shirts = Cart::for_user(1).await.unwrap();
            shirts.add(&card, 1).await.unwrap();
            shirts.add(&shirt, 1).await.unwrap();
            let refused = shirts.checkout(async |_| -> laravel::Result<()> {
                panic!("a shirt with nowhere to send it doesn't reach f")
            });
            let refused = refused.await.unwrap_err();
            assert!(refused.is_address_missing(), "{refused}");
            assert_eq!(error(&refused).message(), "Add a shipping address.");

            let mut cards = Cart::for_user(2).await.unwrap();
            cards.add(&card, 1).await.unwrap();
            let checkout = cards
                .checkout(async |checkout: Checkout| Ok(checkout))
                .await
                .unwrap();
            assert_eq!(
                (checkout.shipping, checkout.totals.total),
                (None, usd("10.00"))
            );
        })
        .await;
}

#[cfg(feature = "discount")]
#[tokio::test]
async fn a_free_shipping_code_ships_the_cart_free() {
    use laravel::model::update;

    let cluster = shop(1).await;
    let shirt = Item::new("free-shirt", "Shirt", usd("19.00"));
    cluster
        .on(0, async || {
            laravel_discount::Discount::code("SHIPFREE")
                .free_shipping()
                .await
                .unwrap();
            let mut cart = Cart::for_user(1).await.unwrap();
            cart.add(&shirt, 2).await.unwrap();
            cart.ship_to(Address::new("GB")).await.unwrap();
            let express = cart.shipping_options().await.unwrap().options[1].clone();
            cart.choose_shipping(&express.id).await.unwrap();
            update!(Cart::query().filter(Cart::id.eq(cart.id)) {
                codes: laravel::db::Json(vec!["SHIPFREE".to_owned()]),
            })
            .await
            .unwrap();
            let mut cart = Cart::for_user(1).await.unwrap();

            assert!(cart.shipment().await.unwrap().unwrap().free_shipping);
            let quotes = cart.shipping_options().await.unwrap();
            assert!(
                quotes
                    .options
                    .iter()
                    .all(|option| option.price == usd("0.00"))
            );
            let totals = cart.totals().await.unwrap();
            assert_eq!(
                (totals.shipping, totals.total),
                (Some(usd("0.00")), usd("38.00")),
                "the option chosen, now free"
            );
            let checkout = cart
                .checkout(async |checkout: Checkout| Ok(checkout))
                .await
                .unwrap();
            assert_eq!(
                checkout.shipping.map(|option| option.service),
                Some("Express".into())
            );
            assert_eq!(checkout.totals.shipping, Some(usd("0.00")));
        })
        .await;
}
