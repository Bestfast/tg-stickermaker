//! Who is allowed to add stickers: group admins, plus anyone granted rights
//! with `/stickerator`.

use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use teloxide::{
    prelude::*,
    types::{ChatId, ChatMember, ChatMemberKind, User, UserId},
};
use tokio::sync::Mutex;

/// How long a group's administrator list is reused before refetching. Admin
/// changes are rare, and every command would otherwise cost an extra API call.
const ADMIN_CACHE_TTL: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct AdminCache {
    entries: Mutex<HashMap<ChatId, CacheEntry>>,
}

struct CacheEntry {
    fetched_at: Instant,
    admins: Arc<Vec<ChatMember>>,
}

impl AdminCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// The chat's administrators, from cache when fresh enough.
    pub async fn admins(&self, bot: &Bot, chat_id: ChatId) -> Result<Arc<Vec<ChatMember>>> {
        if let Some(entry) = self.entries.lock().await.get(&chat_id)
            && entry.fetched_at.elapsed() < ADMIN_CACHE_TTL
        {
            return Ok(Arc::clone(&entry.admins));
        }

        let admins = Arc::new(
            bot.get_chat_administrators(chat_id)
                .await
                .context("could not read the group's administrator list")?,
        );
        self.entries.lock().await.insert(
            chat_id,
            CacheEntry {
                fetched_at: Instant::now(),
                admins: Arc::clone(&admins),
            },
        );
        Ok(admins)
    }

    /// The group's creator, who will own the sticker packs.
    pub async fn founder(&self, bot: &Bot, chat_id: ChatId) -> Result<Option<User>> {
        let admins = self.admins(bot, chat_id).await?;
        Ok(admins
            .iter()
            .find(|m| matches!(m.kind, ChatMemberKind::Owner(_)))
            .map(|m| m.user.clone()))
    }

    pub async fn is_admin(&self, bot: &Bot, chat_id: ChatId, user_id: UserId) -> Result<bool> {
        let admins = self.admins(bot, chat_id).await?;
        Ok(admins
            .iter()
            .any(|m| m.user.id == user_id && is_admin_kind(&m.kind)))
    }
}

fn is_admin_kind(kind: &ChatMemberKind) -> bool {
    matches!(
        kind,
        ChatMemberKind::Owner(_) | ChatMemberKind::Administrator(_)
    )
}

/// How to refer to a user in a reply: their @username if they have one.
pub fn display_name(user: &User) -> String {
    match &user.username {
        Some(username) => format!("@{username}"),
        None => user.first_name.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use teloxide::types::{Administrator, Member, Owner};

    fn user(id: u64, username: Option<&str>) -> User {
        User {
            id: UserId(id),
            is_bot: false,
            first_name: "Test".to_owned(),
            last_name: None,
            username: username.map(str::to_owned),
            language_code: None,
            is_premium: false,
            added_to_attachment_menu: false,
        }
    }

    #[test]
    fn only_owners_and_admins_count_as_admins() {
        assert!(is_admin_kind(&ChatMemberKind::Owner(Owner {
            custom_title: None,
            is_anonymous: false
        })));
        assert!(is_admin_kind(&ChatMemberKind::Administrator(
            Administrator {
                custom_title: None,
                is_anonymous: false,
                can_be_edited: false,
                can_manage_chat: true,
                can_change_info: false,
                can_post_messages: false,
                can_edit_messages: false,
                can_delete_messages: false,
                can_post_stories: false,
                can_edit_stories: false,
                can_delete_stories: false,
                can_manage_video_chats: false,
                can_invite_users: false,
                can_restrict_members: false,
                can_pin_messages: false,
                can_manage_topics: false,
                can_promote_members: false,
            }
        )));
        assert!(!is_admin_kind(&ChatMemberKind::Member(Member {
            until_date: None
        })));
        assert!(!is_admin_kind(&ChatMemberKind::Left));
    }

    #[test]
    fn display_name_prefers_username() {
        assert_eq!(display_name(&user(1, Some("alice"))), "@alice");
        assert_eq!(display_name(&user(2, None)), "Test");
    }
}
