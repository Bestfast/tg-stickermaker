//! The "this video is too long — shall I use the first 3 seconds?" prompt and
//! the button press that answers it.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use teloxide::{
    prelude::*,
    sugar::request::RequestReplyExt,
    types::{
        CallbackQuery, ChatId, FileId, InlineKeyboardButton, InlineKeyboardMarkup, Me, Message,
        UserId,
    },
};

use crate::{
    handlers::{HandlerResult, group_pack_add},
    media::{self, MAX_VIDEO_SECONDS},
    state::AppState,
};

/// How long an unanswered trim prompt stays usable.
const PENDING_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone)]
pub struct PendingTrim {
    pub file_id: FileId,
    pub chat_id: ChatId,
    pub chat_title: Option<String>,
    pub requester: UserId,
    pub emojis: Vec<String>,
    created: Instant,
}

/// Videos awaiting a yes/no on trimming, keyed by a short id that fits in
/// Telegram's 64-byte callback payload.
#[derive(Default)]
pub struct PendingTrims {
    entries: Mutex<HashMap<u64, PendingTrim>>,
    next_id: AtomicU64,
}

impl PendingTrims {
    pub fn insert(
        &self,
        file_id: FileId,
        chat_id: ChatId,
        chat_title: Option<String>,
        requester: UserId,
        emojis: Vec<String>,
    ) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut entries = self.lock();
        entries.retain(|_, job| job.created.elapsed() < PENDING_TTL);
        entries.insert(
            id,
            PendingTrim {
                file_id,
                chat_id,
                chat_title,
                requester,
                emojis,
                created: Instant::now(),
            },
        );
        id
    }

    fn get(&self, id: u64) -> Option<PendingTrim> {
        self.lock()
            .get(&id)
            .filter(|job| job.created.elapsed() < PENDING_TTL)
            .cloned()
    }

    fn remove(&self, id: u64) {
        self.lock().remove(&id);
    }

    /// Drop prompts nobody ever answered.
    pub fn sweep(&self) {
        self.lock()
            .retain(|_, job| job.created.elapsed() < PENDING_TTL);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, PendingTrim>> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub fn keyboard(id: u64) -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::new([[
        InlineKeyboardButton::callback("✂️ Trim", format!("trim:{id}")),
        InlineKeyboardButton::callback("❌ Cancel", format!("cancel:{id}")),
    ]])
}

enum Action {
    Trim(u64),
    Cancel(u64),
}

fn parse_callback(data: &str) -> Option<Action> {
    let (verb, id) = data.split_once(':')?;
    let id = id.parse().ok()?;
    match verb {
        "trim" => Some(Action::Trim(id)),
        "cancel" => Some(Action::Cancel(id)),
        _ => None,
    }
}

pub async fn handle(bot: Bot, query: CallbackQuery, state: Arc<AppState>, me: Me) -> HandlerResult {
    // Always answer, so the client stops showing a spinner on the button.
    let _ = bot.answer_callback_query(query.id.clone()).await;

    if let Err(error) = run(&bot, &query, &state, &me).await {
        tracing::warn!("trim callback failed: {error:#}");
        if let Some(message) = query.regular_message() {
            let _ = bot
                .edit_message_text(message.chat.id, message.id, format!("❌ {error}"))
                .await;
        }
    }
    Ok(())
}

async fn run(bot: &Bot, query: &CallbackQuery, state: &AppState, me: &Me) -> Result<()> {
    let Some(action) = query.data.as_deref().and_then(parse_callback) else {
        return Ok(());
    };
    let (Action::Trim(id) | Action::Cancel(id)) = action;

    let Some(message) = query.regular_message() else {
        return Ok(());
    };
    let (chat_id, message_id) = (message.chat.id, message.id);

    let Some(job) = state.pending.get(id) else {
        bot.edit_message_text(
            chat_id,
            message_id,
            "That request has expired — send the video again.",
        )
        .await
        .ok();
        return Ok(());
    };

    // The requester may always answer; so may anyone else who could have asked.
    let clicker = query.from.id;
    if clicker != job.requester && !is_authorized(bot, state, job.chat_id, clicker).await? {
        bail!("only the person who sent that video, or a group admin, can answer this");
    }

    match action {
        Action::Cancel(_) => {
            state.pending.remove(id);
            bot.edit_message_text(chat_id, message_id, "Cancelled — no sticker was added.")
                .await
                .context("editing the prompt")?;
            Ok(())
        }
        Action::Trim(_) => {
            state.pending.remove(id);
            bot.edit_message_text(
                chat_id,
                message_id,
                format!("✂️ Trimming to the first {MAX_VIDEO_SECONDS:.0} seconds…"),
            )
            .await
            .ok();

            let result = trim_and_add(bot, state, me, &job).await;
            let text = match result {
                Ok(text) => text,
                Err(error) => {
                    tracing::warn!("trimmed sticker failed: {error:#}");
                    format!("❌ {error}")
                }
            };
            bot.edit_message_text(chat_id, message_id, text)
                .await
                .context("editing the prompt")?;
            Ok(())
        }
    }
}

