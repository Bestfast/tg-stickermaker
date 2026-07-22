//! Group sticker packs: naming, creation, and overflow into a second pack.
//!
//! The pack is owned by the group's creator, not by the bot, which means the
//! pack survives the bot being removed.

use std::path::Path;

use anyhow::{Result, bail};
use teloxide::{
    ApiError, RequestError,
    prelude::*,
    types::{ChatId, InputFile, InputSticker, StickerFormat, User},
};

use crate::{db::Db, perms::display_name};

/// Telegram's limit for a regular sticker set.
pub const MAX_STICKERS_PER_PACK: usize = 120;
/// Telegram's limit for a sticker set title.
const MAX_TITLE_CHARS: usize = 64;
/// How many packs to walk past when the current ones turn out to be full.
const MAX_OVERFLOW_STEPS: usize = 3;

/// Short name of the pack for a group, as used in `t.me/addstickers/<name>`.
///
/// Chat IDs are negative, so the sign is dropped; the first pack carries no
/// index so that existing packs keep their name as groups overflow.
pub fn pack_name(chat_id: i64, idx: i64, bot_username: &str) -> String {
    let base = chat_id.unsigned_abs();
    if idx <= 1 {
        format!("group{base}_by_{bot_username}")
    } else {
        format!("group{base}_{idx}_by_{bot_username}")
    }
}

/// Human-visible pack title: the group name plus whoever owns the pack.
pub fn pack_title(chat_title: Option<&str>, founder: &User) -> String {
    let group = chat_title.unwrap_or("Group").trim();
    let owner = display_name(founder);
    truncate_chars(&format!("{group} {owner}"), MAX_TITLE_CHARS)
}

/// Truncate on a character boundary — Telegram counts characters, and slicing
/// a multi-byte string by bytes would panic.
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars().take(max).collect()
}

pub fn pack_url(name: &str) -> String {
    format!("https://t.me/addstickers/{name}")
}

/// Add a converted sticker file to the group's pack, creating the pack (or the
/// next one in the sequence, if the current one is full) as needed.
///
/// Returns the name of the pack the sticker landed in.
#[allow(clippy::too_many_arguments)]
pub async fn add_sticker(
    bot: &Bot,
    db: &Db,
    chat_id: ChatId,
    chat_title: Option<&str>,
    founder: &User,
    bot_username: &str,
    sticker_path: &Path,
    format: StickerFormat,
    emojis: &[String],
) -> Result<String> {
    let title = pack_title(chat_title, founder);
    let mut idx = db.pack_idx(chat_id.0)?;

    // Build a fresh InputSticker per attempt: each request consumes the file.
    // Telegram wants one emoji per list entry, not one string holding several.
    let make_sticker = || InputSticker {
        sticker: InputFile::file(sticker_path),
        format: format.clone(),
        emoji_list: emojis.to_vec(),
        mask_position: None,
        keywords: vec![],
    };

    for _ in 0..MAX_OVERFLOW_STEPS {
        let name = pack_name(chat_id.0, idx, bot_username);

        match bot.get_sticker_set(&name).await {
            Ok(set) if set.stickers.len() >= MAX_STICKERS_PER_PACK => {
                tracing::info!("pack {name} is full, moving to the next one");
                idx = db.bump_pack_idx(chat_id.0)?;
                continue;
            }
            Ok(_) => match bot
                .add_sticker_to_set(founder.id, &name, make_sticker())
                .await
            {
                Ok(_) => return Ok(name),
                Err(e) if is_pack_full(&e) => {
                    tracing::info!("pack {name} reported full, moving to the next one");
                    idx = db.bump_pack_idx(chat_id.0)?;
                    continue;
                }
                Err(e) => return Err(describe_error(e, founder, bot_username)),
            },
            Err(e) if is_missing_set(&e) => {
                bot.create_new_sticker_set(founder.id, &name, &title, [make_sticker()])
                    .await
                    .map_err(|e| describe_error(e, founder, bot_username))?;
                tracing::info!("created sticker pack {name} owned by {}", founder.id);
                return Ok(name);
            }
            Err(e) => {
                return Err(anyhow::Error::new(e).context("could not look up the group's pack"));
            }
        }
    }

    bail!("this group's sticker packs are all full — I gave up after {MAX_OVERFLOW_STEPS} of them")
}

/// Does this error mean "that sticker set does not exist (yet)"?
fn is_missing_set(error: &RequestError) -> bool {
    match error {
        RequestError::Api(ApiError::InvalidStickersSet) => true,
        RequestError::Api(ApiError::Unknown(text)) => {
            let text = text.to_ascii_uppercase();
            text.contains("STICKERSET_INVALID") || text.contains("STICKERSET_NOT_FOUND")
        }
        _ => false,
    }
}

