use super::__Registration;
use super::store::Store;
use crate::container::{Container, Registrar};
use crate::error::Result;
use crate::foundation::ServiceProvider;

pub(crate) struct FeatureServiceProvider;

impl ServiceProvider for FeatureServiceProvider {
    fn register(&self, app: &mut Registrar) {
        app.singleton(|app| async move { Store::new(&app.config().features) });
    }

    async fn boot(&self, app: &Container) -> Result<()> {
        crate::queue::duplicate_names(
            "features",
            "#[flag(name = \"..\")]",
            inventory::iter::<__Registration>
                .into_iter()
                .map(|feature| (feature.name, (feature.type_name)())),
        )
        .map_err(anyhow::Error::msg)?;
        app.resolve::<Store>().await?;

        Ok(())
    }
}
