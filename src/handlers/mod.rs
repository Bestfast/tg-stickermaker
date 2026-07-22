pub mod group_pack_add;
pub mod stickerator;
pub mod trim_callback;

/// Handlers never fail the dispatcher: problems are reported to the chat that
/// caused them and logged, so one bad command cannot stop the bot.
pub type HandlerResult = Result<(), std::convert::Infallible>;
