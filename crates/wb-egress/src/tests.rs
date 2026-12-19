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
