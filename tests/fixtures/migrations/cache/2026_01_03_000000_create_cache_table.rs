use laravel::db::{AnyTransaction, Driver};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    let sql = match tx.driver() {
        Driver::MySql => "CREATE TABLE cache (`key` VARCHAR(255) PRIMARY KEY, `value` TEXT NOT NULL, expiration BIGINT NOT NULL)",
        _ => r#"CREATE TABLE cache ("key" VARCHAR(255) PRIMARY KEY, "value" TEXT NOT NULL, expiration BIGINT NOT NULL)"#,
    };
    tx.query(sql).statement().await?;
    Ok(())
}
