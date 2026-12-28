//! Networks: the list, creating and removing one.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::SystemTime;

use bollard::errors::Error as BollardError;
use bollard::models::{Ipam, IpamConfig, Network as NetworkModel, NetworkCreateRequest};
use bollard::query_parameters::ListNetworksOptions;

use crate::client::{Client, RequestError};
use crate::connect::Engine;
use crate::container::COMPOSE_PROJECT_LABEL;
use crate::subnet::Subnet;
use crate::timestamp;
use crate::volumes::sorted;

/// The networks every engine has, which it will not remove.
const BUILT_IN: [&str; 3] = ["bridge", "host", "none"];

/// One network, from the engine's network list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Network {
    /// The full 64-character id.
    pub id: String,
    pub name: String,
    /// Such as `bridge`, `host`, `null` or `overlay`.
    pub driver: String,
    /// `local`, `global` or `swarm`.
    pub scope: String,
    pub created: Option<SystemTime>,
    /// Address ranges, such as `172.22.0.0/16`, from its IPAM config.
    pub subnets: Vec<String>,
    pub gateways: Vec<String>,
    /// Without a route to the outside world.
    pub internal: bool,
    /// Containers may join it by hand (for swarm networks).
    pub attachable: bool,
    /// Sorted by key.
    pub labels: Vec<(String, String)>,
    /// The driver's options, sorted by key.
    pub options: Vec<(String, String)>,
    pub compose_project: Option<String>,
}

impl Network {
    /// The first 12 characters of the id, as `docker network ls` shows it.
    pub fn short_id(&self) -> &str {
        self.id.get(..12).unwrap_or(&self.id)
    }

    /// One of the engine's own networks, which cannot be removed.
    pub fn is_built_in(&self) -> bool {
        BUILT_IN.contains(&self.name.as_str())
    }

    pub(crate) fn from_model(network: NetworkModel) -> Option<Self> {
        let id = network.id.filter(|id| !id.is_empty())?;
        let configs = network
            .ipam
            .and_then(|ipam| ipam.config)
            .unwrap_or_default();
        let labels = network.labels.unwrap_or_default();
        let compose_project = labels.get(COMPOSE_PROJECT_LABEL).cloned();
        Some(Self {
            name: network
                .name
                .unwrap_or_else(|| id.chars().take(12).collect()),
            id,
            driver: network.driver.unwrap_or_default(),
            scope: network.scope.unwrap_or_default(),
            created: network.created.as_deref().and_then(timestamp::parse),
            subnets: configs
                .iter()
                .filter_map(|config| config.subnet.clone())
                .filter(|subnet| !subnet.is_empty())
                .collect(),
            gateways: configs
                .iter()
                .filter_map(|config| config.gateway.clone())
                .filter(|gateway| !gateway.is_empty())
                .collect(),
            internal: network.internal.unwrap_or_default(),
            attachable: network.attachable.unwrap_or_default(),
            labels: sorted(labels),
            options: sorted(network.options.unwrap_or_default()),
            compose_project,
        })
    }
}

/// Every network, sorted by name.
pub(crate) async fn list(engine: &Engine) -> Result<Vec<Network>, BollardError> {
    let mut networks: Vec<Network> = engine
        .docker
        .list_networks(None::<ListNetworksOptions>)
        .await?
        .into_iter()
        .filter_map(Network::from_model)
        .collect();
    networks.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(networks)
}

/// What a new network is to be: always a `bridge` network.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NewNetwork {
    pub name: String,
    /// Without one, Docker picks a free subnet and its gateway.
    pub subnet: Option<Subnet>,
    /// Inside `subnet`; without one, Docker picks the subnet's first
    /// address.
    pub gateway: Option<IpAddr>,
    /// No route out of the network: its containers reach only each other.
    pub internal: bool,
}

impl NewNetwork {
    fn request(&self, labels: HashMap<String, String>) -> NetworkCreateRequest {
        let ipam = self.subnet.map(|subnet| Ipam {
            config: Some(vec![IpamConfig {
                subnet: Some(subnet.to_string()),
                gateway: self.gateway.map(|gateway| gateway.to_string()),
                ..Default::default()
            }]),
            ..Default::default()
        });
        // Docker ignores an IPv6 subnet unless IPv6 is turned on, and makes
        // an IPv4 network instead (checked on Docker 29).
        let ipv6 = self.subnet.is_some_and(|subnet| subnet.is_ipv6());
        NetworkCreateRequest {
            name: self.name.clone(),
            driver: Some("bridge".to_owned()),
            internal: Some(self.internal),
            ipam,
            enable_ipv6: ipv6.then_some(true),
            labels: Some(labels),
            ..Default::default()
        }
    }
}

impl Client {
    /// Create the network and give back its id. Docker refuses a name
    /// already taken, and a subnet that overlaps another network's.
    pub async fn create_network(&self, network: &NewNetwork) -> Result<String, RequestError> {
        self.create_labelled_network(network, HashMap::new()).await
    }

    pub(crate) async fn create_labelled_network(
        &self,
        network: &NewNetwork,
        labels: HashMap<String, String>,
    ) -> Result<String, RequestError> {
        let request = network.request(labels);
        let created = self
            .request(async |engine| engine.docker.create_network(request).await)
            .await?;
        Ok(created.id)
    }

