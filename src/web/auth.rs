//! "Sign in through Steam" (OpenID 2.0) and sessions.

use crate::control::lock;
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Tests can replace it at build time.
pub const STEAM: &str = match option_env!("ASTRO_TEST_OPENID") {
    Some(url) => url,
    None => "https://steamcommunity.com/openid/login",
};
const NS: &str = "http://specs.openid.net/auth/2.0";
const SELECT: &str = "http://specs.openid.net/auth/2.0/identifier_select";
const SESSION_LIFE: Duration = Duration::from_secs(7 * 24 * 3600);
const MAX_SESSIONS: usize = 100;

pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn return_to(base: &str, state: &str) -> String {
    format!("{base}/auth?state={state}")
}

pub fn login_url(base: &str, state: &str) -> String {
    let query: Vec<_> = [
        ("openid.ns", NS),
        ("openid.mode", "checkid_setup"),
        ("openid.claimed_id", SELECT),
        ("openid.identity", SELECT),
        ("openid.realm", base),
        ("openid.return_to", &return_to(base, state)),
    ]
    .iter()
    .map(|(k, v)| format!("{k}={}", encode(v)))
    .collect();
    format!("{STEAM}?{}", query.join("&"))
}

/// Check Steam's answer and return the SteamID. `confirm` asks Steam whether the
/// answer is genuine.
pub fn verify(
    base: &str,
    cookie_state: &str,
    params: &[(String, String)],
    confirm: impl FnOnce(&[(String, String)]) -> Result<String, String>,
) -> Result<String, String> {
    let mut map = HashMap::new();
    for (k, v) in params {
        if map.insert(k.as_str(), v.as_str()).is_some() {
            return Err(format!("repeated parameter {k}"));
        }
    }
    let get = |k: &str| map.get(k).copied().unwrap_or("");
    if cookie_state.is_empty() || get("state") != cookie_state {
        return Err("this login was not started in this browser".into());
    }
    if get("openid.ns") != NS || get("openid.mode") != "id_res" || get("openid.op_endpoint") != STEAM {
        return Err("login was cancelled or did not come from Steam".into());
    }
    if get("openid.return_to") != return_to(base, cookie_state) {
        return Err("login was meant for another site".into());
    }
    let signed: Vec<_> = get("openid.signed").split(',').collect();
    for field in ["op_endpoint", "claimed_id", "identity", "return_to", "response_nonce", "assoc_handle"] {
        if !signed.contains(&field) {
            return Err(format!("{field} is not signed"));
        }
    }
    let id = get("openid.claimed_id")
        .strip_prefix("https://steamcommunity.com/openid/id/")
        .filter(|id| is_steam_id(id))
        .ok_or("unexpected identity")?;
    if get("openid.identity") != get("openid.claimed_id") {
        return Err("identities differ".into());
    }

    let form: Vec<_> = params
        .iter()
        .filter(|(k, _)| k.starts_with("openid."))
        .map(|(k, v)| (k.clone(), if k == "openid.mode" { "check_authentication".into() } else { v.clone() }))
        .collect();
    let answer = confirm(&form)?;
    if !answer.lines().any(|l| l.trim() == "is_valid:true") {
        return Err("Steam did not confirm the login".into());
    }
    Ok(id.to_owned())
}

pub fn is_steam_id(id: &str) -> bool {
    id.len() == 17 && id.starts_with("7656") && id.bytes().all(|b| b.is_ascii_digit())
}

pub fn ask_steam(form: &[(String, String)]) -> Result<String, String> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).max_redirects(0).build().into();
    agent
        .post(STEAM)
        .send_form(form.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .and_then(|mut r| r.body_mut().with_config().limit(16 * 1024).read_to_string())
        .map_err(|e| format!("cannot reach Steam: {e}"))
}

#[derive(Default)]
pub struct Sessions(Mutex<HashMap<String, (String, Instant)>>);

impl Sessions {
    pub fn create(&self, steam_id: &str) -> std::io::Result<String> {
        let token = crate::sys::random_hex(32)?;
        let mut map = lock(&self.0);
        map.retain(|_, (_, since)| since.elapsed() < SESSION_LIFE);
        if map.len() >= MAX_SESSIONS
            && let Some(oldest) = map.iter().min_by_key(|(_, (_, since))| *since).map(|(t, _)| t.clone())
        {
            map.remove(&oldest);
        }
        map.insert(token.clone(), (steam_id.to_owned(), Instant::now()));
        Ok(token)
    }

