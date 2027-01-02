//! Claudy 기기 연결.
//!
//! 같은 구글 계정으로 로그인한 PC 끼리 주소 없이 서로 통로를 연다.
//! - 두 기기는 되도록 직접 잇는다(direct). 중개 서버(relay)는 서로의 주소를 알리는 데 쓰고, 직접 이을 수 없을 때만 통로를 맞붙인다. 내용은 보지 못한다
//! - 통로는 기기 키로 Noise XX 종단간 암호화를 한다. 같은 계정의 기기만 붙고, 사용자가 끊은 기기는 받지 않는다
//! - 구글 로그인은 「같은 계정의 기기 목록」을 얻는 데만 쓴다. 로그인만으로는 어떤 PC 도 제어할 수 없다
//! - 통로 위로는 받는 쪽이 허용한 서비스(ssh, 원격 화면)의 TCP 만 흐른다

pub mod agent;
pub mod direct;
pub mod httpmini;
pub mod idp;
pub mod noise;
pub mod oauth;
pub mod phone;
pub mod proto;
pub mod relay;
pub mod route;
pub mod secret;
#[cfg(feature = "shell")]
pub mod shell;
pub mod store;
pub mod util;

pub const PROTOCOL: u32 = 1;
