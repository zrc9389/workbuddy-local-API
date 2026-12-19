use super::*;

#[test]
fn target_roundtrip_and_fake_ip() {
    let target = TargetAddr::parse("[::1]:443").expect("valid target");
    assert_eq!(target.authority(), "[::1]:443");
    assert!(is_fake_ip("198.18.0.1".parse().expect("valid ip")));
}

#[test]
fn matrix_groups_public_routes() {
    let matrix = EgressMatrix::default();
    assert!(
        matrix
            .record("a", "n1", "n1", "8.8.8.1".parse().expect("ip"))
            .expect("record")
    );
    assert!(
        matrix
            .record("b", "n2", "n2", "8.8.8.2".parse().expect("ip"))
            .expect("record")
    );
    assert_eq!(matrix.report().same_subnet.len(), 1);
}

#[tokio::test]
async fn egress_guard_isolates_distinct_keys_and_serializes_same_key() {
    let guard = EgressGuard::new(GuardConfig {
        same_uid_jitter_min: std::time::Duration::ZERO,
        same_uid_jitter_extra_max: std::time::Duration::ZERO,
        min_switch_gap: std::time::Duration::from_millis(80),
        acquire_timeout: std::time::Duration::from_secs(2),
    });

    // Different egress keys must NOT block each other.
    let p_a = guard.acquire_for("node-a", "uid-1").await.unwrap();
    let started = std::time::Instant::now();
    let p_b = guard.acquire_for("node-b", "uid-2").await.unwrap();
    assert!(started.elapsed() < std::time::Duration::from_millis(50));
    drop(p_b);

    // Same egress key with different UID must wait for release + min_switch_gap.
    let guard_same = guard.clone();
    let releaser = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        drop(p_a);
    });
    let t0 = std::time::Instant::now();
    let _p_a2 = guard_same.acquire_for("node-a", "uid-2").await.unwrap();
    let elapsed = t0.elapsed();
    releaser.await.unwrap();
    assert!(
        elapsed >= std::time::Duration::from_millis(85),
        "expected >=85ms wait on shared egress key, got {elapsed:?}"
    );
}

#[test]
fn parses_clash_inline_flow_and_base64_uris_gracefully() {
    let yaml = r#"
mixed-port: 7890
proxies:
  - { name: '🇸🇬 新加坡01', type: vless, server: sg.example.com, port: 443, uuid: 11111111-1111-1111-1111-111111111111, network: tcp, tls: true, flow: xtls-rprx-vision, servername: www.bing.com, reality-opts: { public-key: 'abcDEF123', short-id: '01ab' } }
  - { name: '🇺🇸 美国WS', type: vless, server: us.example.com, port: 443, uuid: 22222222-2222-2222-2222-222222222222, network: ws, tls: true, servername: cdn.example.com, ws-opts: { path: '/ws?ed=2048', headers: { Host: 'ws.example.com' } } }
  - { name: '🇯🇵 日本HY2', type: hysteria2, server: jp.example.com, port: 8443, password: 'p:w', sni: jp.example.com, skip-cert-verify: true, mport: 20000-30000 }
  - { name: '🇭🇰 香港Trojan', type: trojan, server: hk.example.com, port: 443, password: 'secret', sni: hk.example.com, network: ws, ws-opts: { path: '/t', headers: { Host: 'th.example.com' } } }
  - { name: '🇹🇼 台湾SS', type: ss, server: tw.example.com, port: 8388, cipher: aes-128-gcm, password: 'sspw' }
  - { name: '✅官网续费', type: vless, server: 127.0.0.1, port: 443, uuid: bad }
"#;
    let parsed = parse_subscription("sub-test", yaml).expect("clash yaml parse");
    assert_eq!(parsed.nodes.len(), 5);
    assert!(parsed.nodes[0].endpoint.contains("security=reality"));
    assert!(parsed.nodes[0].endpoint.contains("pbk=abcDEF123"));
    assert!(parsed.nodes[1].endpoint.contains("type=ws"));
    assert!(parsed.nodes[1].endpoint.contains("host=ws.example.com"));
    assert!(parsed.nodes[2].endpoint.starts_with("hysteria2://"));
    assert!(parsed.nodes[2].endpoint.contains("insecure=1"));
    assert!(parsed.nodes[3].endpoint.starts_with("trojan://"));
    assert!(parsed.nodes[4].endpoint.starts_with("ss://"));

    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let uri_list = "vless://11111111-1111-1111-1111-111111111111@hk.example.com:443?security=reality&pbk=pk#HK%20Node\nhy2://pass@us.example.com:8443?sni=us.example.com#US\n";
    let b64 = STANDARD.encode(uri_list.as_bytes());
    let parsed_uri = parse_subscription("sub-b64", &b64).expect("b64 uri parse");
    assert_eq!(parsed_uri.nodes.len(), 2);
    assert_eq!(parsed_uri.nodes[0].name, "HK Node");
    assert!(!parsed_uri.nodes[0].endpoint.contains('#'));
}