    /// Delete the network. The engine refuses while containers are attached
    /// to it, and for its built-in networks. A network that is already gone
    /// counts as deleted.
    pub async fn remove_network(&self, id: &str) -> Result<(), RequestError> {
        match self
            .request(async |engine| engine.docker.remove_network(id).await)
            .await
        {
            Err(RequestError::NotFound) => Ok(()),
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_a_network() {
        let network = Network::from_model(NetworkModel {
            name: Some("shop_default".to_owned()),
            id: Some("f".repeat(64)),
            driver: Some("bridge".to_owned()),
            scope: Some("local".to_owned()),
            created: Some("2026-11-22T21:05:59.901446677+05:30".to_owned()),
            ipam: Some(Ipam {
                config: Some(vec![IpamConfig {
                    subnet: Some("172.22.0.0/16".to_owned()),
                    gateway: Some("172.22.0.1".to_owned()),
                    ..Default::default()
                }]),
                ..Default::default()
            }),
            labels: Some(HashMap::from([(
                COMPOSE_PROJECT_LABEL.to_owned(),
                "shop".to_owned(),
            )])),
            ..Default::default()
        })
        .expect("has an id");
        assert_eq!(network.short_id(), "ffffffffffff");
        assert_eq!(network.subnets, ["172.22.0.0/16"]);
        assert_eq!(network.gateways, ["172.22.0.1"]);
        assert_eq!(network.compose_project.as_deref(), Some("shop"));
        assert!(network.created.is_some());
        assert!(!network.is_built_in());
    }

    #[test]
    fn knows_the_built_in_networks() {
        let named = |name: &str| {
            Network::from_model(NetworkModel {
                name: Some(name.to_owned()),
                id: Some("1".to_owned()),
                ..Default::default()
            })
            .expect("has an id")
        };
        assert!(named("bridge").is_built_in());
        assert!(named("none").is_built_in());
        assert!(!named("bridge2").is_built_in());
        assert_eq!(Network::from_model(NetworkModel::default()), None);
    }

    /// Needs a running engine. Creates a labelled network, finds it in the
    /// list, and deletes it.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn lists_and_removes_a_network() {
        use bollard::models::NetworkCreateRequest;

        use crate::testing::TEST_LABEL;

        let engine = crate::testing::engine().await;
        let name = format!("tugboat-test-{}", std::process::id());
        let created = engine
            .docker
            .create_network(NetworkCreateRequest {
                name: name.clone(),
                labels: Some(HashMap::from([(TEST_LABEL.to_owned(), "true".to_owned())])),
                ..Default::default()
            })
            .await
            .expect("create a test network");

        let client = Client::new();
        let listed = list(&engine).await;
        let removed = client.remove_network(&created.id).await;
        let gone = client.remove_network(&created.id).await;

        let listed = listed.expect("list networks");
        let network = listed.iter().find(|n| n.name == name).expect("listed");
        assert_eq!(network.id, created.id);
        assert_eq!(network.driver, "bridge");
        assert!(!network.subnets.is_empty());
        removed.expect("remove the test network");
        gone.expect("removing it again is fine");
    }

    /// Needs a running engine. Creates labelled networks: an internal one
    /// with an IPv4 subnet and gateway, and one with an IPv6 subnet. It is
    /// refused a taken name and an overlapping subnet, and deletes them.
    #[tokio::test]
    #[ignore = "needs a running Docker Engine"]
    async fn creates_networks() {
        use crate::testing::TEST_LABEL;

        let engine = crate::testing::engine().await;
        let client = Client::new();
        let labels = || HashMap::from([(TEST_LABEL.to_owned(), "true".to_owned())]);
        let name = format!("tugboat-test-create-{}", std::process::id());
        let v4 = NewNetwork {
            name: name.clone(),
            subnet: Some(Subnet::parse("10.247.0.0/24").expect("subnet")),
            gateway: Some("10.247.0.254".parse().expect("gateway")),
            internal: true,
        };
        let v6 = NewNetwork {
            name: format!("{name}-v6"),
            subnet: Some(Subnet::parse("fd00:7b7b::/64").expect("subnet")),
            ..Default::default()
        };
        let overlapping = NewNetwork {
            name: format!("{name}-overlap"),
            subnet: Some(Subnet::parse("10.247.0.0/25").expect("subnet")),
            ..Default::default()
        };

        let created = client.create_labelled_network(&v4, labels()).await;
        let taken = client.create_labelled_network(&v4, labels()).await;
        let overlap = client.create_labelled_network(&overlapping, labels()).await;
        let created_v6 = client.create_labelled_network(&v6, labels()).await;
        let listed = list(&engine).await;
        for id in [&created, &overlap, &created_v6].into_iter().flatten() {
            let _ = client.remove_network(id).await;
        }

        created.expect("create the network");
        assert!(matches!(taken, Err(RequestError::Conflict(_))), "{taken:?}");
        assert!(overlap.is_err(), "{overlap:?}");
        created_v6.expect("create the IPv6 network");
        let listed = listed.expect("list networks");
        let network = listed.iter().find(|n| n.name == name).expect("listed");
        assert!(network.internal);
        assert_eq!(network.subnets, ["10.247.0.0/24"]);
        assert_eq!(network.gateways, ["10.247.0.254"]);
        let network_v6 = listed.iter().find(|n| n.name == v6.name).expect("listed");
        assert!(
            network_v6.subnets.iter().any(|s| s == "fd00:7b7b::/64"),
            "{network_v6:?}"
        );
    }
}
