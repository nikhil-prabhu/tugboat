//! Volumes: the list, their sizes, creating and removing one.

use std::collections::HashMap;
use std::time::SystemTime;

use bollard::errors::Error as BollardError;
use bollard::models::{Volume as VolumeModel, VolumeCreateRequest};
use bollard::query_parameters::{DataUsageOptions, ListVolumesOptions, RemoveVolumeOptions};

use crate::client::{Client, RequestError};
use crate::connect::Engine;
use crate::container::COMPOSE_PROJECT_LABEL;
use crate::timestamp;

/// The label Docker puts on a volume it created for a container that named
/// only a path, such as `-v /data`.
const ANONYMOUS_LABEL: &str = "com.docker.volume.anonymous";

/// One volume, from the engine's volume list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub name: String,
    /// Such as `local`.
    pub driver: String,
    /// Where the driver keeps it on the engine's host.
    pub mountpoint: String,
    pub created: Option<SystemTime>,
    /// `local` or `global`.
    pub scope: String,
    /// Sorted by key.
    pub labels: Vec<(String, String)>,
    /// The driver's options, sorted by key.
    pub options: Vec<(String, String)>,
    pub compose_project: Option<String>,
    /// Created for a container without a name of its own; its name is a
    /// random 64-digit hex string.
    pub anonymous: bool,
}

impl Volume {
    /// What to call it in a list: an anonymous volume's first 12 digits,
    /// otherwise its name.
    pub fn short_name(&self) -> &str {
        if self.anonymous {
            self.name.get(..12).unwrap_or(&self.name)
        } else {
            &self.name
        }
    }

    pub(crate) fn from_model(volume: VolumeModel) -> Self {
        let anonymous = volume.labels.contains_key(ANONYMOUS_LABEL) || is_hex_id(&volume.name);
        let compose_project = volume.labels.get(COMPOSE_PROJECT_LABEL).cloned();
        Self {
            created: volume.created_at.as_deref().and_then(timestamp::parse),
            scope: volume
                .scope
                .map(|scope| scope.to_string())
                .filter(|scope| !scope.is_empty())
                .unwrap_or_else(|| "local".to_owned()),
            labels: sorted(volume.labels),
            options: sorted(volume.options),
            name: volume.name,
            driver: volume.driver,
            mountpoint: volume.mountpoint,
            compose_project,
            anonymous,
        }
    }
}

/// Sixty-four lowercase hex digits, as Docker names anonymous volumes.
fn is_hex_id(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Every volume, sorted by name.
pub(crate) async fn list(engine: &Engine) -> Result<Vec<Volume>, BollardError> {
    let response = engine
        .docker
        .list_volumes(None::<ListVolumesOptions>)
        .await?;
    let mut volumes: Vec<Volume> = response
        .volumes
        .unwrap_or_default()
        .into_iter()
        .map(Volume::from_model)
        .collect();
    volumes.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(volumes)
}

pub(crate) fn sorted(map: HashMap<String, String>) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = map.into_iter().collect();
    pairs.sort();
    pairs
}

impl Client {
    /// Each volume's size in bytes, by name, as `docker system df -v`
    /// measures it. The engine walks every volume to answer, which can take
    /// a while on a large host. Volumes whose driver cannot tell are left
    /// out, and so is everything on engines older than API 1.52, which
    /// report sizes elsewhere.
    pub async fn volume_sizes(&self) -> Result<HashMap<String, u64>, RequestError> {
        // Asking for volumes alone would be quicker, but bollard 0.22 cannot
        // encode the `type` filter, a list, into the query: the request
        // fails before it is sent. So the engine measures everything
        // `docker system df -v` does.
        let options = DataUsageOptions {
            _type: None,
            verbose: true,
        };
        let usage = self
            .request(async |engine| engine.docker.df(Some(options)).await)
            .await?;
        let items = usage
            .volume_usage
            .and_then(|usage| usage.items)
            .unwrap_or_default();
        Ok(items
            .iter()
            .filter_map(|item| {
                let name = item.get("Name")?.as_str()?;
                // `-1` means the driver cannot tell.
                let size = item.get("UsageData")?.get("Size")?.as_u64()?;
                Some((name.to_owned(), size))
            })
            .collect())
    }

    /// Create a volume with the `local` driver, named `name`, or by Docker
    /// when it is `None`, and give back its name.
    ///
    /// Docker answers a request for a name already taken with the existing
    /// volume, as if it had made it; this refuses instead, so a form can
    /// say the name is taken. Check the name with `name_problem` first:
    /// Docker refuses a bad one too, but less plainly.
    pub async fn create_volume(&self, name: Option<&str>) -> Result<String, RequestError> {
        self.create_labelled_volume(name, HashMap::new()).await
    }

