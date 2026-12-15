//! ATLink v0 核心配置、状态目录与无密钥状态快照（核心层，严禁引用前端/serve）。

pub(crate) mod away;
mod storage;

pub(crate) use storage::{
    AtlinkPolicy, AtlinkStatusSnapshot, DEFAULT_ATLINK_HUB_URL, clear_state_dir,
    default_machine_label, detail_level_as_str, load_identity_summary, parse_detail_level,
    state_dir_for_storage_root, validate_hub_url, validate_machine_label,
};

#[cfg(test)]
pub(crate) fn seed_bound_identity(
    state_dir: &std::path::Path,
    hub_url: &str,
) -> atlink_client::BoundIdentity {
    use atlink_client::{BoundIdentity, LocalLedger};
    use atlink_core::{
        AssuranceLevel, Ed25519KeyPair, RedactedSecret, TrustedKeyRing, TrustedOwnerKey,
    };
    use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STANDARD};
    let (pkcs8, _) = Ed25519KeyPair::generate().unwrap();
    let (_, owner_kp) = Ed25519KeyPair::generate().unwrap();
    let anchor = TrustedOwnerKey {
        key_id: owner_kp.public_key().default_key_id(),
        public_key: owner_kp.public_key(),
        assurance_level: AssuranceLevel::Aal1HubHosted,
    };
    let identity = BoundIdentity {
        hub_url: hub_url.to_owned(),
        discovery_url: format!("{hub_url}/link/v0/endpoint"),
        agent_id: "ag_test_clat".to_owned(),
        agent_token: Some(RedactedSecret::new("secret_agent_token_never_leak")),
        ledger_id: "led_test_clat".to_owned(),
        instance_id: "inst_test_clat".to_owned(),
        host_signing_pkcs8_base64: RedactedSecret::new(
            BASE64_STANDARD.encode(pkcs8.expose_bytes()),
        ),
        keyring: TrustedKeyRing::with_anchor(anchor),
    };
    identity.save_to_dir(state_dir).unwrap();
    let _ = LocalLedger::open(state_dir, "led_test_clat").unwrap();
    identity
}
