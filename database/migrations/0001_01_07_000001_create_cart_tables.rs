use laravel::db::Transaction;
use laravel_currency::MoneyBlueprint;

pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    // `organization_id` is 0 without the `organization` feature, so turning the feature on later
    // needs no migration. `open_key` is `user:{id}` or `guest:{hash}` while the cart is open and
    // null once it's closed, so each customer has one open cart, however many servers make it.
    // `updated_at` is when it last changed, which pruning reads.
    tx.schema()
        .create("carts", |table| {
            table.id();
            table.big_integer("organization_id").default(0);
            table.string("user_id").length(64).nullable();
            table.string("open_key").length(191).nullable();
            table.string("currency").length(8);
            table.json("codes");
            table.json("shipping_address").nullable();
            table.string("shipping_option").nullable();
            table.json("shipping_service").nullable();
            table.timestamp("checked_out_at").nullable();
            table.timestamps();
            table.unique(["organization_id", "open_key"]);
            table.index(["user_id"]);
            table.index(["updated_at"]);
        })
        .await?;

    // `options_key` is the hash of `options`, so one buyable with the same options is one line.
    tx.schema()
        .create("cart_lines", |table| {
            table.id();
            table.foreign_id("cart_id").references("carts").cascade_on_delete();
            table.big_integer("organization_id").default(0);
            table.string("buyable_type").length(64);
            table.string("buyable_id").length(64);
            table.string("sku");
            table.string("title");
            table.json("options");
            table.string("options_key").length(64);
            table.json("tags");
            table.big_integer("quantity");
            table.money("unit_price");
            table.big_integer("weight_grams").nullable();
            table.timestamps();
            table.unique(["cart_id", "buyable_type", "buyable_id", "options_key"]);
        })
        .await?;

    Ok(())
}
