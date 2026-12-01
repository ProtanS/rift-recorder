//! The League client lockfile: `name:pid:port:password:protocol` (recorder.py lcu() splits the same five fields).

use std::fmt;

#[derive(Clone, PartialEq, Eq)]
pub struct Lockfile {
    pub name: String,
    pub pid: u32,
    pub port: u16,
    pub password: String,
    pub protocol: String,
}

/// The password is never printed: it shows as `***`.
impl fmt::Debug for Lockfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Lockfile")
            .field("name", &self.name)
            .field("pid", &self.pid)
            .field("port", &self.port)
            .field("password", &"***")
            .field("protocol", &self.protocol)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Not exactly five colon-separated fields (recorder.py: `_, _, port, pw, proto = ...split(":")`).
    FieldCount(usize),
    Pid(String),
    Port(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::FieldCount(n) => write!(f, "lockfile has {n} fields, expected 5"),
            Error::Pid(s) => write!(f, "lockfile pid is not a number: {s}"),
            Error::Port(s) => write!(f, "lockfile port is not a number: {s}"),
        }
    }
}

impl std::error::Error for Error {}

/// Parses one lockfile. A trailing CR/LF is dropped (the file has no newline in practice; Python would keep it).
pub fn parse(text: &str) -> Result<Lockfile, Error> {
    let text = text.trim_end_matches(['\r', '\n']);
    let fields: Vec<&str> = text.split(':').collect();
    match fields.as_slice() {
        [name, pid, port, password, protocol] => Ok(Lockfile {
            name: name.to_string(),
            pid: pid.parse().map_err(|_| Error::Pid(pid.to_string()))?,
            port: port.parse().map_err(|_| Error::Port(port.to_string()))?,
            password: password.to_string(),
            protocol: protocol.to_string(),
        }),
        other => Err(Error::FieldCount(other.len())),
    }
}

/// Where the Riot installer puts League by default.
pub const DEFAULT_DIR: &str = r"C:\Riot Games\League of Legends";
/// The Riot Client's list of installed games (`associated_client`: install folder -> Riot Client exe).
pub const RIOT_INSTALLS: &str = r"C:\ProgramData\Riot Games\RiotClientInstalls.json";

/// League install folders named in RiotClientInstalls.json (keys of `associated_client` that mention League), with
/// Windows separators and no trailing separator. Bad JSON = none.
pub fn league_dirs_from_installs(json: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json.trim_start_matches('\u{feff}')) else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    if let Some(m) = v.get("associated_client").and_then(|m| m.as_object()) {
        for k in m.keys() {
            let d = k.replace('/', "\\").trim_end_matches('\\').to_string();
            if d.to_lowercase().contains("league") && !out.iter().any(|o| o.eq_ignore_ascii_case(&d)) {
                out.push(d);
            }
        }
    }
    out
}

/// Finds and parses the running client's lockfile. `setting` = settings `recording.leagueFolder` (when set, only that
/// folder is used); otherwise the default folder, then the folders RiotClientInstalls.json names (read only when the
/// default has no lockfile). `read` reads a file (None = missing), so this is tested without Windows.
pub fn find(setting: &str, read: &dyn Fn(&str) -> Option<String>) -> Option<Lockfile> {
    let in_dir = |d: &str| read(&format!("{}\\lockfile", d.trim_end_matches(['\\', '/']))).and_then(|t| parse(&t).ok());
    if !setting.trim().is_empty() {
        return in_dir(setting.trim());
    }
    if let Some(l) = in_dir(DEFAULT_DIR) {
        return Some(l);
    }
    let installs = read(RIOT_INSTALLS)?;
    league_dirs_from_installs(&installs).iter().find_map(|d| in_dir(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_lockfile_in_the_setting_default_or_riot_installs() {
        use std::collections::HashMap;
        let installs = r#"{"associated_client":{"D:/Games/Riot/League of Legends/":"D:/Games/Riot/Riot Client/RiotClientServices.exe","D:/Games/Riot/VALORANT/live/":"x"},"rc_default":"x"}"#;
        assert_eq!(league_dirs_from_installs(installs), vec![r"D:\Games\Riot\League of Legends".to_string()]);
        assert!(league_dirs_from_installs("not json").is_empty());
        let files = |m: Vec<(&str, &str)>| -> HashMap<String, String> { m.into_iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
        let run = |fs: &HashMap<String, String>, setting: &str| find(setting, &|p: &str| fs.get(p).cloned()).map(|l| l.port);
        // default folder
        let fs = files(vec![(r"C:\Riot Games\League of Legends\lockfile", "LeagueClient:1:1001:pw:https")]);
        assert_eq!(run(&fs, ""), Some(1001));
        // installed elsewhere: found through RiotClientInstalls.json
        let fs = files(vec![(RIOT_INSTALLS, installs), (r"D:\Games\Riot\League of Legends\lockfile", "LeagueClient:1:1002:pw:https")]);
        assert_eq!(run(&fs, ""), Some(1002));
        // the setting wins and is the only place looked at
        assert_eq!(run(&fs, r"D:\Games\Riot\League of Legends\"), Some(1002));
        assert_eq!(run(&fs, r"E:\Nope"), None);
        // client closed: no lockfile anywhere
        assert_eq!(run(&files(vec![(RIOT_INSTALLS, installs)]), ""), None);
    }

    // Fake values only (not the real password).
    const SAMPLE: &str = "LeagueClient:4242:50123:TEST-ONLY-PASSWORD:https";

    #[test]
    fn parses_five_fields() {
        let lf = parse(SAMPLE).unwrap();
        assert_eq!(lf.name, "LeagueClient");
        assert_eq!(lf.pid, 4242);
        assert_eq!(lf.port, 50123);
        assert_eq!(lf.password, "TEST-ONLY-PASSWORD");
        assert_eq!(lf.protocol, "https");
    }

    #[test]
    fn tolerates_trailing_newline() {
        assert_eq!(parse(&format!("{SAMPLE}\r\n")).unwrap(), parse(SAMPLE).unwrap());
    }

    #[test]
    fn rejects_wrong_field_count() {
        assert_eq!(parse("LeagueClient:4242:50123:https"), Err(Error::FieldCount(4)));
        assert_eq!(parse("a:1:2:b:c:d"), Err(Error::FieldCount(6)));
    }

    #[test]
    fn rejects_bad_port_and_pid() {
        assert!(matches!(parse("L:1:99999:pw:https"), Err(Error::Port(_))));
        assert!(matches!(parse("L:x:1:pw:https"), Err(Error::Pid(_))));
    }

    #[test]
    fn debug_hides_password() {
        let dbg = format!("{:?}", parse(SAMPLE).unwrap());
        assert!(dbg.contains("***"));
        assert!(!dbg.contains("TEST-ONLY-PASSWORD"));
    }

    #[test]
    fn handmade_lockfile_fixture() {
        let text = include_str!("../../../fixtures/raw/lockfile-handmade.txt");
        let lf = parse(text).unwrap();
        assert_eq!(lf.port, 50123);
        assert_eq!(lf.protocol, "https");
    }
}
