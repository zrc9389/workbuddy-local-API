# WorkBuddy SPAKE2 v2 互通规范（Android ↔ Rust）

- **协议版本**：`WBS2` / `WorkBuddy-SPAKE2-v2`
- **群**：NIST P-256（secp256r1）
- **口令**：服务端显示的 6 位数字配对码
- **确认**：HKDF-SHA256 + HMAC-SHA256 双向确认
- **通道绑定**：TLS 1.3 叶子证书 SPKI 的 SHA-256
- **失败策略**：3 次确认失败烧毁会话；烧毁后冷却 60 秒才允许新会话
- **实现基准**：`com.workbuddy.control.security.Spake2Math`
- **互通向量**：见第 9 节，Rust 服务端必须逐字节一致

本规范只使用标准 JCA/OpenSSL 原语与显式 P-256 点运算，不依赖任何私有扩展。

---

## 1. 常量

```text
p  = FFFFFFFF00000001000000000000000000000000FFFFFFFFFFFFFFFFFFFFFFFF
a  = p - 3
b  = 5AC635D8AA3A93E7B3EBBD55769886BC651D06B0CC53B0F63BCE3C3E27D2604B
n  = FFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551
Gx = 6B17D1F2E12C4247F8BCE6E563A440F277037D812DEB33A0F4A13945D898C296
Gy = 4FE342E2FE1A7F9B8EE7EB4A7C0F9E162BCE33576B315ECECBB6406837BF51F5
```

点用 SEC1 未压缩编码：`0x04 || X(32B, big-endian) || Y(32B, big-endian)`。

所有标量运算的结果对 `n` 取模。无穷远点记为 `O`，任何共享点/份额为 `O` 都必须立即中止协议。

---

## 2. 固定点 M / N（hash-to-curve）

`M` 与 `N` 不得由 `G` 的已知离散对数生成。双方执行同一套 try-and-increment：

```text
hash_to_curve(label):
  for counter = 0 .. 255:
    seed = SHA256( UTF8(label) || 0x00 || counter_as_one_byte )
    x = int(seed, big-endian) mod p
    rhs = x^3 + a*x + b mod p
    y = rhs^((p+1)/4) mod p
    if y^2 mod p != rhs:
      continue
    if y is odd:
      y = p - y              # 固定选偶数 Y，消除符号歧义
    return (x, y)
  abort
```

```text
M = hash_to_curve("WorkBuddy-SPAKE2-M-v2")
N = hash_to_curve("WorkBuddy-SPAKE2-N-v2")
```

参考值：

```text
M = 04c1c9c3ed101885e2ff00f20c4ba3dafd988733b24198489834ad5cd3f39ac84c560f9c8e9037b5e6d72f5a847307716830cfac2d70c850a91ad3a765f0011eda
N = 0400776dae3f550a33d06bba67df453e7e248fc15f59a04653270713624735e793de2974b9680aa70e702e30b51e6a38155977d876572e26051b3e40e7c7aafda2
```

---

## 3. 口令标量

```text
PRK  = HMAC-SHA256(key = UTF8(pairing_id), data = UTF8(code))
OKM  = HKDF-Expand(PRK, info = UTF8("WorkBuddy-SPAKE2-v2-password"), L = 48)
w    = (int(OKM, big-endian) mod (n - 1)) + 1
```

- `pairing_id`：服务端为本次配对生成的非空标识（建议 UUID）。
- `code`：严格 6 位 ASCII 数字 `^[0-9]{6}$`。
- `w ∈ [1, n-1]`，不会为 0。

---

## 4. 份额交换

客户端与服务端各自采样临时标量 `x, y ∈ [1, n-1]`：

```text
X = x*G + w*M
Y = y*G + w*N
```

`X` 由客户端在 `/pair/start` 上报，`Y` 由服务端在 `/pair/start` 响应中返回。双方必须验证对方份额是曲线上非无穷远点。

共享点：

```text
K_client = x * (Y - w*N) = x*y*G
K_server = y * (X - w*M) = x*y*G
```

若 `K` 为 `O`，中止。

---

## 5. 转录与通道绑定

`channel_binding` 是 TLS 1.3 连接叶子证书的 `SubjectPublicKeyInfo` DER 的 SHA-256（32 字节）：

