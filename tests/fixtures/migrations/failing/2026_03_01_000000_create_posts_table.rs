use laravel::db::AnyTransaction;

pub async fn up(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE TABLE posts (id INTEGER PRIMARY KEY)").statement().await?;
    tx.query("INSERT INTO missing (id) VALUES (1)").insert().await?;
    Ok(())
}

pub async fn down(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query("DROP TABLE posts").statement().await?;
    Ok(())
}
