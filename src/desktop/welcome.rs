//! The first opening: what the window asks when narsil is not set up. The
//! questions are those of `narsil setup`, and so is what is done with the
//! answers (`crate::setup`). The page holds the answers until the last of them
//! is given: nothing is written before `setup_keep`, so a window closed halfway
//! leaves nothing behind.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use tauri::{AppHandle, State};

use super::{Desk, native, said};
use crate::config::{Config, Credentials, Paths, ProviderConfig, write_default_guidance};
use crate::obsidian::Vault;
use crate::provider::{self, Provider};
use crate::setup::{self, PRESETS, Preset};

/// Where a server on this machine listens unless told otherwise.
const LOCAL: &[(&str, &str)] = &[
    ("llama.cpp", "http://127.0.0.1:8080/v1"),
    ("Ollama", "http://127.0.0.1:11434/v1"),
    ("LM Studio", "http://127.0.0.1:1234/v1"),
    ("vLLM", "http://127.0.0.1:8000/v1"),
];

/// What the page has been told so far. It holds a key, so it is never printed: no `Debug`.
#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct Answers {
    provider: String,
    base_url: String,
    /// Typed. Empty: the one in the environment, if there is one.
    key: String,
    /// Keep a copy of the key found in the environment.
    copy_key: bool,
    model: String,
    /// The model's context window in tokens, for a server that does not say.
    window: i64,
    mode: String,
    sudo: bool,
    vault: String,
}

/// How a backend is shown: its name, a line about it, and where its keys are made.
fn shown(p: &Preset) -> (&'static str, &'static str, &'static str) {
    match p.key {
        "anthropic" => ("Anthropic", "Claude models", "https://console.anthropic.com/settings/keys"),
        "openai" => ("OpenAI", "GPT models", "https://platform.openai.com/api-keys"),
        "gemini" => ("Google Gemini", "Gemini models", "https://aistudio.google.com/apikey"),
        "openrouter" => ("OpenRouter", "Many models, one key", "https://openrouter.ai/keys"),
        "deepseek" => ("DeepSeek", "DeepSeek models", "https://platform.deepseek.com/api_keys"),
        "mistral" => ("Mistral", "Mistral models", "https://console.mistral.ai/api-keys"),
        "groq" => ("Groq", "Open models, hosted", "https://console.groq.com/keys"),
        "xai" => ("xAI", "Grok models", "https://console.x.ai"),
        "local" => ("Local server", "llama.cpp, Ollama, LM Studio, vLLM", ""),
        "custom" => ("Another endpoint", "Anything OpenAI-compatible", ""),
        _ => (p.label, "", ""),
    }
}

