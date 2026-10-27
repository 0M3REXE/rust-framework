use laravel::db::AnyTransaction;

pub async fn up(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.query("CREATE TABLE audits (id INTEGER PRIMARY KEY)").statement().await?;
    Ok(())
}
