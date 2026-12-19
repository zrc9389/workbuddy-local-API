use serde::{Deserialize, Serialize};
use uuid::Uuid;
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subscription {
    pub id: Uuid,
    pub name: String,
    pub url: String,
    #[serde(default)]
    pub enabled: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeSpec {
    pub id: String,
    pub name: String,
    pub endpoint: String,
    #[serde(default)]
    pub official: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    pub uid: String,
    pub node_id: String,
    pub bound_at: i64,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelPolicy {
    pub model: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub context_override: Option<u32>,
    #[serde(default)]
    pub prompt_template: Option<String>,
    pub revision: u64,
}
