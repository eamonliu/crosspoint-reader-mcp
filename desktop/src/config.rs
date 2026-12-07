use crate::i18n::{Language, Text};
use crosspoint_desktop_status::{
    Device, LEGACY_STATUS_ENV, Reachability, STATUS_ENV, label, private_dir, write_json,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read},
    net::{Ipv4Addr, SocketAddrV4},
    path::{Path, PathBuf},
};
use tauri::{AppHandle, Manager};

pub const NAME: &str = "CrossPoint MCP";
// The data directory and login registration use the original name as a persistent key.
pub const LEGACY_APP_NAME: &str = "CrossPoint Reader";
const MCP: &str = "crosspoint-reader-mcp";
const ADDRESS_ENV: &str = "CROSSPIONT_WIFI_ADDRESS";

#[derive(Clone)]
pub struct Paths {
    pub uploads: PathBuf,
    pub exports: PathBuf,
    pub runtime: PathBuf,
    pub preferences: PathBuf,
}

impl Paths {
    pub fn new(app: &AppHandle) -> tauri::Result<Self> {
        let root = app.path().local_data_dir()?.join(LEGACY_APP_NAME);
        Ok(Self {
            uploads: root.join("uploads"),
            exports: root.join("exports"),
            runtime: root.join("runtime"),
            preferences: root.join("preferences.json"),
        })
    }

    pub fn prepare(&self) -> io::Result<()> {
        private_dir(&self.runtime)?;
        private_dir(&self.uploads)?;
        private_dir(&self.exports)
    }

    pub fn last_reader(&self) -> Option<Device> {
        let mut bytes = Vec::new();
        fs::File::open(self.runtime.join("last-reader.json"))
            .ok()?
            .take(1025)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > 1024 {
            return None;
        }
        let mut device: Device = serde_json::from_slice(&bytes).ok()?;
        if device.reachability != Reachability::Reachable {
            return None;
        }
        device.label = device.label.as_deref().and_then(label);
        device.short_id = device
            .short_id
            .take()
            .filter(|id| id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit()));
        Some(device)
    }

    pub fn remember_reader(&self, device: &Device) -> io::Result<()> {
        write_json(&self.runtime.join("last-reader.json"), device)
    }

    pub fn env(&self, prefs: &Preferences) -> BTreeMap<&'static str, String> {
        let mut env = BTreeMap::from([
            ("CROSSPIONT_TRANSPORT", "wifi".to_owned()),
            (
                "CROSSPIONT_UPLOAD_ROOTS",
                self.uploads.to_string_lossy().into_owned(),
            ),
            (
                "CROSSPIONT_EXPORT_ROOT",
                self.exports.to_string_lossy().into_owned(),
            ),
            (STATUS_ENV, self.runtime.to_string_lossy().into_owned()),
        ]);
        if let Some(address) = &prefs.address {
            env.insert(ADDRESS_ENV, address.clone());
        }
        env
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Preferences {
    pub first_launch_seen: bool,
    pub language: Language,
    pub address: Option<String>,
}

impl Preferences {
    pub fn read(path: &Path) -> Self {
        let mut prefs: Self = fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        prefs.address = prefs.address.as_deref().and_then(parse_address);
        prefs
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        write_json(path, self)
    }
}

pub fn parse_address(input: &str) -> Option<String> {
    let input = input.trim();
    if let Ok(ip) = input.parse::<Ipv4Addr>() {
        return Some(ip.to_string());
    }
    let address: SocketAddrV4 = input.parse().ok()?;
    (address.port() != 0).then(|| address.to_string())
}

pub fn program(for_client_config: bool) -> Result<PathBuf, Text> {
    let exe = std::env::current_exe().map_err(|_| Text::ProgramLocationUnknown)?;
    if for_client_config
        && cfg!(target_os = "macos")
        && (exe.starts_with("/Volumes")
            || exe
                .components()
                .any(|part| part.as_os_str() == "AppTranslocation"))
    {
        return Err(Text::InstallBeforeCopying);
    }
    let helper = exe.with_file_name(format!("{MCP}{}", std::env::consts::EXE_SUFFIX));
    let Ok(metadata) = fs::metadata(&helper) else {
        return Err(Text::HelperMissing);
    };
    if !metadata.is_file() {
        return Err(Text::HelperInvalid);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(Text::HelperNotExecutable);
        }
    }
    if helper.to_str().is_none() {
        return Err(Text::HelperPathEncoding);
    }
    Ok(helper)
}