    pub fn user(&self, token: &str) -> Option<String> {
        lock(&self.0).get(token).filter(|(_, since)| since.elapsed() < SESSION_LIFE).map(|(id, _)| id.clone())
    }

    pub fn remove(&self, token: &str) {
        lock(&self.0).remove(token);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const BASE: &str = "https://panel.example";
    const ID: &str = "76561190000000001";

    pub fn answer(base: &str, state: &str, id: &str) -> Vec<(String, String)> {
        let claimed = format!("https://steamcommunity.com/openid/id/{id}");
        [
            ("state", state),
            ("openid.ns", NS),
            ("openid.mode", "id_res"),
            ("openid.op_endpoint", STEAM),
            ("openid.claimed_id", &claimed),
            ("openid.identity", &claimed),
            ("openid.return_to", &return_to(base, state)),
            ("openid.response_nonce", "n"),
            ("openid.assoc_handle", "h"),
            ("openid.signed", "signed,op_endpoint,claimed_id,identity,return_to,response_nonce,assoc_handle"),
            ("openid.sig", "s"),
        ]
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .to_vec()
    }

    fn yes(_: &[(String, String)]) -> Result<String, String> {
        Ok("ns:http://specs.openid.net/auth/2.0\nis_valid:true\n".into())
    }

    #[test]
    fn accepts_a_confirmed_login() {
        let id = verify(BASE, "st", &answer(BASE, "st", ID), |form| {
            assert!(form.iter().all(|(k, _)| k != "state"));
            assert!(form.contains(&("openid.mode".into(), "check_authentication".into())));
            yes(form)
        });
        assert_eq!(id.unwrap(), ID);
    }

    #[test]
    fn rejects_forged_logins() {
        let never =
            |_: &[(String, String)]| -> Result<String, String> { panic!("must be rejected before asking Steam") };
        assert!(verify(BASE, "other", &answer(BASE, "st", ID), never).is_err());
        assert!(verify(BASE, "", &answer(BASE, "", ID), never).is_err());
        // An answer Steam gave to another site.
        let mut stolen = answer("https://evil.example", "st", ID);
        assert!(verify(BASE, "st", &stolen, never).is_err());
        stolen.push(("openid.return_to".into(), return_to(BASE, "st")));
        assert!(verify(BASE, "st", &stolen, never).is_err());

        for (key, value) in [
            ("openid.op_endpoint", "https://evil.example/openid"),
            ("openid.mode", "cancel"),
            ("openid.signed", "op_endpoint,identity,return_to,response_nonce,assoc_handle"),
            ("openid.claimed_id", "https://evil.example/openid/id/76561190000000001"),
            ("openid.claimed_id", "https://steamcommunity.com/openid/id/76561190000000001/x"),
            ("openid.identity", "https://steamcommunity.com/openid/id/76561190000000002"),
        ] {
            let mut a = answer(BASE, "st", ID);
            a.iter_mut().find(|(k, _)| k == key).unwrap().1 = value.into();
            assert!(verify(BASE, "st", &a, never).is_err(), "{key}={value}");
        }

        for reply in ["is_valid:false\n", "", "xis_valid:true"] {
            assert!(verify(BASE, "st", &answer(BASE, "st", ID), |_| Ok(reply.into())).is_err());
        }
        assert!(verify(BASE, "st", &answer(BASE, "st", ID), |_| Err("down".into())).is_err());
    }

    #[test]
    fn sessions_end_on_logout() {
        let s = Sessions::default();
        let token = s.create(ID).unwrap();
        assert_eq!(s.user(&token).as_deref(), Some(ID));
        s.remove(&token);
        assert_eq!(s.user(&token), None);
        assert_eq!(s.user(""), None);
    }

    #[test]
    #[ignore = "needs the internet"]
    fn steam_refuses_a_made_up_login() {
        let error = verify(BASE, "st", &answer(BASE, "st", ID), ask_steam).unwrap_err();
        assert_eq!(error, "Steam did not confirm the login");
    }
}
