#![allow(dead_code, unused_imports, clippy::all)]
mod reality_auth;
mod reality_certificate_verify;
mod reality_cipher_suite;
mod reality_client;
mod reality_config;
mod reality_hello;
mod reality_mldsa;
mod reality_rustls_adapter;

pub use reality_cipher_suite::{CipherSuite, DEFAULT_CIPHER_SUITES};
pub use reality_client::RealityClientConfig;
pub use reality_config::{decode_public_key, decode_short_id};
pub(crate) use reality_config::parse_server_name;
pub use reality_mldsa::{VerifyKey as Mldsa65VerifyKey, decode_mldsa65_verify};
