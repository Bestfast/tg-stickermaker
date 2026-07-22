//! Emoji handling for the optional `/group_pack_add` argument.

/// The emoji a sticker gets when the command carries no usable argument.
pub const DEFAULT_EMOJI: &str = "🤖";

/// Telegram's limit on how many emoji one sticker may carry.
const MAX_EMOJI: usize = 20;

const ZWJ: char = '\u{200D}';

/// Take the first whitespace-separated argument as the sticker's emoji, falling
/// back to [`DEFAULT_EMOJI`] when it is absent or isn't an emoji.
///
/// The argument may hold several emoji run together (`😂🤣🍊`); each one becomes
/// a separate entry, because Telegram rejects a list entry holding more than a
/// single emoji.
pub fn parse_emoji_arg(args: &str) -> Vec<String> {
    args.split_whitespace()
        .next()
        .and_then(split_emoji)
        .unwrap_or_else(|| vec![DEFAULT_EMOJI.to_owned()])
}

/// Render a parsed emoji list back for display.
pub fn render(emojis: &[String]) -> String {
    emojis.concat()
}

/// Split a run of emoji into one string per emoji, or `None` if the string
/// holds anything that isn't an emoji.
///
/// This is a range check rather than a full Unicode emoji-property lookup: it
/// only needs to be good enough to tell "user typed emoji" from "user typed a
/// word", and Telegram rejects anything invalid anyway.
fn split_emoji(s: &str) -> Option<Vec<String>> {
    let mut emojis = Vec::new();
    let mut chars = s.chars().peekable();

    while let Some(first) = chars.next() {
        // Every emoji starts with a character that stands on its own; a
        // modifier out here has nothing to modify.
        if !is_emoji_base(first) {
            return None;
        }
        let mut emoji = String::from(first);

        if is_regional_indicator(first) {
            // A flag is a pair of regional indicators — anything else that
            // follows starts the next emoji.
            if chars.peek().is_some_and(|&c| is_regional_indicator(c)) {
                emoji.push(chars.next()?);
            }
        } else {
            loop {
                match chars.peek() {
                    // A joiner binds the next emoji into this one.
                    Some(&ZWJ) => {
                        chars.next();
                        let joined = chars.next().filter(|&c| is_emoji_base(c))?;
                        emoji.push(ZWJ);
                        emoji.push(joined);
                    }
                    Some(&c) if is_emoji_modifier(c) => {
                        emoji.push(c);
                        chars.next();
                    }
                    // A bare base character starts the next emoji.
                    Some(&c) if is_emoji_base(c) => break,
                    Some(_) => return None,
                    None => break,
                }
            }
        }

        emojis.push(emoji);
        if emojis.len() == MAX_EMOJI {
            break;
        }
    }

    (!emojis.is_empty()).then_some(emojis)
}

/// Characters that can carry emoji meaning on their own.
///
/// Skin tones and tag characters sit inside the ranges below but only ever
/// modify a preceding emoji, so they are excluded first.
fn is_emoji_base(c: char) -> bool {
    !is_emoji_modifier(c)
        && matches!(c as u32,
            0x00A9 | 0x00AE                 // © ®
            | 0x203C | 0x2049               // ‼ ⁉
            | 0x2122 | 0x2139               // ™ ℹ
            | 0x2194..=0x21AA               // arrows
            | 0x231A..=0x23FA               // watches, media controls
            | 0x24C2
            | 0x25AA..=0x25FE               // geometric shapes
            | 0x2600..=0x27BF               // misc symbols & dingbats
            | 0x2934 | 0x2935
            | 0x2B00..=0x2BFF               // arrows, stars
            | 0x3030 | 0x303D | 0x3297 | 0x3299
            | 0x1F000..=0x1F02F             // mahjong
            | 0x1F0A0..=0x1F0FF             // playing cards
            | 0x1F100..=0x1F1FF             // enclosed alphanumerics & regional indicators
            | 0x1F200..=0x1F2FF
            | 0x1F300..=0x1F5FF             // misc symbols and pictographs
            | 0x1F600..=0x1F64F             // emoticons
            | 0x1F680..=0x1F6FF             // transport
            | 0x1F700..=0x1F77F
            | 0x1F900..=0x1F9FF             // supplemental symbols
            | 0x1FA00..=0x1FAFF             // extended-A
        )
}