```text
channel_binding = SHA256(leaf_certificate.public_key_spki_der)
```

双方必须使用同一条 TLS 1.3 连接完成 start/finish；Android 端强制 `ConnectionSpec.MODERN_TLS + TLSv1.3`，并在钉扎或系统 CA 校验后提取 SPKI。

转录哈希：

```text
transcript =
  "WBS2"                                   # 4 bytes
  || u16be(len(pairing_id)) || pairing_id
  || u16be(len(X))          || X
  || u16be(len(Y))          || Y
  || u16be(32)              || channel_binding

transcript_hash = SHA256(transcript)
```

长度前缀为 2 字节大端无符号整数。字段顺序不可调换。

---

## 6. 确认密钥

```text
OKM64 = HKDF-SHA256(
  IKM  = SEC1_uncompressed(K),
  salt = transcript_hash,
  info = UTF8("WorkBuddy-SPAKE2-v2-confirm"),
  L    = 64
)

client_key = OKM64[0..32)
server_key = OKM64[32..64)

client_confirm = HMAC-SHA256(client_key, transcript_hash || UTF8("client"))
server_confirm = HMAC-SHA256(server_key, transcript_hash || UTF8("server"))
```

- 客户端必须验证 `server_confirm`，失败即视为 1 次配对码错误。
- 服务端必须验证 `client_confirm`，失败同样计 1 次错误。
- 比较必须使用常量时间比较（`MessageDigest.isEqual` / Rust `subtle::ConstantTimeEq`）。

---

## 7. HTTP 接口

### 7.1 POST /api/v2/pair/start

请求：

```json
{
  "pairing_id": "wb-vector-001",
  "client_share": "base64url-no-padding(X)",
  "channel_binding": "base64url-no-padding(32-byte SHA-256)"
}
```

成功响应 `200`：

```json
{
  "server_share": "base64url-no-padding(Y)",
  "server_confirm": "base64url-no-padding(32-byte HMAC)",
  "expires_in": 60
}
```

服务端在生成 `Y` 时使用同一 `pairing_id` 与已登记 `code` 计算 `w`，并立即计算 `server_confirm`。若服务端尚未登记该 `pairing_id`，返回 `404`。

### 7.2 POST /api/v2/pair/finish

请求：

```json
{
  "pairing_id": "wb-vector-001",
  "client_confirm": "base64url-no-padding(32-byte HMAC)",
  "channel_binding": "base64url-no-padding(32-byte SHA-256)"
}
```

成功响应 `200`：

```json
{
  "token": "wbt_...",
  "account_label": "东京 · 主节点",
  "expires_at": 1799999999
}
```

服务端必须从同一条 TLS 连接/同一 `pairing_id` 会话中恢复 `X`、`Y`、`w` 与 `transcript_hash`，验证 `client_confirm` 后才签发 token。`channel_binding` 必须与 start 阶段一致。

### 7.3 错误码

| HTTP | 含义 | 字段 |
| --- | --- | --- |
| `401` | 确认失败，仍可重试 | `error`, `attempts_remaining` |
| `410` | 3 次失败，配对码已烧毁 | `error` |
| `429` | 冷却中 | `error`, `retry_after`（秒） |
| `404` | 未登记的 `pairing_id` | `error` |

---

## 8. 烧毁与冷却

服务端与 Android 客户端都维护同一策略：

1. 每次 `client_confirm` / `server_confirm` 不匹配，`failures += 1`。
2. `failures >= 3`：会话 `burned = true`，同时设置 `cooldown_until = now + 60s`。
3. 烧毁后该 `pairing_id` 永久拒绝；60 秒内拒绝创建任何新会话。
4. 冷却结束必须由用户显式开始新会话，并使用新的 `pairing_id`。
5. 成功配对清零失败计数并解除冷却。

Android 端类型：`PairingAttemptGuard`；服务端应持久化 `failures / burned / cooldown_until` 到配对会话表，避免进程重启绕过。

---

## 9. 互通测试向量

固定输入：

```text
pairing_id = "wb-vector-001"
code       = "246810"
x          = 1
y          = 2
channel_binding = 00 01 02 ... 1f
```

