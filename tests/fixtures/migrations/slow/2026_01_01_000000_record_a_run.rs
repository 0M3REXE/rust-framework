use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    // A data migration that takes a moment, as a backfill does...
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    tx.query("INSERT INTO omega_migration_runs (name) VALUES ('ran')").statement().await?;
    Ok(())
}