    pub(crate) async fn create_labelled_volume(
        &self,
        name: Option<&str>,
        labels: HashMap<String, String>,
    ) -> Result<String, RequestError> {
        if let Some(name) = name {
            match self
                .request(async |engine| engine.docker.inspect_volume(name).await)
                .await
            {
                Ok(_) => {
                    return Err(RequestError::Conflict(format!(
                        "a volume named {name} already exists"
                    )));
                }
                Err(RequestError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        let request = VolumeCreateRequest {
            name: name.map(str::to_owned),
            driver: Some("local".to_owned()),
            labels: Some(labels),
            ..Default::default()
        };
        let volume = self
            .request(async |engine| engine.docker.create_volume(request).await)
            .await?;
        Ok(volume.name)
    }

    /// Delete the volume and its data. The engine refuses while a container
    /// uses it, even a stopped one; this never forces. A volume that is
    /// already gone counts as deleted.
    pub async fn remove_volume(&self, name: &str) -> Result<(), RequestError> {
        let options = RemoveVolumeOptions { force: false };
        match self
            .request(async |engine| engine.docker.remove_volume(name, Some(options)).await)
            .await
        {
            Err(RequestError::NotFound) => Ok(()),
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn model(name: &str, labels: &[(&str, &str)]) -> VolumeModel {
        VolumeModel {
            name: name.to_owned(),
            driver: "local".to_owned(),
            mountpoint: format!("/var/lib/docker/volumes/{name}/_data"),
            created_at: Some("2023-11-14T22:13:20Z".to_owned()),
            labels: labels
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn maps_a_named_volume() {
        let volume = Volume::from_model(model(
            "shop_db",
            &[(COMPOSE_PROJECT_LABEL, "shop"), ("b", "2"), ("a", "1")],
        ));
        assert_eq!(volume.short_name(), "shop_db");
        assert!(!volume.anonymous);
        assert_eq!(volume.compose_project.as_deref(), Some("shop"));
        assert_eq!(volume.scope, "local");
        assert_eq!(volume.labels[0], ("a".to_owned(), "1".to_owned()));
        assert_eq!(
            volume.created,
            Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
        );
    }

    #[test]
    fn recognises_anonymous_volumes() {
        let hex = "8615d24bf319175095eb1cc094b179ce17072f38bd8348525ca0b7b7ce29da8d";
        let by_name = Volume::from_model(model(hex, &[]));
        assert!(by_name.anonymous);
        assert_eq!(by_name.short_name(), "8615d24bf319");

        let by_label = Volume::from_model(model("x", &[(ANONYMOUS_LABEL, "")]));
        assert!(by_label.anonymous);

        let upper = Volume::from_model(model(&hex.to_uppercase(), &[]));
        assert!(!upper.anonymous);
    }

    /// Needs a running engine. Creates a labelled volume, finds it in the
    /// list with a size, and deletes it.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn lists_measures_and_removes_a_volume() {
        use bollard::models::VolumeCreateRequest;

        use crate::testing::TEST_LABEL;

        let engine = crate::testing::engine().await;
        let name = format!("tugboat-test-{}", std::process::id());
        engine
            .docker
            .create_volume(VolumeCreateRequest {
                name: Some(name.clone()),
                labels: Some(HashMap::from([(TEST_LABEL.to_owned(), "true".to_owned())])),
                ..Default::default()
            })
            .await
            .expect("create a test volume");

        let client = Client::new();
        let listed = list(&engine).await;
        let sizes = client.volume_sizes().await;
        let removed = client.remove_volume(&name).await;
        let gone = client.remove_volume(&name).await;

        let listed = listed.expect("list volumes");
        let volume = listed.iter().find(|v| v.name == name).expect("listed");
        assert!(volume.created.is_some());
        assert!(volume.labels.iter().any(|(key, _)| key == TEST_LABEL));
        assert_eq!(sizes.expect("sizes").get(&name), Some(&0));
        removed.expect("remove the test volume");
        gone.expect("removing it again is fine");
    }

    /// Needs a running engine. Creates a named and an unnamed labelled
    /// volume, is refused a name already taken, and deletes both.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn creates_volumes_and_refuses_a_taken_name() {
        use crate::testing::TEST_LABEL;

        let client = Client::new();
        let labels = || HashMap::from([(TEST_LABEL.to_owned(), "true".to_owned())]);
        let name = format!("tugboat-test-create-{}", std::process::id());
        let named = client.create_labelled_volume(Some(&name), labels()).await;
        let again = client.create_labelled_volume(Some(&name), labels()).await;
        let unnamed = client.create_labelled_volume(None, labels()).await;

        let removed = client.remove_volume(&name).await;
        if let Ok(unnamed) = &unnamed {
            let _ = client.remove_volume(unnamed).await;
        }
        assert_eq!(named.expect("create a named volume"), name);
        assert!(
            matches!(&again, Err(RequestError::Conflict(message)) if message.contains("already exists")),
            "{again:?}"
        );
        let unnamed = unnamed.expect("create an unnamed volume");
        assert!(unnamed.len() == 64 && unnamed.chars().all(|c| c.is_ascii_hexdigit()));
        removed.expect("remove the named volume");
    }
}