/// Does this error mean "that pack cannot hold any more stickers"?
fn is_pack_full(error: &RequestError) -> bool {
    match error {
        RequestError::Api(ApiError::Unknown(text)) => {
            let text = text.to_ascii_uppercase();
            text.contains("STICKERS_TOO_MUCH") || text.contains("TOO_MUCH_STICKERS")
        }
        _ => false,
    }
}

/// Telegram refuses to create a pack for a user who has never opened a private
/// chat with the bot. That is the single most likely first-run failure, so it
/// gets an actionable message instead of a raw API error.
fn is_founder_unreachable(error: &RequestError) -> bool {
    match error {
        RequestError::Api(ApiError::Unknown(text)) => {
            let text = text.to_ascii_uppercase();
            [
                "PEER_ID_INVALID",
                "PARTICIPANT_ID_INVALID",
                "USER_NOT_MUTUAL_CONTACT",
                "BOT_WAS_BLOCKED",
                "USER_IS_BLOCKED",
                "CHAT NOT FOUND",
                "USER NOT FOUND",
            ]
            .iter()
            .any(|needle| text.contains(needle))
        }
        _ => false,
    }
}

fn describe_error(error: RequestError, founder: &User, bot_username: &str) -> anyhow::Error {
    if is_founder_unreachable(&error) {
        let owner = display_name(founder);
        return anyhow::anyhow!(
            "the pack has to be owned by this group's creator ({owner}), but Telegram won't let \
             me create it until they have opened a private chat with @{bot_username} and pressed \
             Start. Once they have, run the command again."
        );
    }
    if matches!(error, RequestError::Api(ApiError::StickerSetOwnerIsBot)) {
        return anyhow::anyhow!("this group's creator is a bot, so it cannot own a sticker pack");
    }
    anyhow::Error::new(error).context("Telegram rejected the sticker")
}

#[cfg(test)]
mod tests {
    use super::*;
    use teloxide::types::UserId;

    fn user(username: Option<&str>, first_name: &str) -> User {
        User {
            id: UserId(42),
            is_bot: false,
            first_name: first_name.to_owned(),
            last_name: None,
            username: username.map(str::to_owned),
            language_code: None,
            is_premium: false,
            added_to_attachment_menu: false,
        }
    }

    #[test]
    fn pack_names_drop_the_negative_chat_id_sign() {
        assert_eq!(
            pack_name(-1001234567890, 1, "mybot"),
            "group1001234567890_by_mybot"
        );
        assert_eq!(
            pack_name(-1001234567890, 2, "mybot"),
            "group1001234567890_2_by_mybot"
        );
    }

    #[test]
    fn pack_names_satisfy_telegrams_rules() {
        // Longest realistic input: a 13-digit chat ID and a 32-char username.
        let name = pack_name(-1009999999999, 99, &"b".repeat(32));
        assert!(name.len() <= 64, "{name} is {} chars", name.len());
        assert!(name.starts_with(|c: char| c.is_ascii_alphabetic()));
        assert!(name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        assert!(name.ends_with("_by_bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"));
    }

    #[test]
    fn titles_prefer_the_username_and_fall_back_to_first_name() {
        assert_eq!(
            pack_title(Some("Cool Group"), &user(Some("alice"), "Alice")),
            "Cool Group @alice"
        );
        assert_eq!(
            pack_title(Some("Cool Group"), &user(None, "Alice")),
            "Cool Group Alice"
        );
        assert_eq!(pack_title(None, &user(Some("bob"), "Bob")), "Group @bob");
    }

    #[test]
    fn long_titles_are_truncated_on_character_boundaries() {
        let title = pack_title(Some(&"ä".repeat(100)), &user(Some("alice"), "Alice"));
        assert_eq!(title.chars().count(), MAX_TITLE_CHARS);
        // Truncating a 2-byte-per-char string by bytes would have panicked.
        assert!(title.starts_with('ä'));
    }

    #[test]
    fn error_classification() {
        let full = RequestError::Api(ApiError::Unknown(
            "Bad Request: STICKERS_TOO_MUCH".to_owned(),
        ));
        assert!(is_pack_full(&full));
        assert!(!is_missing_set(&full));

        let missing = RequestError::Api(ApiError::InvalidStickersSet);
        assert!(is_missing_set(&missing));
        assert!(!is_pack_full(&missing));

        let unreachable =
            RequestError::Api(ApiError::Unknown("Bad Request: PEER_ID_INVALID".to_owned()));
        assert!(is_founder_unreachable(&unreachable));
        assert!(!is_founder_unreachable(&full));
    }

    #[test]
    fn founder_unreachable_message_names_the_founder_and_bot() {
        let error = describe_error(
            RequestError::Api(ApiError::Unknown("Bad Request: PEER_ID_INVALID".to_owned())),
            &user(Some("alice"), "Alice"),
            "mybot",
        );
        let text = error.to_string();
        assert!(text.contains("@alice"), "{text}");
        assert!(text.contains("@mybot"), "{text}");
    }
}
