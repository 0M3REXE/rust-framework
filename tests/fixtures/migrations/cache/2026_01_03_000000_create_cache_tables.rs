use laravel::db::{AnyTransaction, Driver};

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    let tables = match tx.driver() {
        Driver::MySql | Driver::MariaDb => [
            "CREATE TABLE cache (`key` VARCHAR(255) PRIMARY KEY, `value` TEXT NOT NULL, expiration BIGINT NOT NULL)",
            "CREATE TABLE cache_locks (`key` VARCHAR(255) PRIMARY KEY, owner VARCHAR(255) NOT NULL, expiration BIGINT NOT NULL)",
        ],
        _ => [
            r#"CREATE TABLE cache ("key" VARCHAR(255) PRIMARY KEY, "value" TEXT NOT NULL, expiration BIGINT NOT NULL)"#,
            r#"CREATE TABLE cache_locks ("key" VARCHAR(255) PRIMARY KEY, owner VARCHAR(255) NOT NULL, expiration BIGINT NOT NULL)"#,
        ],
    };
    for sql in tables {
        tx.query(sql).statement().await?;
    }
    Ok(())
}