async fn is_authorized(
    bot: &Bot,
    state: &AppState,
    chat_id: ChatId,
    user_id: UserId,
) -> Result<bool> {
    if state.admins.is_admin(bot, chat_id, user_id).await? {
        return Ok(true);
    }
    state.db.is_chosen(chat_id.0, user_id.0 as i64)
}

async fn trim_and_add(bot: &Bot, state: &AppState, me: &Me, job: &PendingTrim) -> Result<String> {
    let dir = tempfile::tempdir().context("creating a temporary directory")?;
    let source = media::download(bot, job.file_id.clone(), dir.path()).await?;
    let sticker =
        media::convert_video(&state.config, &source, dir.path(), Some(MAX_VIDEO_SECONDS)).await?;

    group_pack_add::add_converted_sticker(
        bot,
        state,
        me,
        job.chat_id,
        job.chat_title.as_deref(),
        &sticker,
        media::MediaKind::Video.sticker_format(),
        &job.emojis,
    )
    .await
}

/// Send the "shall I trim it?" prompt and remember the video behind it.
pub async fn prompt(
    bot: &Bot,
    state: &AppState,
    msg: &Message,
    file_id: FileId,
    requester: UserId,
    emojis: Vec<String>,
    duration: f64,
) -> Result<()> {
    let id = state.pending.insert(
        file_id,
        msg.chat.id,
        msg.chat.title().map(str::to_owned),
        requester,
        emojis,
    );

    bot.send_message(
        msg.chat.id,
        format!(
            "That video is {duration:.1}s, but stickers can be at most \
             {MAX_VIDEO_SECONDS:.0}s. Use the first {MAX_VIDEO_SECONDS:.0} seconds?"
        ),
    )
    .reply_to(msg.id)
    .reply_markup(keyboard(id))
    .await
    .context("sending the trim prompt")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job_id(pending: &PendingTrims) -> u64 {
        pending.insert(
            FileId("file".to_owned()),
            ChatId(-100),
            Some("Group".to_owned()),
            UserId(7),
            vec!["🤖".to_owned()],
        )
    }

    #[test]
    fn callback_data_round_trips() {
        let id = 42;
        let markup = keyboard(id);
        let data: Vec<&str> = markup
            .inline_keyboard
            .iter()
            .flatten()
            .filter_map(|button| match &button.kind {
                teloxide::types::InlineKeyboardButtonKind::CallbackData(d) => Some(d.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(data, vec!["trim:42", "cancel:42"]);
        // Telegram caps callback payloads at 64 bytes.
        assert!(data.iter().all(|d| d.len() <= 64));

        assert!(matches!(parse_callback("trim:42"), Some(Action::Trim(42))));
        assert!(matches!(
            parse_callback("cancel:42"),
            Some(Action::Cancel(42))
        ));
        assert!(parse_callback("nonsense").is_none());
        assert!(parse_callback("trim:notanumber").is_none());
    }

    #[test]
    fn jobs_are_stored_and_removed() {
        let pending = PendingTrims::default();
        let id = job_id(&pending);

        let job = pending.get(id).expect("job should be retrievable");
        assert_eq!(job.requester, UserId(7));
        assert_eq!(job.emojis, ["🤖"]);

        pending.remove(id);
        assert!(pending.get(id).is_none());
    }

    #[test]
    fn ids_are_unique_per_job() {
        let pending = PendingTrims::default();
        let (a, b) = (job_id(&pending), job_id(&pending));
        assert_ne!(a, b);
        assert!(pending.get(a).is_some() && pending.get(b).is_some());
    }

    #[test]
    fn expired_jobs_are_not_returned() {
        let pending = PendingTrims::default();
        let id = job_id(&pending);
        // Backdate the job past the TTL.
        pending.lock().get_mut(&id).unwrap().created = Instant::now() - PENDING_TTL * 2;

        assert!(pending.get(id).is_none());
        pending.sweep();
        assert!(pending.lock().is_empty());
    }
}