期望值（hex）：

```text
X  = 04661314135dc62c741bdb8489634c961c05a1ebec565ec2df00a8844aca9d24283db11ef830a780d7329a6747b850537275b2dc9f684c7aff4f9a9efde7c5b58c
Y  = 0499d4e9d82e66c819d05c6ec1e163989b6b453197df73be50fd48c1537242d9b2e9af351549f58b8c93e33e1de97401b1645c1e871ab603f863531d57f177e073
w  = 3d01b39ff015238b2829accb0aefc0fd127b861b33193edeadcf7baf39fdd178
K  = 047cf27b188d034f7e8a52380304b51ac3c08969e277f21b35a60b48fc4766997807775510db8ed040293d9ac69f7430dbba7dade63ce982299e04b79d227873d1
TH = 126735e4f4a6a48db8ccc3f007322685ae0d08985b402ab72b5361e2bf3089e4
CC = 5cdef4edcf7b069262223a0bde49bfd659c1eae9d4155457915256a9bfc245aa
SC = 214b0da315d44d746c470eb91109267e4f14453cf59cb6b9b18d5cbe323393ca
```

对应 Android 单测：`Spake2MathTest.matchesThePublishedRustInteropVector`。

---

## 10. Rust 伪代码（p256 crate）

```rust
use p256::{ProjectivePoint, Scalar, EncodedPoint};
use sha2::{Sha256, Digest};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};

fn hash_to_curve(label: &str) -> ProjectivePoint {
    for counter in 0u8..=255 {
        let mut h = Sha256::new();
        h.update(label.as_bytes());
        h.update([0u8]);
        h.update([counter]);
        let digest = h.finalize();
        let x = Scalar::from_repr(digest.into()); // 需按规范将 32B 解释为 mod p 的坐标
        // 用 p256 的 from_encoded_point 验证 y^2 = x^3 + ax + b；
        // 若不可解则继续；解出 y 后固定偶数 Y。
        // 生产实现建议直接使用 p256::AffinePoint::decompress + 符号归一。
        todo!("按第 2 节逐字节实现；测试向量必须匹配");
    }
    panic!("hash-to-curve exhausted")
}

fn password_scalar(code: &str, pairing_id: &str) -> Scalar {
    let hk = Hkdf::<Sha256>::new(Some(pairing_id.as_bytes()), code.as_bytes());
    let mut okm = [0u8; 48];
    hk.expand(b"WorkBuddy-SPAKE2-v2-password", &mut okm).unwrap();
    // (int(okm) mod (n-1)) + 1，使用 p256::Scalar::from_repr 处理 32B 大端；
    // 48B 先按大端整数取模，再转 Scalar。
    todo!()
}

fn transcript(pairing_id: &str, x: &[u8], y: &[u8], cb: &[u8]) -> Vec<u8> {
    let mut out = b"WBS2".to_vec();
    for field in [pairing_id.as_bytes(), x, y, cb] {
        out.extend_from_slice(&(field.len() as u16).to_be_bytes());
        out.extend_from_slice(field);
    }
    out
}
```

关键注意：

- `M`/`N` 必须使用第 2 节的偶数 Y 规则，不能用随机点替代。
- `K` 使用 SEC1 未压缩 65 字节作为 HKDF IKM，不能只取 X 坐标。
- `transcript_hash` 同时作为 HKDF salt 和 HMAC 前缀。
- 任何字段长度超过 65535 直接拒绝。

---

## 11. Android 端入口

- `security/Spake2PairingClient.kt`
  - `P256`：点运算、编码、hash-to-curve。
  - `Spake2Math`：`clientStart/clientFinish/serverStart/serverFinish`。
  - `PairingAttemptGuard`：3 次烧毁 + 60s 冷却。
  - `Spake2PairingClient`：对接 `/api/v2/pair/start` 与 `/api/v2/pair/finish`。
- `network/WorkBuddyApiClient.kt`
  - TLS 1.3 + SPKI 钉扎；系统 CA 模式通过探测 `/api/v2/ping` 捕获 SPKI。
  - 配对成功后 token 写入 `KeystoreTokenStore`。
- `settings` 只保留 6 位码入口，二维码与 `CAMERA` 权限已删除。
