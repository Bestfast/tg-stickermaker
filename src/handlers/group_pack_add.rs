//! `/group_pack_add [emoji]` — the whole point of this bot.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use teloxide::{
    prelude::*,
    sugar::request::RequestReplyExt,
    types::{ChatId, Me, Message, StickerFormat},
};

use crate::{
    emoji::{self, parse_emoji_arg},
    handlers::{HandlerResult, trim_callback},
    media::{self, MAX_VIDEO_SECONDS, MediaKind},
    packs,
    state::AppState,
};

pub async fn handle(
    bot: Bot,
    msg: Message,
    args: String,
    state: Arc<AppState>,
    me: Me,
) -> HandlerResult {
    let status = match bot
        .send_message(msg.chat.id, "⏳ Working on it…")
        .reply_to(msg.id)
        .await
    {
        Ok(status) => status,
        Err(error) => {
            tracing::warn!("could not reply in {}: {error}", msg.chat.id);
            return Ok(());
        }
    };

    let text = match run(&bot, &msg, &args, &state, &me).await {
        Ok(Outcome::Added(text)) => text,
        Ok(Outcome::AwaitingTrim) => {
            // The prompt is its own message; drop the placeholder.
            let _ = bot.delete_message(msg.chat.id, status.id).await;
            return Ok(());
        }
        Err(error) => {
            tracing::warn!("/group_pack_add failed in {}: {error:#}", msg.chat.id);
            format!("❌ {error}")
        }
    };

    if let Err(error) = bot.edit_message_text(msg.chat.id, status.id, text).await {
        tracing::warn!("could not edit status message: {error}");
    }
    Ok(())
}

enum Outcome {
    Added(String),
    AwaitingTrim,
}

async fn run(bot: &Bot, msg: &Message, args: &str, state: &AppState, me: &Me) -> Result<Outcome> {
    let sender = msg
        .from
        .as_ref()
        .context("I could not tell who sent that")?;

    let authorized = state.admins.is_admin(bot, msg.chat.id, sender.id).await?
        || state.db.is_chosen(msg.chat.id.0, sender.id.0 as i64)?;
    if !authorized {
        bail!(
            "only group admins can add stickers — an admin can grant you access with /stickerator"
        );
    }

    // Media attached to the command itself wins — that is the "caption on the
    // photo you are sending" case, and such a message may *also* be a reply to
    // something else. Otherwise take the message being replied to.
    let source = media::detect(msg)
        .or_else(|| msg.reply_to_message().and_then(media::detect))
        .context(
            "reply to a photo, GIF, video, or image file with /group_pack_add to turn it into a \
             sticker",
        )?;

    let emojis = parse_emoji_arg(args);
    let dir = tempfile::tempdir().context("creating a temporary directory")?;
    let downloaded = media::download(bot, source.file_id.clone(), dir.path()).await?;

    let sticker = match source.kind {
        MediaKind::Static => media::convert_image(&state.config, &downloaded, dir.path()).await?,
        MediaKind::Video => {
            let duration = media::probe_duration(&state.config, &downloaded).await?;
            if duration > MAX_VIDEO_SECONDS {
                trim_callback::prompt(bot, state, msg, source.file_id, sender.id, emojis, duration)
                    .await?;
                return Ok(Outcome::AwaitingTrim);
            }
            media::convert_video(&state.config, &downloaded, dir.path(), None).await?
        }
    };

    let text = add_converted_sticker(
        bot,
        state,
        me,
        msg.chat.id,
        msg.chat.title(),
        &sticker,
        source.kind.sticker_format(),
        &emojis,
    )
    .await?;
    Ok(Outcome::Added(text))
}

/// Put a finished sticker file into the group's pack and describe the result.
///
/// Shared with the trim callback, which arrives here after re-encoding.
#[allow(clippy::too_many_arguments)]
pub async fn add_converted_sticker(
    bot: &Bot,
    state: &AppState,
    me: &Me,
    chat_id: ChatId,
    chat_title: Option<&str>,
    sticker_path: &std::path::Path,
    format: StickerFormat,
    emojis: &[String],
) -> Result<String> {
    let founder = state.admins.founder(bot, chat_id).await?.context(
        "I could not work out who created this group, so I don't know who should own the pack",
    )?;

    let name = packs::add_sticker(
        bot,
        &state.db,
        chat_id,
        chat_title,
        &founder,
        me.username(),
        sticker_path,
        format,
        emojis,
    )
    .await?;

    Ok(format!(
        "✅ Added as {} to {}",
        emoji::render(emojis),
        packs::pack_url(&name)
    ))
}
