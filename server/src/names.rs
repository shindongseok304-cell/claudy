//! 별명과 컴퓨터 이름. 설정 앱(machines.json)과 claudy-link(aliases.json, status.json)가 적어 둔 것을 읽기만 한다.

use serde_json::Value;

use crate::config::HostCfg;

/// 같은 계정의 기기로 가는 PC 면 그 기기의 공개 키와 거쳐 갈 PC 이름
fn link(h: &HostCfg) -> Option<(&str, &str)> {
    h.link.as_deref().map(|l| (l, h.link_via.as_deref().unwrap_or("")))
}

pub struct Names {
    machines: Value,
    aliases: Value,
    status: Value,
}

impl Names {
    pub fn load() -> Self {
        let base = crate::util::base_dir();
        let read = |p: &str| std::fs::read_to_string(base.join(p)).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).unwrap_or_default();
        Names { machines: read("machines.json"), aliases: read("link/aliases.json")["names"].take(), status: read("link/status.json") }
    }

    /// 아직 접속하지 않은 PC 는 비어 있다. 바로 붙는 온라인 PC 는 기기가 알린 이름을 쓴다
    pub fn computer(&self, h: &HostCfg) -> String {
        if let Some(m) = self.machines[&h.name]["machine"].as_str() {
            return m.to_string();
        }
        let Some((public, "")) = link(h) else { return String::new() };
        let devices = self.status["devices"].as_array();
        let d = devices.and_then(|a| a.iter().find(|d| d["public"] == public));
        d.and_then(|d| d["own"].as_str().filter(|o| !o.is_empty()).or(d["name"].as_str())).unwrap_or("").to_string()
    }

    pub fn alias(&self, h: &HostCfg) -> Option<&str> {
        let device = match link(h) {
            Some((public, "")) => self.aliases[public].as_str(),
            None if h.kind == "local" => self.status["public"].as_str().and_then(|p| self.aliases[p].as_str()),
            _ => None,
        };
        device.or_else(|| self.aliases[format!("pc:{}", self.computer(h).trim().to_lowercase())].as_str())
    }

    pub fn used(&self, h: &HostCfg) -> u64 {
        self.machines[&h.name]["used"].as_u64().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_covers_every_path_to_one_pc() {
        let host = |t: &str| -> HostCfg { toml::from_str(t).unwrap() };
        let (direct, via, other) = (
            host("name='DESKTOP-1'\nkind='ssh'\nhost='claudy-link'\nuser='claudy'\nlink='AAA'"),
            host("name='winpc'\nkind='ssh'\nhost='127.0.0.1'\nuser='oh'"),
            host("name='서버'\nkind='ssh'\nhost='x'\nuser='y'"),
        );
        let n = Names {
            machines: serde_json::json!({"winpc": {"machine": "Desktop-1", "used": 5}}),
            aliases: serde_json::json!({"pc:desktop-1": "사무실 PC"}),
            status: serde_json::json!({"devices": [{"public": "AAA", "name": "사무실 PC", "own": "DESKTOP-1"}]}),
        };
        assert_eq!((n.alias(&direct), n.alias(&via), n.alias(&other)), (Some("사무실 PC"), Some("사무실 PC"), None));
        assert_eq!((n.used(&direct), n.used(&via)), (0, 5));
    }
}