pub fn client_config(id: &str, program: &Path, paths: &Paths, preferences: &Preferences) -> String {
    let env = paths.env(preferences);
    let payload: Value = match id {
        "config-claude" => json!({"mcpServers":{MCP:{"command":program,"env":env}}}),
        "config-vscode" => json!({"servers":{MCP:{"type":"stdio","command":program,"env":env}}}),
        _ => {
            let env = env
                .iter()
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>();
            let command = program.to_string_lossy();
            let env = env.join("\n");
            return (preferences.language.phrases().stdio_config)(&command, &env);
        }
    };
    serde_json::to_string_pretty(&payload).expect("Unicode MCP program path")
}

pub fn probe_env(command: &mut tokio::process::Command, paths: &Paths, prefs: &Preferences) {
    for key in [
        STATUS_ENV,
        LEGACY_STATUS_ENV,
        ADDRESS_ENV,
        "CPLINK_WIFI_ADDRESS",
        "CROSSPIONT_STATE_DIR",
        "CPLINK_STATE_DIR",
    ] {
        command.env_remove(key);
    }
    command.envs(
        paths
            .env(prefs)
            .into_iter()
            .filter(|(key, _)| *key != STATUS_ENV),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_preferences_default_to_english_and_saved_choices_survive_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("preferences.json");
        fs::write(
            &path,
            r#"{"first_launch_seen":true,"address":"192.168.1.5"}"#,
        )
        .unwrap();
        let mut preferences = Preferences::read(&path);
        assert_eq!(preferences.language, Language::English);
        assert!(preferences.first_launch_seen);

        let locales = ["en", "zh-CN", "fr", "de", "it", "es", "ja", "ko"];
        for (language, locale) in Language::ALL.into_iter().zip(locales) {
            let (id, _) = language.menu_option();
            assert_eq!(Language::from_menu_id(id), Some(language));
            preferences.language = Language::from_menu_id(id).unwrap();
            preferences.save(&path).unwrap();

            let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["language"], locale);

            let restored = Preferences::read(&path);
            assert_eq!(restored.language, language);
            assert!(restored.first_launch_seen);
            assert_eq!(restored.address.as_deref(), Some("192.168.1.5"));
        }

        let unknown: Preferences =
            serde_json::from_str(r#"{"language":"xx","address":"192.168.1.5"}"#).unwrap();
        assert_eq!(unknown.language, Language::English);
        assert_eq!(unknown.address.as_deref(), Some("192.168.1.5"));
    }

    #[test]
    fn formats_host_configuration_and_validates_manual_ipv4() {
        let program = Path::new(r"C:\应用程序\CrossPoint MCP\crosspoint-reader-mcp.exe");
        let paths = Paths {
            uploads: r"C:\本地数据\CrossPoint Reader\uploads".into(),
            exports: r"C:\本地数据\CrossPoint Reader\exports".into(),
            runtime: r"C:\本地数据\CrossPoint Reader\runtime".into(),
            preferences: "unused".into(),
        };
        let prefs = Preferences {
            address: parse_address(" 192.168.1.5:8080 "),
            ..Preferences::default()
        };
        for (format, key) in [
            ("config-claude", "mcpServers"),
            ("config-vscode", "servers"),
        ] {
            let config: Value =
                serde_json::from_str(&client_config(format, program, &paths, &prefs)).unwrap();
            let entry = &config[key][MCP];
            assert_eq!(entry["command"], program.to_str().unwrap());
            assert!(entry.get("args").is_none());
            assert_eq!(entry["env"][STATUS_ENV], paths.runtime.to_str().unwrap());
            assert_eq!(entry["env"][ADDRESS_ENV], "192.168.1.5:8080");
            assert!(entry["env"].get("CROSSPIONT_STATE_DIR").is_none());
            assert_eq!(entry["type"] == "stdio", key == "servers");
        }
        let original = client_config("config-claude", program, &paths, &prefs);
        let headings = [
            "Command",
            "命令",
            "Commande",
            "Befehl",
            "Comando",
            "Comando",
            "コマンド",
            "명령",
        ];
        for (language, heading) in Language::ALL.into_iter().zip(headings) {
            let translated = Preferences {
                language,
                ..prefs.clone()
            };
            assert_eq!(
                original,
                client_config("config-claude", program, &paths, &translated)
            );
            let form = client_config("config-other", program, &paths, &translated);
            assert_eq!(form.lines().next(), Some(heading));
            assert!(form.contains(program.to_str().unwrap()));
            assert!(form.contains("CROSSPIONT_WIFI_ADDRESS=192.168.1.5:8080"));
        }
        for bad in [
            "http://192.168.1.5",
            "256.1.1.5",
            "192.168.1.5:0",
            "192.168.1.5:65536",
            "[::1]",
            "reader.local",
        ] {
            assert!(parse_address(bad).is_none(), "{bad}");
        }
    }
}