fn in_env(name: &str) -> Option<String> {
    // (Asking for a variable with no name is an error on some systems.)
    if name.is_empty() {
        return None;
    }
    std::env::var(name).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// What there is to ask, and what is known already. Null when narsil is set up, unless it
/// is asked `again` (/setup): then what was answered before is what is offered.
pub(super) async fn questions(desk: &Desk, again: bool) -> Result<Value> {
    let cfg = Config::load(&desk.paths)?;
    let again = again && cfg.is_configured();
    if cfg.is_configured() && !again {
        return Ok(Value::Null);
    }
    let kept = Credentials::load(&desk.paths);
    // The backend in use, if it is one the page can show, and the model of it.
    let (provider, model) = crate::config::split_model_ref(&cfg.model.default);
    let provider = if again && PRESETS.iter().any(|p| p.key == provider && p.key != "mock") { provider } else { "" };
    let current = cfg.obsidian.vault.trim().to_string();
    // A vault on a drive that does not answer is waited for off the thread that draws.
    let vaults = tauri::async_runtime::spawn_blocking(move || {
        let mut all: Vec<String> = crate::obsidian::known_vaults().iter().map(|v| v.to_string_lossy().into_owned()).collect();
        if !current.is_empty() && !all.contains(&current) {
            all.insert(0, current);
        }
        all.into_iter().map(|path| json!({ "there": Vault::present(&crate::util::expand_tilde(&path)), "path": path })).collect::<Vec<_>>()
    })
    .await?;
    Ok(json!({
        "backends": PRESETS.iter().filter(|p| p.key != "mock").map(|p| {
            let (name, about, keys_at) = shown(p);
            json!({
                "key": p.key,
                "name": name,
                "about": about,
                "keys_at": keys_at,
                "base_url": p.base_url,
                "needs_key": p.needs_key(),
                "env": p.env,
                "in_env": in_env(p.env).is_some(),
                // A key saved for it before: it need not be typed again. Never the key itself.
                "kept": kept.keys.get(p.key).is_some_and(|k| !k.is_empty()),
            })
        }).collect::<Vec<_>>(),
        "again": again,
        "provider": provider,
        "base_url": cfg.providers.get(provider).map(|p| p.base_url.as_str()).unwrap_or(""),
        "model": if provider.is_empty() { "" } else { model },
        "mode": cfg.permissions.mode,
        "sudo": cfg.privilege.sudo,
        "vaults": vaults,
        "vault": cfg.obsidian.vault.trim(),
        "folder": cfg.obsidian.folder,
        "config": desk.paths.config_file(),
    }))
}

/// A server's address as it was meant: `localhost:11434` is one, and the servers people
/// run themselves answer under /v1.
fn address(typed: &str, local: bool) -> Result<String> {
    let typed = typed.trim();
    if typed.is_empty() {
        bail!("an address is needed");
    }
    let mut whole = if typed.contains("://") {
        typed.to_string()
    } else if local {
        format!("http://{typed}")
    } else {
        format!("https://{typed}")
    };
    let url = reqwest::Url::parse(&whole).with_context(|| format!("{typed} is not an address"))?;
    if !matches!(url.scheme(), "http" | "https") {
        bail!("the address has to begin with http:// or https://");
    }
    whole.truncate(whole.trim_end_matches('/').len());
    if local && url.path() == "/" && url.query().is_none() {
        whole.push_str("/v1");
    }
    Ok(whole)
}

/// The backend as answered: its entry for config.toml, and the key to use with it.
fn backend(paths: &Paths, cfg: &Config, a: &Answers) -> Result<(&'static Preset, ProviderConfig, String)> {
    let preset = setup::preset(&a.provider)?;
    let kept = Credentials::load(paths).keys.get(preset.key).cloned().filter(|k| !k.is_empty());
    backend_given(cfg, a, preset, in_env(preset.env), kept)
}

/// The same, with the key that was `found` in the environment and the one `kept` in
/// credentials.toml from a setup before.
fn backend_given(cfg: &Config, a: &Answers, preset: &'static Preset, found: Option<String>, kept: Option<String>) -> Result<(&'static Preset, ProviderConfig, String)> {
    let mut p = cfg.providers.get(preset.key).cloned().unwrap_or_default();
    p.kind = preset.kind.into();
    p.base_url = if matches!(preset.key, "local" | "custom") { address(&a.base_url, preset.key == "local")? } else { preset.base_url.into() };
    let typed = a.key.trim();
    // The environment comes before credentials.toml when a key is looked up. One typed in
    // place of the one there would never be used while the variable is still named.
    p.api_key_env = if !typed.is_empty() && found.is_some() { String::new() } else { preset.env.into() };
    // None typed: the one narsil would use as things are, the environment's before the one kept.
    let key = if typed.is_empty() { found.or(kept).unwrap_or_default() } else { typed.to_string() };
    if key.is_empty() && preset.needs_key() {
        bail!("{} needs an API key", shown(preset).0);
    }
    if key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("the key has a space or a line break in it: copy it again");
    }
    Ok((preset, p, key))
}

fn client(paths: &Paths, cfg: &Config, a: &Answers) -> Result<(&'static Preset, ProviderConfig, Provider)> {
    let (preset, p, key) = backend(paths, cfg, a)?;
    let client = provider::build_with(preset.key, &p, key)?;
    Ok((preset, p, client))
}

/// Write down what was answered. Read afresh and changed only where there was a question, so
/// that whatever else is in config.toml by now (servers, packs, settings) stays.
fn keep(paths: &Paths, a: &Answers) -> Result<String> {
    let mut cfg = Config::load(paths)?;
    let (preset, mut p, key) = backend(paths, &cfg, a)?;
    let model = a.model.trim();
    if model.is_empty() {
        bail!("no model is chosen");
    }
    if a.window > 0 {
        p.compact_at_tokens = setup::compact_at(a.window);
    }
    cfg.providers.insert(preset.key.into(), p);
    cfg.model.default = format!("{}/{model}", preset.key);
    cfg.permissions.mode = if a.mode == "auto" { "auto".into() } else { "ask".into() };
    cfg.privilege.sudo = a.sudo;
    cfg.obsidian.vault = a.vault.trim().to_string();
    // The key first: a config that names a backend with no key is set up and does not work.
    if !key.is_empty() && (!a.key.trim().is_empty() || a.copy_key) {
        let mut creds = Credentials::load(paths);
        creds.keys.insert(preset.key.into(), key);
        creds.save(paths)?;
    }
    write_default_guidance(paths)?;
    cfg.save(paths)?;
    Ok(cfg.model.default)
}

