#![allow(dead_code, unused_imports, clippy::all)]
pub mod address;
pub mod async_stream;
pub mod buf_reader;
pub mod clock;
pub mod crypto;
pub mod prepend_stream;
pub mod reality;
pub mod salamander;
pub mod shadowsocks;
pub mod slide_buffer;
pub mod stream_reader;
pub mod sync_adapter;
pub mod util;
pub mod uuid_util;
pub mod vless;
pub mod vmess;
pub mod socket_policy {
    pub fn check_native_hostname() -> std::io::Result<()> {
        Ok(())
    }
}
pub mod control {
    pub mod flows {
        #[derive(Debug)]
        pub struct FlowEntry;
    }
    pub mod tracked_stream {
        use std::future::Future;
        pub async fn finish_shutdown<F: Future>(
            _a: Option<&super::flows::FlowEntry>,
            _b: Option<&super::flows::FlowEntry>,
            fut: F,
        ) -> F::Output {
            fut.await
        }
    }
}
