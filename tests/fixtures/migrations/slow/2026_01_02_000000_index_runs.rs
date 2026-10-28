use laravel::db::{AnyConnection, Driver};

// A concurrent index build waits for every statement in progress, including another run's wait for the lock...
pub async fn migrate(db: &AnyConnection) -> laravel::Result<()> {
    let sql = match db.driver() {
        Driver::Postgres => "CREATE INDEX CONCURRENTLY omega_migration_runs_name_index ON omega_migration_runs (name)",
        _ => "CREATE INDEX omega_migration_runs_name_index ON omega_migration_runs (name)",
    };
    db.query(sql).statement().await?;
    Ok(())
}