/// The letters that pair up into flags.
fn is_regional_indicator(c: char) -> bool {
    matches!(c as u32, 0x1F1E6..=0x1F1FF)
}

/// Characters that only ever join or modify an emoji.
fn is_emoji_modifier(c: char) -> bool {
    matches!(c as u32,
        0x200D                          // zero-width joiner
        | 0xFE0E | 0xFE0F               // variation selectors
        | 0x20E3                        // combining enclosing keycap
        | 0xE0020..=0xE007F             // tag characters (subdivision flags)
        | 0x1F3FB..=0x1F3FF             // skin tone modifiers
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default() -> Vec<String> {
        vec![DEFAULT_EMOJI.to_owned()]
    }

    #[test]
    fn accepts_plain_emoji() {
        assert_eq!(parse_emoji_arg("😀"), ["😀"]);
        assert_eq!(parse_emoji_arg("🤖"), ["🤖"]);
        assert_eq!(parse_emoji_arg("⭐"), ["⭐"]);
        assert_eq!(parse_emoji_arg("❤️"), ["❤️"]);
    }

    #[test]
    fn accepts_composed_emoji() {
        assert_eq!(parse_emoji_arg("👍🏽"), ["👍🏽"]); // skin tone
        assert_eq!(parse_emoji_arg("👨‍👩‍👧"), ["👨‍👩‍👧"]); // ZWJ sequence
        assert_eq!(parse_emoji_arg("🇩🇪"), ["🇩🇪"]); // flag
        assert_eq!(parse_emoji_arg("🏴󠁧󠁢󠁳󠁣󠁴󠁿"), ["🏴󠁧󠁢󠁳󠁣󠁴󠁿"]); // subdivision flag
    }

    /// The bug: Telegram wants one emoji per list entry, so a run of them has
    /// to be split rather than passed through as a single string.
    #[test]
    fn splits_runs_of_emoji() {
        assert_eq!(parse_emoji_arg("😂🤣🍊"), ["😂", "🤣", "🍊"]);
        assert_eq!(parse_emoji_arg("👍🏽👎🏻"), ["👍🏽", "👎🏻"]);
        assert_eq!(parse_emoji_arg("👨‍👩‍👧😀"), ["👨‍👩‍👧", "😀"]);
        assert_eq!(parse_emoji_arg("🇩🇪🇫🇷"), ["🇩🇪", "🇫🇷"]);
        assert_eq!(parse_emoji_arg("❤️😀"), ["❤️", "😀"]);
    }

    #[test]
    fn keeps_within_telegrams_per_sticker_limit() {
        let many = "😀".repeat(MAX_EMOJI + 5);
        assert_eq!(parse_emoji_arg(&many).len(), MAX_EMOJI);
    }

    #[test]
    fn falls_back_for_non_emoji() {
        assert_eq!(parse_emoji_arg(""), default());
        assert_eq!(parse_emoji_arg("   "), default());
        assert_eq!(parse_emoji_arg("hello"), default());
        assert_eq!(parse_emoji_arg("123"), default());
        assert_eq!(parse_emoji_arg("ünïcödé"), default());
        assert_eq!(parse_emoji_arg("привет"), default());
        assert_eq!(parse_emoji_arg("😀x"), default());
        assert_eq!(parse_emoji_arg("🏽"), default()); // lone skin tone
        assert_eq!(parse_emoji_arg("😀\u{200D}"), default()); // dangling joiner
    }

    #[test]
    fn uses_only_the_first_argument() {
        assert_eq!(parse_emoji_arg("😀 extra words"), ["😀"]);
        assert_eq!(parse_emoji_arg("  😀  "), ["😀"]);
        assert_eq!(parse_emoji_arg("word 😀"), default());
    }

    #[test]
    fn renders_for_display() {
        assert_eq!(render(&parse_emoji_arg("😂🤣🍊")), "😂🤣🍊");
        assert_eq!(render(&parse_emoji_arg("nope")), DEFAULT_EMOJI);
    }
}
