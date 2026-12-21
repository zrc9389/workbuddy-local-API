use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    sync::Arc,
};

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

use crate::{EgressError, Result};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouteAddress {
    pub route_key: String,
    pub node_id: String,
    pub public_ip: IpAddr,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatrixReport {
    pub routes: Vec<RouteAddress>,
    pub same_ip: BTreeMap<String, Vec<String>>,
    pub same_subnet: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Default)]
pub struct EgressMatrix(Arc<RwLock<HashMap<String, RouteAddress>>>);

impl EgressMatrix {
    /// Store a manually obtained result only if its node still matches.
    pub fn record(
        &self,
        route_key: impl Into<String>,
        probed_node_id: &str,
        current_node_id: &str,
        public_ip: IpAddr,
    ) -> Result<bool> {
        if probed_node_id != current_node_id {
            return Ok(false);
        }
        if !crate::is_public_address(public_ip) || crate::is_fake_ip(public_ip) {
            return Err(EgressError::PrivateAddress(public_ip.to_string()));
        }
        let route_key = route_key.into();
        self.0.write().insert(
            route_key.clone(),
            RouteAddress {
                route_key,
                node_id: probed_node_id.to_owned(),
                public_ip,
            },
        );
        Ok(true)
    }

    pub fn remove(&self, route_key: &str) {
        self.0.write().remove(route_key);
    }

    pub fn report(&self) -> MatrixReport {
        let mut routes: Vec<_> = self.0.read().values().cloned().collect();
        routes.sort_by(|left, right| left.route_key.cmp(&right.route_key));
        let mut same_ip: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut same_subnet: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for route in &routes {
            same_ip
                .entry(format!("ip:{}", route.public_ip))
                .or_default()
                .push(route.route_key.clone());
            same_subnet
                .entry(subnet_key(route.public_ip))
                .or_default()
                .push(route.route_key.clone());
        }
        same_ip.retain(|_, routes| routes.len() > 1);
        same_subnet.retain(|_, routes| routes.len() > 1);
        MatrixReport {
            routes,
            same_ip,
            same_subnet,
        }
    }

    pub fn normalized_exit_key(&self, route_key: &str, node_id: &str) -> String {
        self.0
            .read()
            .get(route_key)
            .filter(|record| record.node_id == node_id)
            .map(|record| format!("ip:{}", record.public_ip))
            .unwrap_or_else(|| format!("node:{node_id}"))
    }
}

fn subnet_key(ip: IpAddr) -> String {
    let normalized = match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 => v4,
    };
    match normalized {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            format!("{a}.{b}.{c}.0/24")
        }
        IpAddr::V6(ip) => {
            let [a, b, c, d, _, _, _, _] = ip.segments();
            format!("{a:x}:{b:x}:{c:x}:{d:x}::/64")
        }
    }
}
