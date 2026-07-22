//! Configuration loading: a TOML file overlaid with `STICKERBOT_*` env vars.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use figment::{
    Figment,
    providers::{Env, Format, Toml},
};
use serde::{Deserialize, Deserializer};

/// Environment variables with this prefix override the TOML file, e.g.
/// `STICKERBOT_BOT_TOKEN` overrides `bot_token`.
pub const ENV_PREFIX: &str = "STICKERBOT_";

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// Bot token from @BotFather.
    pub bot_token: String,

    /// Chat IDs the bot will act in. Messages from anywhere else are ignored.
    #[serde(default, deserialize_with = "de_chat_ids")]
    pub allowed_groups: Vec<i64>,

    /// SQLite database file. Created (with its parent directory) if missing.
    #[serde(default = "default_db_path")]
    pub db_path: PathBuf,

    #[serde(default = "default_ffmpeg")]
    pub ffmpeg_path: PathBuf,

    #[serde(default = "default_ffprobe")]
    pub ffprobe_path: PathBuf,
}

fn default_db_path() -> PathBuf {
    PathBuf::from("/data/stickerbot.db")
}

fn default_ffmpeg() -> PathBuf {
    PathBuf::from("ffmpeg")
}

fn default_ffprobe() -> PathBuf {
    PathBuf::from("ffprobe")
}

impl Config {
    /// Load `path` (optional) and overlay the environment on top of it.
    pub fn load(path: &Path) -> Result<Self> {
        let mut figment = Figment::new();
        if path.exists() {
            figment = figment.merge(Toml::file(path));
        }
        let config: Config = figment
            .merge(Env::prefixed(ENV_PREFIX))
            .extract()
            .context("failed to load configuration")?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        if self.bot_token.trim().is_empty() {
            bail!("bot_token is empty; set it in config.toml or {ENV_PREFIX}BOT_TOKEN");
        }
        if self.allowed_groups.is_empty() {
            bail!(
                "allowed_groups is empty, so the bot would ignore every group; \
                 set it in config.toml or {ENV_PREFIX}ALLOWED_GROUPS"
            );
        }
        Ok(())
    }

    pub fn is_group_allowed(&self, chat_id: i64) -> bool {
        self.allowed_groups.contains(&chat_id)
    }
}

/// Accept chat IDs as a TOML array (`[-100123, -100456]`) or as a string, since
/// environment variables can only carry strings. Both `"[-100123,-100456]"` and
/// `"-100123,-100456"` are understood.
fn de_chat_ids<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<i64>, D::Error> {
    use serde::de::Error as _;

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum ChatIds {
        List(Vec<i64>),
        One(i64),
        Str(String),
    }

    match ChatIds::deserialize(deserializer)? {
        ChatIds::List(ids) => Ok(ids),
        ChatIds::One(id) => Ok(vec![id]),
        ChatIds::Str(s) => parse_chat_id_list(&s).map_err(D::Error::custom),
    }
}

fn parse_chat_id_list(raw: &str) -> Result<Vec<i64>, String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);

    inner
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let s = s.trim_matches(|c| c == '"' || c == '\'');
            s.parse::<i64>()
                .map_err(|_| format!("{s:?} is not a valid chat ID"))
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::result_large_err)] // figment::Error is big; harmless in tests
mod tests {
    use super::*;

    #[test]
    fn parses_chat_id_strings_in_both_shapes() {
        assert_eq!(
            parse_chat_id_list("[-1001234567, -100987]").unwrap(),
            vec![-1001234567, -100987]
        );
        assert_eq!(
            parse_chat_id_list("-100123,-100456").unwrap(),
            vec![-100123, -100456]
        );
        assert_eq!(parse_chat_id_list("[-100123]").unwrap(), vec![-100123]);
        assert_eq!(parse_chat_id_list("[]").unwrap(), Vec::<i64>::new());
        assert!(parse_chat_id_list("[abc]").is_err());
    }

    #[test]
    fn env_overrides_the_toml_file() {
        figment::Jail::expect_with(|jail| {
            jail.create_file(
                "config.toml",
                r#"
                bot_token = "from-file"
                allowed_groups = [-100111]
                db_path = "/from/file.db"
                "#,
            )?;
            jail.set_env("STICKERBOT_BOT_TOKEN", "from-env");
            jail.set_env("STICKERBOT_ALLOWED_GROUPS", "[-100222,-100333]");

            let config = Config::load(Path::new("config.toml")).unwrap();
            assert_eq!(config.bot_token, "from-env");
            assert_eq!(config.allowed_groups, vec![-100222, -100333]);
            // Untouched keys still come from the file.
            assert_eq!(config.db_path, PathBuf::from("/from/file.db"));
            Ok(())
        });
    }

    #[test]
    fn works_without_a_config_file() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("STICKERBOT_BOT_TOKEN", "123:ABC");
            jail.set_env("STICKERBOT_ALLOWED_GROUPS", "-100222");

            let config = Config::load(Path::new("does-not-exist.toml")).unwrap();
            assert_eq!(config.bot_token, "123:ABC");
            assert_eq!(config.allowed_groups, vec![-100222]);
            assert_eq!(config.db_path, default_db_path());
            assert_eq!(config.ffmpeg_path, default_ffmpeg());
            Ok(())
        });
    }

    #[test]
    fn rejects_an_empty_allowlist() {
        figment::Jail::expect_with(|jail| {
            jail.set_env("STICKERBOT_BOT_TOKEN", "123:ABC");
            let err = Config::load(Path::new("does-not-exist.toml")).unwrap_err();
            assert!(err.to_string().contains("allowed_groups"));
            Ok(())
        });
    }
}
