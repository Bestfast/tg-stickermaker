//! A Telegram bot with one job: `/group_pack_add` turns replied-to media into a
//! sticker in a pack owned by the group's creator.

mod config;
mod db;
mod emoji;
mod handlers;
mod media;
mod packs;
mod perms;
mod state;

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use clap::Parser;
use teloxide::{
    prelude::*, sugar::request::RequestReplyExt, types::Me, utils::command::BotCommands,
};
use tracing_subscriber::{EnvFilter, fmt};

use crate::{config::Config, handlers::HandlerResult, state::AppState};

#[derive(Parser, Debug)]
#[command(about = "Telegram bot that adds replied-to media to a group's sticker pack")]
struct Cli {
    /// Path to the TOML configuration file. Every key can also be set via a
    /// STICKERBOT_* environment variable, which takes precedence.
    #[arg(long, env = "STICKERBOT_CONFIG", default_value = "config.toml")]
    config: PathBuf,
}

#[derive(BotCommands, Clone, Debug)]
#[command(rename_rule = "lowercase", description = "Supported commands:")]
enum Command {
    /// Say hello (this is also how a group creator lets me make packs for them).
    Start,
    /// Reply to media to add it to this group's sticker pack.
    #[command(
        rename = "group_pack_add",
        description = "add replied-to media as a sticker"
    )]
    GroupPackAdd(String),
    /// Reply to someone to grant or revoke their sticker rights (admins only).
    Stickerator,
}

/// How often expired trim prompts are swept out of memory.
const SWEEP_INTERVAL: Duration = Duration::from_secs(5 * 60);

#[tokio::main]
async fn main() -> Result<()> {
    fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    let config = Config::load(&cli.config)?;
    tracing::info!(
        "starting stickerbot for {} allowed group(s), database {}",
        config.allowed_groups.len(),
        config.db_path.display()
    );

    let bot = Bot::new(config.bot_token.clone());
    let state = AppState::new(config)?;

    let me = bot.get_me().await.context(
        "could not reach Telegram — check the bot token and this machine's internet access",
    )?;
    tracing::info!("logged in as @{}", me.username());

    tokio::spawn({
        let state = Arc::clone(&state);
        async move {
            let mut ticker = tokio::time::interval(SWEEP_INTERVAL);
            loop {
                ticker.tick().await;
                state.pending.sweep();
            }
        }
    });

    let handler = dptree::entry()
        .branch(
            Update::filter_message()
                .filter_map(|msg: Message, me: Me| {
                    // Accept commands in a caption too, so `/group_pack_add`
                    // works when sent along with the media itself.
                    let text = msg.text().or_else(|| msg.caption())?;
                    Command::parse(text, me.username()).ok()
                })
                .endpoint(dispatch_command),
        )
        .branch(Update::filter_callback_query().endpoint(handlers::trim_callback::handle));

    Dispatcher::builder(bot, handler)
        .dependencies(dptree::deps![state])
        .enable_ctrlc_handler()
        .build()
        .dispatch()
        .await;

    Ok(())
}

async fn dispatch_command(
    bot: Bot,
    msg: Message,
    command: Command,
    state: Arc<AppState>,
    me: Me,
) -> HandlerResult {
    match command {
        Command::Start => {
            // Answering in private is what lets a group creator own packs: the
            // bot may only create a set for a user who has started it.
            if msg.chat.is_private()
                && let Err(error) = bot
                    .send_message(
                        msg.chat.id,
                        "Hi! I add stickers to group packs. Add me to a group, \
                         then reply to a photo or video there with /group_pack_add.",
                    )
                    .reply_to(msg.id)
                    .await
            {
                tracing::warn!("could not answer /start: {error}");
            }
            Ok(())
        }
        Command::GroupPackAdd(args) => {
            if !is_allowed_group(&state, &msg) {
                return Ok(());
            }
            handlers::group_pack_add::handle(bot, msg, args, state, me).await
        }
        Command::Stickerator => {
            if !is_allowed_group(&state, &msg) {
                return Ok(());
            }
            handlers::stickerator::handle(bot, msg, state).await
        }
    }
}

/// Group commands are ignored outside the allowlist, silently — an unknown
/// group should not be able to tell the bot is even listening.
fn is_allowed_group(state: &AppState, msg: &Message) -> bool {
    let allowed = state.config.is_group_allowed(msg.chat.id.0);
    if !allowed {
        tracing::debug!("ignoring command from non-allowlisted chat {}", msg.chat.id);
    }
    allowed
}