/// What there is to ask, asked again: null once `narsil setup` has been run in a terminal.
#[tauri::command]
pub(super) async fn setup_questions(desk: State<'_, Desk>) -> Result<Value, String> {
    questions(&desk, false).await.map_err(said)
}

/// The model servers answering on this machine.
#[tauri::command]
pub(super) async fn setup_local() -> Result<Value, String> {
    let http = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(2)).build().map_err(|e| e.to_string())?;
    let asked = LOCAL.iter().map(|(name, url)| {
        let http = http.clone();
        async move {
            let listed: Value = http.get(format!("{url}/models")).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
            // Plenty listens on 8080 that is no model server: one is known by its list of models.
            // (Ollama with none pulled says its list is null.)
            let data = listed.get("data")?;
            let models = data.as_array().map(Vec::len).or(data.is_null().then_some(0))?;
            Some(json!({ "name": name, "base_url": url, "models": models }))
        }
    });
    Ok(json!(futures_util::future::join_all(asked).await.into_iter().flatten().collect::<Vec<_>>()))
}

/// Reach the backend: the models it has, the one to suggest, and a local model's context window.
#[tauri::command]
pub(super) async fn setup_models(desk: State<'_, Desk>, answers: Answers) -> Result<Value, String> {
    let reach = async {
        let (preset, p, client) = client(&desk.paths, &Config::load(&desk.paths)?, &answers)?;
        let models = setup::models_of(&client).await?;
        let suggested = match models.as_slice() {
            [only] => only.as_str(),
            all if all.iter().any(|m| m == preset.default_model) => preset.default_model,
            _ => "",
        };
        let window = if preset.needs_key() { None } else { setup::llama_context(&p.base_url).await };
        Ok(json!({ "suggested": suggested, "models": models, "window": window, "base_url": p.base_url }))
    };
    reach.await.map_err(said)
}

/// Have the model answer once. What it said; null if it had not in two minutes.
#[tauri::command]
pub(super) async fn setup_try(desk: State<'_, Desk>, answers: Answers) -> Result<Value, String> {
    let ask = async {
        let (_, _, client) = client(&desk.paths, &Config::load(&desk.paths)?, &answers)?;
        setup::try_out(&client, answers.model.trim()).await
    };
    ask.await.map(|said| json!(said)).map_err(said)
}

/// Keep the answers, and put the daemon on them.
#[tauri::command]
pub(super) async fn setup_keep(app: AppHandle, desk: State<'_, Desk>, answers: Answers) -> Result<Value, String> {
    let model = keep(&desk.paths, &answers).map_err(said)?;
    // Started again and not only told to read its settings, as `narsil setup` does: a daemon
    // that was up already has the environment it was started in, which may lack the key.
    let trouble = desk.restart(&app).await.err().map(said);
    Ok(json!({ "model": model, "trouble": trouble }))
}

