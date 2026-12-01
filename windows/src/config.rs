use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub fn config_dir() -> Option<PathBuf> {
    let appdata = env::var_os("APPDATA")?;
    Some(PathBuf::from(appdata).join("CURAJ_Connect"))
}

pub fn program_data_dir() -> PathBuf {
    let base = env::var_os("PROGRAMDATA").unwrap_or_else(|| "C:\\ProgramData".into());
    PathBuf::from(base).join("CURAJ_Connect")
}

pub fn config_file() -> Option<PathBuf> {
    Some(config_dir()?.join("config.json"))
}

pub fn load_credentials_from(path: Option<&Path>) -> Option<(String, String)> {
    let owned;
    let p = match path {
        Some(p) => p,
        None => {
            owned = config_file()?;
            &owned
        }
    };
    let text = fs::read_to_string(p).ok()?;
    let user = extract_json_string(&text, "username")?;
    let pass = extract_json_string(&text, "password")?;
    if user.is_empty() || pass.is_empty() {
        return None;
    }
    Some((user, pass))
}

pub fn save_credentials_to(path: &Path, user: &str, pass: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create config dir: {e}"))?;
    }
    let json = format!(
        "{{\n  \"username\": \"{}\",\n  \"password\": \"{}\"\n}}",
        escape_json(user),
        escape_json(pass)
    );
    fs::write(path, json).map_err(|e| format!("Failed to write config.json: {e}"))
}

pub fn save_credentials(user: &str, pass: &str) -> Result<(), String> {
    let path = config_file().ok_or_else(|| "APPDATA environment variable not set".to_string())?;
    save_credentials_to(&path, user, pass)
}

pub fn delete_credentials() -> Result<(), String> {
    if let Some(path) = config_file() {
        if path.exists() {
            fs::remove_file(path).map_err(|e| format!("Failed to remove config.json: {e}"))?;
        }
    }
    Ok(())
}

fn escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn extract_json_string(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let key_idx = text.find(&needle)?;
    let after_key = &text[key_idx + needle.len()..];
    let colon_idx = after_key.find(':')?;
    let after_colon = after_key[colon_idx + 1..].trim_start();
    if !after_colon.starts_with('"') {
        return None;
    }

    let mut out = String::new();
    let mut chars = after_colon[1..].chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => out.push(other),
            },
            other => out.push(other),
        }
    }
    None
}
