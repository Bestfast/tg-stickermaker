//! `/stickerator` — an admin replies to someone to grant them sticker rights,
//! and replies again to take them away.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use teloxide::{prelude::*, sugar::request::RequestReplyExt, types::Message};

use crate::{handlers::HandlerResult, perms::display_name, state::AppState};

pub async fn handle(bot: Bot, msg: Message, state: Arc<AppState>) -> HandlerResult {
    let text = match run(&bot, &msg, &state).await {
        Ok(text) => text,
        Err(error) => {
            tracing::warn!("/stickerator failed in {}: {error:#}", msg.chat.id);
            format!("❌ {error}")
        }
    };

    if let Err(error) = bot.send_message(msg.chat.id, text).reply_to(msg.id).await {
        tracing::warn!("could not reply in {}: {error}", msg.chat.id);
    }
    Ok(())
}

async fn run(bot: &Bot, msg: &Message, state: &AppState) -> Result<String> {
    let sender = msg
        .from
        .as_ref()
        .context("I could not tell who sent that")?;
    if !state.admins.is_admin(bot, msg.chat.id, sender.id).await? {
        bail!("only group admins can use /stickerator");
    }

    let target = msg
        .reply_to_message()
        .and_then(|replied| replied.from.as_ref())
        .context("reply to a message from the person whose sticker rights you want to change")?;

    if target.is_bot {
        bail!("bots don't need sticker rights");
    }

    let name = display_name(target);
    let granted = state
        .db
        .toggle_chosen(msg.chat.id.0, target.id.0 as i64)
        .context("saving the change")?;

    Ok(if granted {
        format!("✅ {name} can now add stickers with /group_pack_add")
    } else {
        format!("🚫 {name} can no longer add stickers")
    })
}