/// A folder of notes, chosen in the system's own window. Null: none was.
#[tauri::command]
pub(super) async fn setup_folder(app: AppHandle, from: String) -> Result<Option<String>, String> {
    let from = if Path::new(&from).is_dir() { from } else { crate::util::home().to_string_lossy().into_owned() };
    Ok(native::choose_directory(&app, "Choose an Obsidian vault", &from).await)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn somewhere() -> (std::path::PathBuf, Paths) {
        let dir = std::env::temp_dir().join(format!("narsil-welcome-{}-{}", std::process::id(), crate::util::new_id()));
        let paths = Paths { config_dir: dir.join("config"), data_dir: dir.join("data"), state_dir: dir.join("state"), runtime_dir: dir.join("run") };
        (dir, paths)
    }

    fn local() -> Answers {
        Answers { provider: "local".into(), base_url: "localhost:11434".into(), model: "qwen3:8b".into(), window: 32768, mode: "ask".into(), ..Default::default() }
    }

    #[test]
    fn an_address_is_taken_as_it_was_meant() {
        assert_eq!(address("localhost:11434", true).unwrap(), "http://localhost:11434/v1");
        assert_eq!(address(" http://10.0.0.5:8080/v1/ ", true).unwrap(), "http://10.0.0.5:8080/v1");
        // Somebody else's endpoint is taken at its word, but for the slash.
        assert_eq!(address("https://llm.example.org/", false).unwrap(), "https://llm.example.org");
        assert_eq!(address("llm.example.org/api", false).unwrap(), "https://llm.example.org/api");
        for wrong in ["", "   ", "ftp://example.org", "http://"] {
            assert!(address(wrong, true).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn what_was_answered_is_kept_and_what_was_not_asked_stays() {
        let (dir, paths) = somewhere();
        let mut before = Config::default();
        before.mcp.servers.insert("notion".into(), crate::config::McpServerConfig { url: "https://mcp.notion.com/mcp".into(), ..Default::default() });
        before.save(&paths).unwrap();
        assert!(!Config::load(&paths).unwrap().is_configured());

        assert_eq!(keep(&paths, &local()).unwrap(), "local/qwen3:8b");
        let cfg = Config::load(&paths).unwrap();
        assert!(cfg.is_configured());
        assert_eq!(cfg.providers["local"].base_url, "http://localhost:11434/v1");
        assert_eq!(cfg.providers["local"].compact_at_tokens, 22937);
        assert!(!cfg.privilege.sudo);
        assert!(cfg.mcp.servers.contains_key("notion"));
        assert!(paths.soul_file().exists());
        assert!(!paths.credentials_file().exists(), "there was no key to keep");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_key_goes_to_the_credentials_file_and_nowhere_else() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, paths) = somewhere();
        let a = Answers { provider: "custom".into(), base_url: "https://llm.example.org/v1".into(), key: " not-a-real-key \n".into(), model: "m".into(), ..Default::default() };
        keep(&paths, &a).unwrap();
        assert_eq!(Credentials::load(&paths).keys["custom"], "not-a-real-key");
        assert_eq!(std::fs::metadata(paths.credentials_file()).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(!std::fs::read_to_string(paths.config_file()).unwrap().contains("not-a-real-key"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_key_that_is_typed_is_used_over_one_in_the_environment() {
        let groq = setup::preset("groq").unwrap();
        let cfg = Config::default();
        let with = |key: &str, found: Option<&str>| backend_given(&cfg, &Answers { provider: "groq".into(), key: key.into(), ..Default::default() }, groq, found.map(String::from), None);
        let (_, p, key) = with("", Some("from-env")).unwrap();
        assert_eq!((p.api_key_env.as_str(), key.as_str()), ("GROQ_API_KEY", "from-env"));
        // The variable is looked at before credentials.toml, so it is no longer named.
        let (_, p, key) = with("typed", Some("from-env")).unwrap();
        assert_eq!((p.api_key_env.as_str(), key.as_str()), ("", "typed"));
        let (_, p, key) = with("typed", None).unwrap();
        assert_eq!((p.api_key_env.as_str(), key.as_str()), ("GROQ_API_KEY", "typed"));
        assert!(with("", None).is_err());
    }

    #[test]
    fn a_key_kept_from_before_need_not_be_typed_again() {
        let groq = setup::preset("groq").unwrap();
        let cfg = Config::default();
        let with = |key: &str, found: Option<&str>| {
            backend_given(&cfg, &Answers { provider: "groq".into(), key: key.into(), ..Default::default() }, groq, found.map(String::from), Some("kept".into()))
        };
        let (_, p, key) = with("", None).unwrap();
        assert_eq!((p.api_key_env.as_str(), key.as_str()), ("GROQ_API_KEY", "kept"));
        // As narsil looks a key up: the environment's first, and one typed now over both.
        assert_eq!(with("", Some("from-env")).unwrap().2, "from-env");
        assert_eq!(with("typed", None).unwrap().2, "typed");
    }

    #[test]
    fn an_answer_that_will_not_do_writes_nothing() {
        let (dir, paths) = somewhere();
        assert!(keep(&paths, &Answers { model: " ".into(), ..local() }).is_err());
        assert!(keep(&paths, &Answers { provider: "nobody".into(), ..local() }).is_err());
        assert!(keep(&paths, &Answers { provider: "custom".into(), base_url: "https://x.org".into(), key: "two words".into(), ..local() }).is_err());
        assert!(!paths.config_file().exists() && !paths.credentials_file().exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_backend_of_setup_has_its_line_in_the_window() {
        for p in PRESETS.iter().filter(|p| p.key != "mock") {
            let (_, about, keys_at) = shown(p);
            assert!(!about.is_empty(), "{} has no line in the window", p.key);
            assert_eq!(p.needs_key(), !keys_at.is_empty(), "{}: where its keys are made", p.key);
        }
    }
}
