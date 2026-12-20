//! 进程级网络字节计数器（严格仅统计 WorkBuddy 本进程收发，不含宿主机其他服务）。
//!
//! - 服务端入口（HTTP 控制面 / 推理网关 / Mobile TLS）通过中间件统计入站与出站字节；
//! - 上游客户端（代理隧道与直连 socket）通过 `CountingIo` 统计与上游节点的收发字节。

use std::sync::atomic::{AtomicU64, Ordering};

static RX_BYTES: AtomicU64 = AtomicU64::new(0);
static TX_BYTES: AtomicU64 = AtomicU64::new(0);

/// 累加本进程接收字节数（下行）。
#[inline]
pub fn record_rx(bytes: u64) {
    if bytes > 0 {
        RX_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

/// 累加本进程发送字节数（上行）。
#[inline]
pub fn record_tx(bytes: u64) {
    if bytes > 0 {
        TX_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

/// 读取当前累计 `(rx_bytes, tx_bytes)` 快照。
#[inline]
pub fn snapshot() -> (u64, u64) {
    (
        RX_BYTES.load(Ordering::Relaxed),
        TX_BYTES.load(Ordering::Relaxed),
    )
}
