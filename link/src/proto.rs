//! 기기와 중개 서버가 주고받는 제어 메시지(JSON 한 줄).
//!
//! 이어 붙기 표(keep): Android 는 화면이 꺼져 있으면 구글 ID 토큰을 새로 받지 못한다. 한 번 로그인을 확인한 기기에
//! 중개 서버가 표를 주고, 그 기기 키로 다시 올 때 토큰 대신 받는다. 90일 뒤에는 다시 로그인한다.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeviceInfo {
    pub public: String,
    pub name: String,
    pub online: bool,
    #[serde(default)]
    pub last_seen: u64,
    /// 그 기기가 받겠다고 알린 서비스(참고용. 실제 판단은 받는 기기가 한다)
    #[serde(default)]
    pub offers: Vec<String>,
}

/// 이어 붙기 표의 머리. ID 토큰과 헷갈리지 않는다
pub const KEEP: &str = "keep:";

/// 기기 → 중개 서버
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum ToRelay {
    Hello { v: u32, token: String, public: String, name: String, #[serde(default)] offers: Vec<String>, /** 이어 붙기 표를 달라 */ #[serde(default)] keep: bool },
    /// ID 토큰이 만료되기 전에 새 토큰으로 갱신한다
    Auth { token: String },
    /// 내 이름이나 받는 서비스가 바뀌었다
    Update { name: String, #[serde(default)] offers: Vec<String> },
    Connect { rid: u64, to: String },
    /// 계정의 기기 목록에서 지운다(등록 해제). 그 키는 다시 등록할 수 없다
    Forget { public: String },
    Ping,
}

/// 중개 서버 → 기기
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum FromRelay {
    /// keep 은 달라고 한 기기에만 주는 이어 붙기 표. 다음부터 ID 토큰 대신 낸다
    Welcome { email: String, exp: u64, devices: Vec<DeviceInfo>, #[serde(default, skip_serializing_if = "String::is_empty")] keep: String },
    /// 이어 붙기 표가 끝났거나 맞지 않는다. 다시 로그인해야 한다
    KeepBad,
    Devices { devices: Vec<DeviceInfo> },
    /// 통로가 준비되었다. id 와 token 으로 자료 연결을 연다
    Chan { rid: u64, id: String, token: String, peer: String, initiator: bool },
    ConnectErr { rid: u64, msg: String },
    /// 이 기기는 등록 해제되었다
    Revoked,
    Error { msg: String },
    Pong,
}

/// 자료 연결의 첫 메시지
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Join {
    pub id: String,
    pub token: String,
}
